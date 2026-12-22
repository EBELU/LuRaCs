//! Rolling on-disk spectrogram logger backed by per-session SQLite databases.
//!
//! Persists compressed differential spectra, summary statistics, and optional
//! GPS/timing metadata while emitting immutable [`WrappedSpectrogramData`]
//! snapshots via [`SpectrogramEvent`]. Rate and temperature columns are stored
//! as signed milli-units (`value * 1000`) in SQLite.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use ndarray::Array1;
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use thiserror::Error;

use luracs_clients::{
    GpsData, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use luracs_numerics::{CompressionError, compress_spectrum_f64, decompress_spectrum};

/// Fixed-capacity ring buffer backed by [`VecDeque`].
///
/// Pushing when full evicts the oldest element from the front; [`Self::resize`]
/// trims excess oldest elements from the front.
#[derive(Debug, Clone)]
pub struct BoundedDeque<T> {
    capacity: usize,
    inner: VecDeque<T>,
}

/// Rolling in-memory sample buffers and per-interval accumulators for a [`Spectrogram`].
#[derive(Debug, Clone)]
pub struct Buffers {
    /// Integrated dose estimate in `uSv` across all persisted intervals.
    pub accumulated_dose_estimate: f64,
    /// Running sum of all differential spectra persisted in this session.
    pub accumulated_spectrum: Option<Array1<f64>>,
    /// Rolling window of interval-averaged count rates (`counts/s`).
    pub count_rate_queue: BoundedDeque<f64>,
    /// Sum of real-time count-rate samples (`counts/s`) within the current save interval.
    pub cps: f64,
    /// Sum of real-time dose-rate samples (`uSv/h`) within the current save interval.
    pub dose_rate: f64,
    /// Rolling window of interval-averaged dose rates (`uSv/h`).
    pub dose_rate_queue: BoundedDeque<f64>,
    /// Total elapsed measurement duration in seconds across all persisted intervals.
    pub duration: f64,
    /// Rolling window of optional GPS fixes aligned with `spectrum_view_queue`.
    pub gps_queue: BoundedDeque<Option<GpsData>>,
    /// Most recent valid GPS fix received from the GPS stream.
    pub latest_gps: Option<GpsData>,
    /// Last raw cumulative spectrum used as the baseline for differential binning.
    pub latest_spectrum: Option<Array1<f64>>,
    /// Unix timestamp in seconds of the most recently persisted or baseline spectrum.
    pub latest_timestamp: f64,
    /// Number of real-time packages accumulated in `cps` and `dose_rate` for the current interval.
    pub received_values: u32,
    /// Rolling window of rebinned differential spectra displayed in the waterfall view.
    pub spectrum_view_queue: BoundedDeque<Array1<f64>>,
    /// Most recent detector temperature in degrees Celsius (`-274.0` before first status).
    pub temperature: f64,
    /// Rolling window of interval durations in seconds aligned with `spectrum_view_queue`.
    pub timedelta_queue: BoundedDeque<f64>,
    /// Rolling window of Unix timestamps in seconds aligned with `spectrum_view_queue`.
    pub timestamp_queue: BoundedDeque<f64>,
}

/// Convenience result alias for [`Spectrogram`] operations.
pub type Result<T> = std::result::Result<T, SpectrogramError>;

/// Active or resumed SQLite-backed spectrogram session.
#[derive(Debug)]
pub struct Spectrogram {
    /// In-memory rolling buffers and per-interval accumulators.
    pub buffers: Buffers,
    calibration_coeff: Vec<f64>,
    concat_factor: usize,
    config: SpectrogramConfig,
    connection: Connection,
    // NOTE: Defaults to `device_id`, and may be overridden when the display/instrument
    // name differs from the live `RunManager` connection key.
    connection_key: String,
    /// Logical database stem name (without `.db` extension).
    pub db_name: String,
    /// Full filesystem path to the underlying SQLite `.db` file.
    pub db_path: PathBuf,
    device_id: String,
    events: VecDeque<SpectrogramEvent>,
    header_meta: Value,
    /// Whether incoming live detector packets are currently ignored.
    pub paused: bool,
    save_interval: f64,
    spect_channels: usize,
    start_date: f64,
    /// Current lifecycle state of this spectrogram session.
    pub state: SpectrogramState,
}

/// Configuration controlling rolling buffer depth and optional per-row SQLite metadata.
#[derive(Debug, Clone, Copy)]
pub struct SpectrogramConfig {
    /// Maximum number of recent rows kept in the rolling view buffers.
    pub deque_length: usize,
    /// Whether to persist extra GPS fields (`alt`, `course`, `speed`, `hdop`, `vdop`, `ts`) in row metadata.
    pub map_save_extra_gps_data: bool,
    /// Whether to persist `live_time` and `real_time` in row metadata.
    pub map_save_extra_measurement_time_data: bool,
}

/// Error returned by [`Spectrogram`] database, compression, or spectrum validation operations.
#[derive(Debug, Error)]
pub enum SpectrogramError {
    /// Incoming or persisted spectrum channel count does not match the session channel count.
    #[error("channel count mismatch: expected {expected}, got {got}")]
    ChannelMismatch {
        /// Expected number of spectrum channels.
        expected: usize,
        /// Observed number of spectrum channels.
        got: usize,
    },
    /// Spectrum blob compression or decompression failure.
    #[error("compression error: {0}")]
    Compression(#[from] CompressionError),
    /// Channel rebinning factor was not one of `1`, `2`, `4`, or `8`.
    #[error("concat factor must be one of 1, 2, 4, 8 (got {0})")]
    InvalidConcatFactor(usize),
    /// Filesystem or zlib I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization or deserialization error for header/row metadata.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Resumed database is missing its required singleton `header` row (`id = 1`).
    #[error("database has no header row")]
    MissingHeader,
    /// Differential spectrum contained a negative channel count (e.g. after a detector reset).
    #[error("negative spectrum difference at channel {channel}: {value}")]
    NegativeDiff {
        /// Zero-based channel index where the negative difference occurred.
        channel: usize,
        /// Computed negative count difference.
        value: f64,
    },
    /// Underlying SQLite query or schema error.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Events emitted by a [`Spectrogram`] and drained by [`crate::SpectrogramManager`].
#[derive(Debug, Clone)]
pub enum SpectrogramEvent {
    /// Emitted by [`Spectrogram::request_data`] or after each persisted sample.
    DataUpdated {
        /// Materialized snapshot of the spectrogram buffers and metadata.
        data: Arc<WrappedSpectrogramData>,
        /// Logical name of the updated spectrogram database.
        db_name: String,
    },
    /// Emitted once after [`Spectrogram::open`] succeeds.
    Started {
        /// Logical name of the opened spectrogram database.
        db_name: String,
    },
}

/// Opening mode passed to [`Spectrogram::open`].
#[derive(Debug)]
pub enum SpectrogramMode {
    /// Creates a fresh database, dropping existing tables if the file already exists.
    New {
        /// Minimum interval in seconds between persisted spectrogram rows.
        save_interval: f64,
        /// Raw input detector channel count before `concat_factor` rebinning.
        spect_channels: usize,
        /// Logical instrument or device identifier recorded in the header.
        device_id: String,
        /// Energy calibration polynomial coefficients stored in the header.
        calibration_coeff: Vec<f64>,
        /// Channel rebinning factor; must be `1`, `2`, `4`, or `8`.
        concat_factor: usize,
        /// Arbitrary JSON metadata stored in the `header.meta` column.
        header_meta: Value,
    },
    /// Reopens an existing database and populates rolling buffers from its recent rows.
    Resume,
}

type SpectrogramRow = (
    f64,
    i64,
    Option<i64>,
    Option<f64>,
    Option<f64>,
    Vec<u8>,
    Option<Vec<u8>>,
);

/// Lifecycle state of a [`Spectrogram`] session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpectrogramState {
    /// Actively recording incoming live detector samples.
    Active,
    /// Opened in [`SpectrogramMode::Resume`] for read/review until resumed live.
    Loaded,
    /// Temporarily ignoring incoming live detector samples.
    Paused,
}

type SummaryRow = (Option<Vec<u8>>, f64, Option<f64>, Option<f64>);

/// Immutable snapshot of a [`Spectrogram`]'s buffers and metadata for UI rendering.
#[derive(Debug, Clone)]
pub struct WrappedSpectrogramData {
    /// Energy calibration polynomial coefficients.
    pub calibration_coefficients: Vec<f64>,
    /// Channel rebinning factor (`1`, `2`, `4`, or `8`).
    pub concat: usize,
    /// Rolling window of interval-averaged count rates (`counts/s`).
    pub count_rate_queue: Vec<f64>,
    /// Logical database stem name.
    pub db_name: String,
    /// Rolling window of interval-averaged dose rates (`uSv/h`).
    pub dose_rate_queue: Vec<f64>,
    /// Total accumulated measurement duration in seconds.
    pub duration: f64,
    /// Integrated dose estimate in `uSv`.
    pub estimated_dose: f64,
    /// Rolling window of optional GPS fixes aligned with `spectrogram`.
    pub gps_queue: Vec<Option<GpsData>>,
    /// Instrument or device identifier from the database header.
    pub instrument: String,
    /// Most recent differential spectrum, or accumulated spectrum on resume/request.
    pub latest_spectrum: Option<Array1<f64>>,
    /// Configured save interval in seconds.
    pub save_interval: f64,
    /// Rebinned channel count stored per spectrogram row.
    pub spect_channels: usize,
    /// Rolling window of rebinned differential spectra (oldest to newest).
    pub spectrogram: Vec<Array1<f64>>,
    /// Session start Unix timestamp in seconds.
    pub start_date: f64,
    /// Current session lifecycle state.
    pub status: SpectrogramState,
    /// Duration in seconds of the most recent interval (`0.0` when not triggered by a new sample).
    pub time_delta: f64,
    /// Unix timestamps in seconds aligned with `spectrogram`.
    pub timestamp_deque: Vec<f64>,
}

impl<T> BoundedDeque<T> {
    /// Returns the maximum number of elements retained before eviction.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns `true` if the deque contains no elements.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Returns an iterator over elements from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.inner.iter()
    }

    /// Returns a reference to the most recently pushed element, if any.
    #[must_use]
    pub fn last(&self) -> Option<&T> {
        self.inner.back()
    }

    /// Returns the number of elements currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Creates an empty [`BoundedDeque`] with the given maximum `capacity`.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            inner: VecDeque::with_capacity(capacity),
        }
    }

    /// Appends `value` to the back, evicting the oldest element when at capacity.
    pub fn push(&mut self, value: T) {
        while self.inner.len() >= self.capacity {
            self.inner.pop_front();
        }
        self.inner.push_back(value);
    }

    /// Updates the capacity and drops oldest elements from the front if needed.
    pub fn resize(&mut self, new_capacity: usize) {
        self.capacity = new_capacity;
        while self.inner.len() > new_capacity {
            self.inner.pop_front();
        }
    }
}

impl<T: Clone> BoundedDeque<T> {
    /// Clones all elements into a [`Vec`] ordered oldest to newest.
    #[must_use]
    pub fn to_vec(&self) -> Vec<T> {
        self.inner.iter().cloned().collect()
    }
}

impl BoundedDeque<f64> {
    /// Creates a [`BoundedDeque`] pre-filled with `capacity` copies of [`f64::NAN`].
    #[must_use]
    pub fn filled_nan(capacity: usize) -> Self {
        let mut deque = Self::new(capacity);
        for _ in 0..capacity {
            deque.push(f64::NAN);
        }
        deque
    }
}

impl Buffers {
    /// Creates empty spectrogram buffers with rolling queues of length `deque_len`.
    #[must_use]
    pub fn new(deque_len: usize) -> Self {
        Self {
            accumulated_dose_estimate: 0.0,
            accumulated_spectrum: None,
            count_rate_queue: BoundedDeque::new(deque_len),
            cps: 0.0,
            dose_rate: 0.0,
            dose_rate_queue: BoundedDeque::new(deque_len),
            duration: 0.0,
            gps_queue: BoundedDeque::new(deque_len),
            latest_gps: None,
            latest_spectrum: None,
            latest_timestamp: 0.0,
            received_values: 0,
            spectrum_view_queue: BoundedDeque::new(deque_len),
            temperature: -274.0,
            timedelta_queue: BoundedDeque::new(deque_len),
            timestamp_queue: BoundedDeque::new(deque_len),
        }
    }
}

impl Spectrogram {
    fn build_meta(&self, package: &WrappedSpectrumPackage) -> Value {
        let mut map = Map::new();
        if let Some(gps) = &self.buffers.latest_gps
            && self.config.map_save_extra_gps_data
        {
            map.insert(
                "extra_gps".into(),
                json!({
                    "alt": gps.altitude,
                    "course": gps.course,
                    "speed": gps.speed,
                    "hdop": gps.hdop,
                    "vdop": gps.vdop,
                    "ts": gps.timestamp,
                }),
            );
        }
        if self.config.map_save_extra_measurement_time_data {
            map.insert(
                "extra_measurement_time".into(),
                json!({
                    "live_time": package.live_time,
                    "real_time": package.real_time,
                }),
            );
        }
        Value::Object(map)
    }
    fn build_snapshot(
        &self,
        latest_spectrum: Option<Array1<f64>>,
        time_delta: Option<f64>,
    ) -> Arc<WrappedSpectrogramData> {
        Arc::new(WrappedSpectrogramData {
            calibration_coefficients: self.calibration_coeff.clone(),
            concat: self.concat_factor,
            count_rate_queue: self.buffers.count_rate_queue.to_vec(),
            db_name: self.db_name.clone(),
            dose_rate_queue: self.buffers.dose_rate_queue.to_vec(),
            duration: self.buffers.duration,
            estimated_dose: self.buffers.accumulated_dose_estimate,
            gps_queue: self.buffers.gps_queue.to_vec(),
            instrument: self.device_id.clone(),
            latest_spectrum: latest_spectrum.or_else(|| self.buffers.accumulated_spectrum.clone()),
            save_interval: self.save_interval,
            spect_channels: self.spect_channels,
            spectrogram: self.buffers.spectrum_view_queue.to_vec(),
            start_date: self.start_date,
            status: self.state,
            // NOTE: `0.0` is the sentinel for "no recent interval delta" (e.g. on resume/request).
            time_delta: time_delta.unwrap_or(0.0),
            timestamp_deque: self.buffers.timestamp_queue.to_vec(),
        })
    }
    /// Returns the energy calibration polynomial coefficients stored in this session.
    pub fn calibration_coeff(&self) -> &[f64] {
        &self.calibration_coeff
    }
    fn clean_db(&self) -> Result<()> {
        let mut stmt = self
            .connection
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
        let tables: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<_, _>>()?;
        drop(stmt);

        for table in tables {
            self.connection
                .execute(&format!("DROP TABLE IF EXISTS \"{table}\""), [])?;
        }
        self.init_database()
    }
    /// Consumes the session and closes the underlying SQLite connection.
    pub fn close(self) {
        // Drop closes the SQLite handle.
    }
    /// Returns the channel rebinning factor (`1`, `2`, `4`, or `8`).
    pub const fn concat_factor(&self) -> usize {
        self.concat_factor
    }
    /// Returns the live `RunManager` connection key used to filter incoming packets.
    pub fn connection_key(&self) -> &str {
        &self.connection_key
    }
    /// Returns the logical instrument or device identifier recorded in the header.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
    /// Drains and returns all pending [`SpectrogramEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<SpectrogramEvent> {
        self.events.drain(..).collect()
    }
    fn init_database(&self) -> Result<()> {
        self.connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS header (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                created INTEGER NOT NULL,
                device_id TEXT NOT NULL,
                channels INTEGER NOT NULL CHECK(channels > 0),
                calibration TEXT,
                concat INTEGER NOT NULL,
                save_interval REAL NOT NULL,
                meta TEXT
            );
            CREATE TABLE IF NOT EXISTS summary (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                accumulated_spectrum BLOB,
                total_duration REAL NOT NULL,
                total_dose REAL,
                last_update INTEGER
            );
            CREATE TABLE IF NOT EXISTS spectrogram (
                id INTEGER PRIMARY KEY,
                timestamp REAL NOT NULL,
                avg_cps INTEGER NOT NULL,
                avg_dr INTEGER,
                temperature INTEGER,
                latitude REAL,
                longitude REAL,
                spectrum BLOB NOT NULL,
                meta BLOB
            );
            CREATE INDEX IF NOT EXISTS idx_spectrogram_timestamp
                ON spectrogram(timestamp);",
        )?;

        self.connection.execute(
            "INSERT OR IGNORE INTO summary
             (id, accumulated_spectrum, total_duration, total_dose, last_update)
             VALUES (1, NULL, 0, 0, ?1)",
            params![now_secs()],
        )?;

        let cal_json = serde_json::to_string(&self.calibration_coeff)?;
        let meta_json = serde_json::to_string(&self.header_meta)?;
        let channels_i64 = i64::try_from(self.spect_channels).unwrap_or(i64::MAX);
        let concat_i64 = i64::try_from(self.concat_factor).unwrap_or(i64::MAX);
        self.connection.execute(
            "INSERT OR IGNORE INTO header
             (id, created, device_id, channels, calibration, concat, save_interval, meta)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                self.start_date,
                self.device_id,
                channels_i64,
                cal_json,
                concat_i64,
                self.save_interval,
                meta_json,
            ],
        )?;

        Ok(())
    }
    fn insert_spectrogram(
        &self,
        timestamp: f64,
        avg_cps: f64,
        avg_dr: f64,
        processed: &Array1<f64>,
        meta: &Value,
    ) -> Result<()> {
        // INVARIANT: SQLite schema stores `avg_cps` (counts/s), `avg_dr` (uSv/h), and
        // `temperature` (deg C) as rounded milli-units (`value * 1000` as `i64`); `NaN`
        // maps to `NULL` and is restored as `f64::NAN` on load.
        let avg_cps_int = f64_to_i64_clamped(avg_cps * 1000.0);
        let avg_dr_int: Option<i64> = if avg_dr.is_nan() {
            None
        } else {
            Some(f64_to_i64_clamped(avg_dr * 1000.0))
        };
        let temp_int: Option<i64> = if self.buffers.temperature.is_nan() {
            None
        } else {
            Some(f64_to_i64_clamped(self.buffers.temperature * 1000.0))
        };
        let (lat, lon) = self
            .buffers
            .latest_gps
            .as_ref()
            .map_or((None, None), |gps| (gps.latitude, gps.longitude));

        let spectrum_bytes = compress_spectrum_f64(&processed.to_vec())?;

        let meta_bytes: Option<Vec<u8>> = if meta.as_object().is_none_or(Map::is_empty) {
            None
        } else {
            let raw = serde_json::to_vec(meta)?;
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::new(6));
            enc.write_all(&raw)?;
            Some(enc.finish()?)
        };

        self.connection.execute(
            "INSERT INTO spectrogram
             (timestamp, avg_cps, avg_dr, temperature,
              latitude, longitude, spectrum, meta)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                timestamp,
                avg_cps_int,
                avg_dr_int,
                temp_int,
                lat,
                lon,
                spectrum_bytes,
                meta_bytes,
            ],
        )?;
        Ok(())
    }
    fn load_from_db(&mut self) -> Result<()> {
        // Header
        let (created, device_id, channels, calibration, concat, save_interval, _meta): (
            f64,
            String,
            i64,
            Option<String>,
            i64,
            f64,
            Option<String>,
        ) = self
            .connection
            .query_row(
                "SELECT created, device_id, channels, calibration,
                        concat, save_interval, meta
                 FROM header WHERE id = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .map_err(|err| {
                if matches!(err, rusqlite::Error::QueryReturnedNoRows) {
                    SpectrogramError::MissingHeader
                } else {
                    SpectrogramError::Sqlite(err)
                }
            })?;

        self.start_date = created;
        self.device_id = device_id;
        self.spect_channels = usize::try_from(channels).unwrap_or(0);
        self.concat_factor = usize::try_from(concat).unwrap_or(1);
        self.save_interval = save_interval;
        self.calibration_coeff = match calibration {
            Some(cal_json) if !cal_json.is_empty() => serde_json::from_str(&cal_json)?,
            _ => Vec::new(),
        };

        // Summary
        let summary: Option<SummaryRow> = self
            .connection
            .query_row(
                "SELECT accumulated_spectrum, total_duration, total_dose, last_update
                 FROM summary WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .ok();

        if let Some((acc_blob, total_duration, total_dose, last_update)) = summary {
            if let Some(blob) = acc_blob {
                let counts = decompress_spectrum(&blob, self.spect_channels)?;
                self.buffers.accumulated_spectrum =
                    Some(Array1::from_iter(counts.into_iter().map(f64::from)));
            }
            self.buffers.duration = total_duration;
            self.buffers.accumulated_dose_estimate = total_dose.unwrap_or(0.0_f64);
            self.buffers.latest_timestamp = last_update.unwrap_or(0.0_f64);
        }

        self.load_recent_rows()
    }
    fn load_recent_rows(&mut self) -> Result<()> {
        let limit = i64::try_from(self.buffers.spectrum_view_queue.capacity()).unwrap_or(i64::MAX);
        let mut stmt = self.connection.prepare(
            "SELECT timestamp, avg_cps, avg_dr, latitude, longitude, spectrum, meta
             FROM spectrogram
             ORDER BY timestamp DESC
             LIMIT ?1",
        )?;
        let rows: Vec<SpectrogramRow> = stmt
            .query_map(params![limit], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })?
            .collect::<std::result::Result<_, _>>()?;

        // NOTE: Query fetched `DESC LIMIT ?1`; reverse to push oldest-to-newest.
        for (ts, avg_cps, avg_dr, lat, lon, spec_blob, _row_meta) in rows.into_iter().rev() {
            let counts = decompress_spectrum(&spec_blob, self.spect_channels)?;
            let spectrum: Array1<f64> = Array1::from_iter(counts.into_iter().map(f64::from));
            self.buffers.spectrum_view_queue.push(spectrum);
            self.buffers.timestamp_queue.push(ts);
            self.buffers
                .count_rate_queue
                .push(i64_to_f64_lossy(avg_cps) / 1_000.0_f64);
            let dr = avg_dr.map_or(f64::NAN, |raw| i64_to_f64_lossy(raw) / 1_000.0_f64);
            self.buffers.dose_rate_queue.push(dr);
            let gps = match (lat, lon) {
                (Some(la), Some(lo)) => Some(GpsData {
                    latitude: Some(la),
                    longitude: Some(lo),
                    valid: la.is_finite() && lo.is_finite(),
                    ..GpsData::default()
                }),
                _ => None,
            };
            self.buffers.gps_queue.push(gps);
        }

        Ok(())
    }

    /// Opens or creates a spectrogram SQLite database at `db_dir/<db_name>.db`.
    ///
    /// Emits [`SpectrogramEvent::Started`] on success (plus an initial
    /// [`SpectrogramEvent::DataUpdated`] when opening in [`SpectrogramMode::Resume`]).
    ///
    /// # Errors
    ///
    /// Returns [`SpectrogramError`] if directory creation or SQLite open/schema queries fail,
    /// `concat_factor` is not in `{1, 2, 4, 8}`, JSON metadata serialization fails, or a
    /// resumed database is missing its `header` row or contains corrupt compressed spectra.
    pub fn open<S: Into<String>>(
        db_name: S,
        db_dir: &Path,
        config: SpectrogramConfig,
        mode: SpectrogramMode,
    ) -> Result<Self> {
        let db_name = db_name.into();
        std::fs::create_dir_all(db_dir)?;
        let db_path = db_dir.join(&db_name).with_extension("db");
        let connection = Connection::open(&db_path)?;

        let mut sp = Self {
            buffers: Buffers::new(config.deque_length),
            calibration_coeff: Vec::new(),
            concat_factor: 1,
            config,
            connection,
            connection_key: String::new(),
            db_name,
            db_path,
            device_id: String::new(),
            events: VecDeque::new(),
            header_meta: Value::Null,
            paused: false,
            save_interval: 1.0,
            spect_channels: 0,
            start_date: now_secs(),
            state: SpectrogramState::Loaded,
        };

        match mode {
            SpectrogramMode::Resume => {
                sp.load_from_db()?;
                sp.connection_key.clone_from(&sp.device_id);
                sp.paused = true;
                sp.state = SpectrogramState::Loaded;
                tracing::info!(
                    db = %sp.db_name,
                    path = %sp.db_path.display(),
                    channels = sp.spect_channels,
                    rows = sp.buffers.spectrum_view_queue.len(),
                    "Resumed spectrogram database"
                );
                // Emit the loaded state so the UI has something to render on frame 1.
                sp.request_data();
            }
            SpectrogramMode::New {
                save_interval,
                spect_channels,
                device_id,
                calibration_coeff,
                concat_factor,
                header_meta,
            } => {
                if !matches!(concat_factor, 1 | 2 | 4 | 8) {
                    return Err(SpectrogramError::InvalidConcatFactor(concat_factor));
                }
                sp.save_interval = save_interval;
                sp.concat_factor = concat_factor;
                sp.spect_channels = spect_channels
                    .saturating_add(concat_factor / 2)
                    .checked_div(concat_factor)
                    .unwrap_or(spect_channels);
                sp.connection_key.clone_from(&device_id);
                sp.device_id = device_id;
                sp.calibration_coeff = calibration_coeff;
                sp.header_meta = header_meta;
                sp.start_date = now_secs();

                if sp.db_path.exists() {
                    sp.clean_db()?;
                } else {
                    sp.init_database()?;
                }

                sp.state = SpectrogramState::Active;
                tracing::info!(
                    db = %sp.db_name,
                    path = %sp.db_path.display(),
                    device = %sp.device_id,
                    channels = sp.spect_channels,
                    save_interval = sp.save_interval,
                    "Created spectrogram database"
                );
            }
        }

        sp.events.push_back(SpectrogramEvent::Started {
            db_name: sp.db_name.clone(),
        });
        Ok(sp)
    }
    fn process_spectrum(&mut self, spectrum: &Array1<f64>) -> Result<Array1<f64>> {
        let prev =
            self.buffers
                .latest_spectrum
                .as_ref()
                .ok_or(SpectrogramError::ChannelMismatch {
                    expected: 0,
                    got: spectrum.len(),
                })?;

        if spectrum.len() != prev.len() {
            return Err(SpectrogramError::ChannelMismatch {
                expected: prev.len(),
                got: spectrum.len(),
            });
        }

        let mut diff = Vec::with_capacity(spectrum.len());
        for (channel, (&curr, &old)) in spectrum.iter().zip(prev.iter()).enumerate() {
            let delta = curr - old;
            if delta < 0.0_f64 {
                return Err(SpectrogramError::NegativeDiff {
                    channel,
                    value: delta,
                });
            }
            diff.push(delta);
        }

        self.buffers.latest_spectrum = Some(spectrum.clone());

        let factor = self.concat_factor.max(1);
        let summed: Vec<f64> = diff
            .chunks(factor)
            .map(|chunk| chunk.iter().sum())
            .collect();
        Ok(Array1::from_vec(summed))
    }
    /// Accumulates a real-time count-rate (`counts/s`) and dose-rate (`uSv/h`) packet
    /// when `name` matches [`Self::connection_key`] and the session is not paused.
    pub fn receive_current(&mut self, name: &str, current: &WrappedRealTimePackage) {
        if name != self.connection_key || self.paused {
            return;
        }
        self.buffers.cps += current.cps;
        self.buffers.dose_rate += current.dr;
        self.buffers.received_values = self.buffers.received_values.wrapping_add(1);
    }
    /// Stores the latest valid GPS fix when both latitude and longitude are present.
    pub fn receive_gps(&mut self, data: &GpsData) {
        if data.valid && data.latitude.is_some() && data.longitude.is_some() {
            self.buffers.latest_gps = Some(data.clone());
        }
    }
    /// Processes an incoming cumulative spectrum packet, persisting a differential row
    /// whenever the configured `save_interval` elapses.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrogramError::ChannelMismatch`] if the spectrum length changes,
    /// [`SpectrogramError::NegativeDiff`] if any channel count decreased since the previous
    /// sample, or a compression/SQLite/JSON error if persisting the row or summary fails.
    pub fn receive_spectrum(&mut self, name: &str, package: &WrappedSpectrumPackage) -> Result<()> {
        if name != self.connection_key || self.paused {
            return Ok(());
        }

        let spectrum = package.y_axis.clone();

        if self.buffers.latest_spectrum.is_none() {
            self.buffers.latest_spectrum = Some(spectrum);
            self.buffers.latest_timestamp = package.timestamp;
            return Ok(());
        }

        let new_ts = package.timestamp;

        // INVARIANT: Gate persistence using banker's rounding (`round_ties_even`) so 1 Hz
        // packet jitter around integer second boundaries does not skip intervals.
        let gate = (self.buffers.latest_timestamp + self.save_interval).round_ties_even();
        if new_ts.round_ties_even() < gate {
            return Ok(());
        }

        let dt = new_ts - self.buffers.latest_timestamp;
        self.buffers.latest_timestamp = new_ts;
        self.buffers.timestamp_queue.push(new_ts);

        let processed = self.process_spectrum(&spectrum)?;

        match &mut self.buffers.accumulated_spectrum {
            Some(acc) => {
                if acc.len() != processed.len() {
                    return Err(SpectrogramError::ChannelMismatch {
                        expected: acc.len(),
                        got: processed.len(),
                    });
                }
                acc.zip_mut_with(&processed, |lhs, &rhs| *lhs += rhs);
            }
            None => {
                self.buffers.accumulated_spectrum = Some(processed.clone());
            }
        }

        self.buffers.spectrum_view_queue.push(processed.clone());

        let denom = f64::from(self.buffers.received_values.max(1));
        let avg_cps = self.buffers.cps / denom;
        let avg_dr = self.buffers.dose_rate / denom;

        self.buffers.timedelta_queue.push(dt);
        self.buffers.gps_queue.push(self.buffers.latest_gps.clone());
        self.buffers.count_rate_queue.push(avg_cps);
        self.buffers.dose_rate_queue.push(avg_dr);
        self.buffers.duration += dt;
        if self.buffers.dose_rate != 0.0_f64 {
            self.buffers.accumulated_dose_estimate =
                (avg_dr / 3600.0).mul_add(dt, self.buffers.accumulated_dose_estimate);
        }

        // NOTE: Enqueue UI snapshot before SQLite writes so observers see the update promptly.
        let snapshot = self.build_snapshot(Some(processed.clone()), Some(dt));
        self.events.push_back(SpectrogramEvent::DataUpdated {
            db_name: self.db_name.clone(),
            data: snapshot,
        });

        let meta = self.build_meta(package);
        self.insert_spectrogram(new_ts, avg_cps, avg_dr, &processed, &meta)?;
        self.update_summary(new_ts)?;

        self.buffers.received_values = 0;
        self.buffers.cps = 0.0_f64;
        self.buffers.dose_rate = 0.0_f64;

        Ok(())
    }
    /// Updates the cached detector temperature (`deg C`) from a status packet.
    pub fn receive_status(&mut self, name: &str, status: &WrappedStatusPackage) {
        if name != self.connection_key || self.paused {
            return;
        }
        self.buffers.temperature = status.temperature;
    }
    /// Enqueues a [`SpectrogramEvent::DataUpdated`] snapshot of the current buffers.
    pub fn request_data(&mut self) {
        let snapshot = self.build_snapshot(None, None);
        self.events.push_back(SpectrogramEvent::DataUpdated {
            db_name: self.db_name.clone(),
            data: snapshot,
        });
    }
    /// Resizes all rolling view buffers to retain at most `new_len` recent rows.
    pub fn resize_deque(&mut self, new_len: usize) {
        self.buffers.spectrum_view_queue.resize(new_len);
        self.buffers.timestamp_queue.resize(new_len);
        self.buffers.timedelta_queue.resize(new_len);
        self.buffers.gps_queue.resize(new_len);
        self.buffers.count_rate_queue.resize(new_len);
        self.buffers.dose_rate_queue.resize(new_len);
    }
    /// Returns the configured persistence interval in seconds.
    pub const fn save_interval(&self) -> f64 {
        self.save_interval
    }
    /// Sets the `RunManager` connection key used to match incoming live detector packets.
    pub fn set_connection_key<S: Into<String>>(&mut self, key: S) {
        self.connection_key = key.into();
    }
    /// Pauses or resumes live packet ingestion, resetting the diff baseline on resume.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            self.state = SpectrogramState::Paused;
        } else {
            self.state = SpectrogramState::Active;
            // INVARIANT: Clear the diff baseline on resume so counts accumulated while paused
            // are not attributed to a single post-resume interval.
            self.buffers.latest_spectrum = None;
        }
    }
    /// Returns the rebinned channel count stored per spectrogram row.
    pub const fn spect_channels(&self) -> usize {
        self.spect_channels
    }
    /// Returns the session creation Unix timestamp in seconds.
    pub const fn start_date(&self) -> f64 {
        self.start_date
    }
    fn update_summary(&self, ts: f64) -> Result<()> {
        let acc_bytes = match &self.buffers.accumulated_spectrum {
            Some(acc) => compress_spectrum_f64(&acc.to_vec())?,
            None => Vec::new(),
        };
        let dose = self.buffers.accumulated_dose_estimate + 0.0_f64;
        self.connection.execute(
            "UPDATE summary
             SET total_duration = ?1,
                 total_dose = ?2,
                 accumulated_spectrum = ?3,
                 last_update = ?4
             WHERE id = 1",
            params![self.buffers.duration, dose, acc_bytes, ts],
        )?;
        Ok(())
    }
}

impl Default for SpectrogramConfig {
    fn default() -> Self {
        Self {
            deque_length: 256,
            map_save_extra_gps_data: false,
            map_save_extra_measurement_time_data: false,
        }
    }
}

fn f64_to_i64_clamped(val: f64) -> i64 {
    if !val.is_finite() {
        return 0;
    }
    let rounded = val.round();
    let bound = f64::from_bits(0x43e0_0000_0000_0000); // 2^63
    if rounded >= bound {
        return i64::MAX;
    }
    if rounded <= -bound {
        return i64::MIN;
    }
    let negative = rounded < 0.0_f64;
    let mut rem = rounded.abs();
    let mut out = 0_i64;
    let mut pow2 = f64::from_bits(0x43d0_0000_0000_0000); // 2^62
    for bit in (0_u32..63_u32).rev() {
        if rem >= pow2 {
            rem -= pow2;
            out |= 1_i64 << bit;
        }
        pow2 *= 0.5_f64;
    }
    if negative {
        0_i64.saturating_sub(out)
    } else {
        out
    }
}

fn i64_to_f64_lossy(val: i64) -> f64 {
    let high = i32::try_from(val >> 32_i32).unwrap_or(0_i32);
    let low = u32::try_from(val & 0xffff_ffff).unwrap_or(0_u32);
    f64::from(high).mul_add(4_294_967_296.0_f64, f64::from(low))
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0_f64, |dur| dur.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spectrum(y_axis: Vec<f64>, live_time: f64, timestamp: f64) -> WrappedSpectrumPackage {
        WrappedSpectrumPackage {
            y_axis: y_axis.into(),
            live_time,
            real_time: Some(live_time),
            calib_coeff: None,
            timestamp,
        }
    }

    #[test]
    fn bounded_deque_operations() {
        let mut dq = BoundedDeque::new(2);
        assert!(dq.is_empty());
        assert_eq!(dq.capacity(), 2);
        dq.push(1_i32);
        dq.push(2_i32);
        dq.push(3_i32);
        assert_eq!(dq.len(), 2);
        assert_eq!(dq.last(), Some(&3_i32));
        assert_eq!(dq.iter().copied().collect::<Vec<_>>(), vec![2_i32, 3_i32]);
        assert_eq!(dq.to_vec(), vec![2_i32, 3_i32]);
        dq.resize(1);
        assert_eq!(dq.to_vec(), vec![3_i32]);
        let nan_dq = BoundedDeque::filled_nan(2);
        assert_eq!(nan_dq.len(), 2);
    }

    #[test]
    fn spectrogram_lifecycle_and_errors() {
        let dir = std::env::temp_dir().join("luracs_test_spectrogram_lifecycle");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let cfg = SpectrogramConfig {
            deque_length: 8,
            ..Default::default()
        };

        // Invalid concat_factor
        assert!(matches!(
            Spectrogram::open(
                "bad",
                &dir,
                cfg,
                SpectrogramMode::New {
                    save_interval: 1.0_f64,
                    spect_channels: 4,
                    device_id: "dev0".into(),
                    calibration_coeff: vec![1.0_f64, 0.0_f64],
                    concat_factor: 3,
                    header_meta: Value::Null,
                }
            ),
            Err(SpectrogramError::InvalidConcatFactor(3))
        ));

        let mut sp = Spectrogram::open(
            "sg_test",
            &dir,
            cfg,
            SpectrogramMode::New {
                save_interval: 1.0_f64,
                spect_channels: 4,
                device_id: "dev0".into(),
                calibration_coeff: vec![1.0_f64, 0.0_f64],
                concat_factor: 1,
                header_meta: json!({"note": "test"}),
            },
        )
        .unwrap();
        assert_eq!(sp.device_id(), "dev0");
        assert_eq!(sp.spect_channels(), 4);
        assert_eq!(sp.concat_factor(), 1);
        assert!((sp.save_interval() - 1.0_f64).abs() < 1e-12_f64);
        assert_eq!(sp.calibration_coeff(), &[1.0_f64, 0.0_f64]);
        let _ = sp.start_date();

        sp.receive_current(
            "dev0",
            &WrappedRealTimePackage {
                cps: 12.0_f64,
                dr: 0.5_f64,
                timestamp: 100.0_f64,
                ..Default::default()
            },
        );
        sp.receive_status(
            "dev0",
            &WrappedStatusPackage {
                temperature: 25.0_f64,
                timestamp: 100.0_f64,
                ..Default::default()
            },
        );
        sp.receive_gps(&GpsData {
            valid: true,
            latitude: Some(48.0_f64),
            longitude: Some(11.0_f64),
            ..Default::default()
        });

        // First & second spectrum (diff >= 0, triggers DB save)
        sp.receive_spectrum(
            "dev0",
            &sample_spectrum(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64], 1.0_f64, 100.0_f64),
        )
        .unwrap();
        sp.receive_spectrum(
            "dev0",
            &sample_spectrum(vec![2.0_f64, 4.0_f64, 6.0_f64, 8.0_f64], 2.0_f64, 102.0_f64),
        )
        .unwrap();

        // Channel mismatch error (after baseline is established)
        assert!(matches!(
            sp.receive_spectrum(
                "dev0",
                &sample_spectrum(vec![1.0_f64, 2.0_f64], 1.0_f64, 103.0_f64)
            ),
            Err(SpectrogramError::ChannelMismatch { .. })
        ));

        // Negative diff error
        assert!(matches!(
            sp.receive_spectrum(
                "dev0",
                &sample_spectrum(vec![0.0_f64, 4.0_f64, 6.0_f64, 8.0_f64], 3.0_f64, 104.0_f64)
            ),
            Err(SpectrogramError::NegativeDiff { .. })
        ));

        sp.set_paused(true);
        sp.set_paused(false);
        sp.request_data();
        sp.resize_deque(4);
        assert_ne!(sp.drain_events().len(), 0);
        sp.close();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn spectrogram_concat_and_resume() {
        let dir = std::env::temp_dir().join("luracs_test_spectrogram_resume");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let cfg = SpectrogramConfig {
            deque_length: 8,
            ..Default::default()
        };

        let sp1 = Spectrogram::open(
            "sg_test",
            &dir,
            cfg,
            SpectrogramMode::New {
                save_interval: 1.0_f64,
                spect_channels: 4,
                device_id: "dev0".into(),
                calibration_coeff: vec![1.0_f64, 0.0_f64],
                concat_factor: 1,
                header_meta: Value::Null,
            },
        )
        .unwrap();
        sp1.close();

        // Concat factor 2 + overwrite existing DB (clean_db)
        let mut sp2 = Spectrogram::open(
            "sg_test",
            &dir,
            cfg,
            SpectrogramMode::New {
                save_interval: 1.0_f64,
                spect_channels: 4,
                device_id: "dev0".into(),
                calibration_coeff: vec![1.0_f64, 0.0_f64],
                concat_factor: 2,
                header_meta: Value::Null,
            },
        )
        .unwrap();
        assert_eq!(sp2.spect_channels(), 2);
        sp2.receive_spectrum(
            "dev0",
            &sample_spectrum(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64], 1.0_f64, 100.0_f64),
        )
        .unwrap();
        sp2.receive_spectrum(
            "dev0",
            &sample_spectrum(vec![2.0_f64, 4.0_f64, 6.0_f64, 8.0_f64], 2.0_f64, 102.0_f64),
        )
        .unwrap();
        sp2.close();

        // Resume from DB
        let mut resumed = Spectrogram::open("sg_test", &dir, cfg, SpectrogramMode::Resume).unwrap();
        assert_ne!(resumed.drain_events().len(), 0);
        resumed.close();

        drop(std::fs::remove_dir_all(&dir));
    }
}
