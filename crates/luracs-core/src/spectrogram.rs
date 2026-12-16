#![allow(dead_code, reason = "spectrogram API used by tests and staged UI")]

//! Rolling on-disk spectrogram logger backed by a per-session SQLite database.
//!
//! [`Spectrogram`] records differential spectra, count/dose rates, temperature,
//! and optional GPS fixes at a configured `save_interval` (in seconds), while
//! maintaining bounded in-memory ring buffers ([`Buffers`]) and emitting
//! immutable [`Arc`]-wrapped [`WrappedSpectrogramData`] snapshots via
//! [`SpectrogramEvent`].

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use ndarray::Array1;
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use thiserror::Error;

use luracs_clients::{
    GpsData, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use luracs_numerics::{CompressionError, compress_spectrum_f64, decompress_spectrum};

/// Errors returned by [`Spectrogram`] database and spectrum-processing operations.
#[derive(Debug, Error)]
pub enum SpectrogramError {
    /// Underlying SQLite database error.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Filesystem or zlib I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization/deserialization error for calibration or metadata.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Spectrum delta/varint compression or decompression failure.
    #[error("compression error: {0}")]
    Compression(#[from] CompressionError),
    /// Incoming spectrum channel count differed from the established baseline.
    #[error("channel count mismatch: expected {expected}, got {got}")]
    ChannelMismatch {
        /// Expected number of channels.
        expected: usize,
        /// Actual number of channels in the incoming spectrum.
        got: usize,
    },
    /// Differential spectrum contained a negative channel count (for example after a device counter reset).
    #[error("negative spectrum difference at channel {channel}: {value}")]
    NegativeDiff {
        /// Zero-based channel index where the negative difference occurred.
        channel: usize,
        /// Negative count difference observed at `channel`.
        value: f64,
    },
    /// Channel rebinning factor was not one of `1`, `2`, `4`, or `8`.
    #[error("concat factor must be one of 1, 2, 4, 8 (got {0})")]
    InvalidConcatFactor(usize),
    /// Resumed SQLite database is missing the required `header` row (`id = 1`).
    #[error("database has no header row")]
    MissingHeader,
}

/// Convenience result alias for spectrogram operations.
pub type Result<T> = std::result::Result<T, SpectrogramError>;

type SummaryRow = (Option<Vec<u8>>, f64, Option<f64>, Option<f64>);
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
    /// Actively recording incoming live device packets.
    Active,
    /// Temporarily ignoring incoming live packets until resumed.
    Paused,
    /// Loaded from an existing SQLite database (starts paused).
    Loaded,
}

/// Configuration knobs controlling [`Spectrogram`] buffer capacity and extra metadata persistence.
#[derive(Debug, Clone, Copy)]
pub struct SpectrogramConfig {
    /// Maximum number of recent rows retained in the in-memory rolling queues.
    pub deque_length: usize,
    /// When `true`, store extended GPS fields (altitude, course, speed, DOP) in each row's metadata blob.
    pub map_save_extra_gps_data: bool,
    /// When `true`, store live/real measurement times in each row's metadata blob.
    pub map_save_extra_measurement_time_data: bool,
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

/// Fixed-capacity ring buffer backed by [`VecDeque`].
///
/// Pushing when full evicts the oldest element from the front; [`Self::resize`]
/// trims excess oldest elements when shrinking.
#[derive(Debug, Clone)]
pub struct BoundedDeque<T> {
    inner: VecDeque<T>,
    capacity: usize,
}

impl BoundedDeque<f64> {
    /// Creates a `BoundedDeque<f64>` pre-filled with `capacity` copies of `f64::NAN`.
    pub fn filled_nan(capacity: usize) -> Self {
        let mut d = Self::new(capacity);
        for _ in 0..capacity {
            d.push(f64::NAN);
        }
        d
    }
}

impl<T> BoundedDeque<T> {
    /// Creates an empty deque with a maximum length of `capacity`.
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    /// Appends `value` to the back, evicting oldest elements from the front if full.
    pub fn push(&mut self, value: T) {
        // INVARIANT: Keeps `self.inner.len() <= self.capacity` (for `capacity > 0`).
        while self.inner.len() >= self.capacity {
            self.inner.pop_front();
        }
        self.inner.push_back(value);
    }

    /// Returns the number of elements currently stored.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns the maximum capacity of the deque.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns `true` when no elements are stored.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Iterates over stored elements from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.inner.iter()
    }

    /// Returns a reference to the most recently pushed element, if any.
    pub fn last(&self) -> Option<&T> {
        self.inner.back()
    }

    /// Updates the capacity to `new_capacity`, dropping oldest elements from the front if needed.
    pub fn resize(&mut self, new_capacity: usize) {
        self.capacity = new_capacity;
        while self.inner.len() > new_capacity {
            self.inner.pop_front();
        }
    }
}

impl<T: Clone> BoundedDeque<T> {
    /// Clones all stored elements into a `Vec` in oldest-to-newest order.
    pub fn to_vec(&self) -> Vec<T> {
        self.inner.iter().cloned().collect()
    }
}

/// Mutable in-memory rolling buffers and per-interval accumulators owned by [`Spectrogram`].
#[derive(Debug, Clone)]
pub struct Buffers {
    /// Unix timestamp in seconds of the most recently processed spectrum.
    pub latest_timestamp: f64,
    /// Raw cumulative spectrum from the previous interval, used as the differential baseline.
    pub latest_spectrum: Option<Array1<f64>>,
    /// Most recent valid GPS fix received from the GPS feed.
    pub latest_gps: Option<GpsData>,
    /// Running sum of all differential (rebinned) spectra recorded in this session.
    pub accumulated_spectrum: Option<Array1<f64>>,
    /// Integrated dose estimate across the session in `uSv`.
    pub accumulated_dose_estimate: f64,
    /// Rolling history of differential spectra for spectrogram visualization.
    pub spectrum_view_queue: BoundedDeque<Array1<f64>>,
    /// Rolling history of row Unix timestamps in seconds.
    pub timestamp_queue: BoundedDeque<f64>,
    /// Rolling history of inter-row durations (`dt`) in seconds.
    pub timedelta_queue: BoundedDeque<f64>,
    /// Most recent detector temperature in °C (`-274.0` sentinel before first status packet).
    pub temperature: f64,
    /// Sum of count-rate samples (`counts/s`) accumulated during the current save interval.
    pub cps: f64,
    /// Sum of dose-rate samples (`uSv/h`) accumulated during the current save interval.
    pub dose_rate: f64,
    /// Number of real-time packages accumulated in the current save interval.
    pub received_values: u32,
    /// Total elapsed acquisition duration in seconds.
    pub duration: f64,
    /// Rolling history of GPS fixes aligned with [`Self::timestamp_queue`].
    pub gps_queue: BoundedDeque<Option<GpsData>>,
    /// Rolling history of interval-averaged count rates (`counts/s`).
    pub count_rate_queue: BoundedDeque<f64>,
    /// Rolling history of interval-averaged dose rates (`uSv/h`).
    pub dose_rate_queue: BoundedDeque<f64>,
}

impl Buffers {
    /// Creates empty rolling buffers sized to `deque_len`.
    pub fn new(deque_len: usize) -> Self {
        Self {
            latest_timestamp: 0.0,
            latest_spectrum: None,
            latest_gps: None,
            accumulated_spectrum: None,
            accumulated_dose_estimate: 0.0,
            spectrum_view_queue: BoundedDeque::new(deque_len),
            timestamp_queue: BoundedDeque::new(deque_len),
            timedelta_queue: BoundedDeque::new(deque_len),
            temperature: -274.0,
            cps: 0.0,
            dose_rate: 0.0,
            received_values: 0,
            duration: 0.0,
            gps_queue: BoundedDeque::new(deque_len),
            count_rate_queue: BoundedDeque::new(deque_len),
            dose_rate_queue: BoundedDeque::new(deque_len),
        }
    }
}

/// Immutable snapshot of spectrogram metadata and rolling buffers emitted to the UI.
#[derive(Debug, Clone)]
pub struct WrappedSpectrogramData {
    /// Database file stem identifying this spectrogram.
    pub db_name: String,
    /// Instrument/device identifier recorded in the database header.
    pub instrument: String,
    /// Energy calibration polynomial coefficients (`keV`).
    pub calibration_coefficients: Vec<f64>,
    /// Session start Unix timestamp in seconds.
    pub start_date: f64,
    /// Total accumulated acquisition duration in seconds.
    pub duration: f64,
    /// Channel rebinning factor (`1`, `2`, `4`, or `8`).
    pub concat: usize,
    /// Number of channels per stored spectrogram row after rebinning.
    pub spect_channels: usize,
    /// Minimum interval between persisted rows in seconds.
    pub save_interval: f64,
    /// Most recent differential spectrum (or accumulated spectrum on resume/refresh).
    pub latest_spectrum: Option<Array1<f64>>,
    /// Rolling history of differential spectra (oldest to newest).
    pub spectrogram: Vec<Array1<f64>>,
    /// Rolling history of row Unix timestamps in seconds.
    pub timestamp_deque: Vec<f64>,
    /// Elapsed time in seconds for the latest differential row (`0.0` if no new delta).
    pub time_delta: f64,
    /// Integrated dose estimate across the session in `uSv`.
    pub estimated_dose: f64,
    /// Current lifecycle state of the spectrogram.
    pub status: SpectrogramState,
    /// Rolling history of GPS fixes aligned with [`Self::timestamp_deque`].
    pub gps_queue: Vec<Option<GpsData>>,
    /// Rolling history of interval-averaged count rates (`counts/s`).
    pub count_rate_queue: Vec<f64>,
    /// Rolling history of interval-averaged dose rates (`uSv/h`).
    pub dose_rate_queue: Vec<f64>,
}

/// Events emitted by [`Spectrogram`] on startup and data updates.
#[derive(Debug, Clone)]
pub enum SpectrogramEvent {
    /// Emitted once after [`Spectrogram::open`] completes.
    Started {
        /// Database file stem identifying the opened spectrogram.
        db_name: String,
    },
    /// Emitted by [`Spectrogram::request_data`] and after each persisted differential row.
    DataUpdated {
        /// Database file stem identifying the spectrogram.
        db_name: String,
        /// Immutable snapshot of the spectrogram's current state and rolling buffers.
        data: Arc<WrappedSpectrogramData>,
    },
}

/// Mode passed to [`Spectrogram::open`] selecting between creating a fresh DB or resuming an existing one.
pub enum SpectrogramMode {
    /// Creates a fresh database (dropping existing tables if the file already exists).
    New {
        /// Minimum interval between persisted rows in seconds.
        save_interval: f64,
        /// Raw detector channel count prior to dividing by `concat_factor`.
        spect_channels: usize,
        /// Device/instrument identifier stored in the header and used as the default connection key.
        device_id: String,
        /// Energy calibration polynomial coefficients (`keV`).
        calibration_coeff: Vec<f64>,
        /// Channel rebinning factor; must be `1`, `2`, `4`, or `8`.
        concat_factor: usize,
        /// Arbitrary JSON metadata persisted in the database `header` table.
        header_meta: Value,
    },
    /// Reopens an existing database and populates rolling buffers from its most recent rows.
    Resume,
}

/// SQLite-backed rolling spectrogram recorder and history reader.
#[derive(Debug)]
pub struct Spectrogram {
    /// Database file stem (without `.db` extension).
    pub db_name: String,
    /// Full filesystem path to the `.db` SQLite file.
    pub db_path: PathBuf,
    connection: Connection,
    /// Rolling in-memory buffers and per-interval accumulators.
    pub buffers: Buffers,
    /// Whether incoming live device packets are currently ignored.
    pub paused: bool,
    /// Current lifecycle state of this spectrogram.
    pub state: SpectrogramState,

    device_id: String,
    /// `RunManager` device key used to route live events to this spectrogram.
    /// Defaults to `device_id`, and can be overridden when the display/instrument
    /// name differs from the live `RunManager` connection key.
    connection_key: String,
    spect_channels: usize,
    concat_factor: usize,
    save_interval: f64,
    calibration_coeff: Vec<f64>,
    header_meta: Value,
    start_date: f64,

    config: SpectrogramConfig,
    events: VecDeque<SpectrogramEvent>,
}

impl Spectrogram {
    /// Opens or creates a spectrogram SQLite database `<db_dir>/<db_name>.db`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrogramError::InvalidConcatFactor`] if `concat_factor` is not `1`, `2`, `4`, or `8`,
    /// [`SpectrogramError::MissingHeader`] when resuming a database without a header row,
    /// or [`SpectrogramError::Io`], [`SpectrogramError::Sqlite`], [`SpectrogramError::Json`], or
    /// [`SpectrogramError::Compression`] on storage or decoding failures.
    pub fn open(
        db_name: impl Into<String>,
        db_dir: &Path,
        config: SpectrogramConfig,
        mode: SpectrogramMode,
    ) -> Result<Self> {
        let db_name = db_name.into();
        std::fs::create_dir_all(db_dir)?;
        let db_path = db_dir.join(&db_name).with_extension("db");
        let connection = Connection::open(&db_path)?;

        let mut sp = Self {
            db_name,
            db_path,
            connection,
            buffers: Buffers::new(config.deque_length),
            paused: false,
            state: SpectrogramState::Loaded,
            device_id: String::new(),
            connection_key: String::new(),
            spect_channels: 0,
            concat_factor: 1,
            save_interval: 1.0,
            calibration_coeff: Vec::new(),
            header_meta: Value::Null,
            start_date: now_secs(),
            config,
            events: VecDeque::new(),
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
                sp.spect_channels = (spect_channels as f64 / concat_factor as f64).round() as usize;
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
    /// Drains and returns all pending [`SpectrogramEvent`] values in FIFO order.
    pub fn drain_events(&mut self) -> Vec<SpectrogramEvent> {
        self.events.drain(..).collect()
    }
    /// Returns the instrument/device identifier stored in the database header.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
    /// Returns the live `RunManager` device key used to filter incoming packets.
    pub fn connection_key(&self) -> &str {
        &self.connection_key
    }
    /// Overrides the live `RunManager` device key used to filter incoming packets.
    pub fn set_connection_key(&mut self, key: impl Into<String>) {
        self.connection_key = key.into();
    }
    /// Returns the number of channels per stored spectrogram row after rebinning.
    pub const fn spect_channels(&self) -> usize {
        self.spect_channels
    }
    /// Returns the channel rebinning factor (`1`, `2`, `4`, or `8`).
    pub const fn concat_factor(&self) -> usize {
        self.concat_factor
    }
    /// Returns the minimum interval between persisted rows in seconds.
    pub const fn save_interval(&self) -> f64 {
        self.save_interval
    }
    /// Returns the energy calibration polynomial coefficients (`keV`).
    pub fn calibration_coeff(&self) -> &[f64] {
        &self.calibration_coeff
    }
    /// Returns the session start Unix timestamp in seconds.
    pub const fn start_date(&self) -> f64 {
        self.start_date
    }
    /// Enqueues a [`SpectrogramEvent::DataUpdated`] snapshot of the current buffers.
    pub fn request_data(&mut self) {
        let snapshot = self.build_snapshot(None, None);
        self.events.push_back(SpectrogramEvent::DataUpdated {
            db_name: self.db_name.clone(),
            data: snapshot,
        });
    }
    /// Pauses or resumes live packet recording; resuming clears the differential baseline to prevent a post-pause spike.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            self.state = SpectrogramState::Paused;
        } else {
            self.state = SpectrogramState::Active;
            // INVARIANT: Clear `latest_spectrum` on resume so the next packet establishes a
            // fresh diff baseline instead of producing a post-pause count spike.
            self.buffers.latest_spectrum = None;
        }
    }
    /// Consumes the spectrogram and closes its SQLite connection.
    pub fn close(self) {
        // Drop closes the SQLite handle.
    }
    /// Accumulates a real-time count-rate/dose-rate sample when `name` matches [`Self::connection_key`] and recording is active.
    pub fn receive_current(&mut self, name: &str, current: &WrappedRealTimePackage) {
        if name != self.connection_key || self.paused {
            return;
        }
        self.buffers.cps += current.cps;
        self.buffers.dose_rate += current.dr;
        self.buffers.received_values += 1;
    }
    /// Updates the latest detector temperature from a status packet when `name` matches [`Self::connection_key`] and recording is active.
    pub fn receive_status(&mut self, name: &str, status: &WrappedStatusPackage) {
        if name != self.connection_key || self.paused {
            return;
        }
        self.buffers.temperature = status.temperature;
    }
    /// Records the latest valid GPS fix (requiring `valid == true` and both `latitude` and `longitude`).
    pub fn receive_gps(&mut self, data: &GpsData) {
        if data.valid && data.latitude.is_some() && data.longitude.is_some() {
            self.buffers.latest_gps = Some(data.clone());
        }
    }
    /// Processes an incoming live spectrum packet, emitting a snapshot and persisting a SQLite row once `save_interval` elapses.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrogramError::ChannelMismatch`] if the spectrum length changes,
    /// [`SpectrogramError::NegativeDiff`] if any channel count decreases relative to the previous sample,
    /// or [`SpectrogramError::Compression`], [`SpectrogramError::Json`], [`SpectrogramError::Io`], or
    /// [`SpectrogramError::Sqlite`] if persistence fails.
    pub fn receive_spectrum(&mut self, name: &str, package: &WrappedSpectrumPackage) -> Result<()> {
        if name != self.connection_key || self.paused {
            return Ok(());
        }

        let spectrum = package.y_axis.clone();

        // First sample establishes the diff baseline.
        if self.buffers.latest_spectrum.is_none() {
            self.buffers.latest_spectrum = Some(spectrum);
            self.buffers.latest_timestamp = package.timestamp;
            return Ok(());
        }

        let new_ts = package.timestamp;

        // NOTE: Gate on banker's-rounded timestamps so small poll jitter around
        // `save_interval` does not skip or double-record rows.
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
                *acc += &processed;
            }
            None => {
                self.buffers.accumulated_spectrum = Some(processed.clone());
            }
        }

        self.buffers.spectrum_view_queue.push(processed.clone());

        let avg_cps = self.buffers.cps / self.buffers.received_values.max(1) as f64;
        let avg_dr = self.buffers.dose_rate / self.buffers.received_values.max(1) as f64;

        self.buffers.timedelta_queue.push(dt);
        self.buffers.gps_queue.push(self.buffers.latest_gps.clone());
        self.buffers.count_rate_queue.push(avg_cps);
        self.buffers.dose_rate_queue.push(avg_dr);
        self.buffers.duration += dt;
        if self.buffers.dose_rate != 0.0 {
            // NOTE: Convert dose rate from uSv/h to uSv via `dt / 3600.0`.
            self.buffers.accumulated_dose_estimate =
                (avg_dr / 3600.0).mul_add(dt, self.buffers.accumulated_dose_estimate);
        }

        // NOTE: Enqueue the UI snapshot before SQLite persistence so renderers update promptly.
        let snapshot = self.build_snapshot(Some(processed.clone()), Some(dt));
        self.events.push_back(SpectrogramEvent::DataUpdated {
            db_name: self.db_name.clone(),
            data: snapshot,
        });

        let meta = self.build_meta(package);
        self.insert_spectrogram(new_ts, avg_cps, avg_dr, &processed, meta)?;
        self.update_summary(new_ts)?;

        self.buffers.received_values = 0;
        self.buffers.cps = 0.0;
        self.buffers.dose_rate = 0.0;

        Ok(())
    }
    /// Resizes all rolling in-memory queues to `new_len`, evicting oldest entries when shrinking.
    pub fn resize_deque(&mut self, new_len: usize) {
        self.buffers.spectrum_view_queue.resize(new_len);
        self.buffers.timestamp_queue.resize(new_len);
        self.buffers.timedelta_queue.resize(new_len);
        self.buffers.gps_queue.resize(new_len);
        self.buffers.count_rate_queue.resize(new_len);
        self.buffers.dose_rate_queue.resize(new_len);
    }
    fn build_snapshot(
        &self,
        latest_spectrum: Option<Array1<f64>>,
        time_delta: Option<f64>,
    ) -> Arc<WrappedSpectrogramData> {
        Arc::new(WrappedSpectrogramData {
            db_name: self.db_name.clone(),
            instrument: self.device_id.clone(),
            calibration_coefficients: self.calibration_coeff.clone(),
            start_date: self.start_date,
            duration: self.buffers.duration,
            concat: self.concat_factor,
            spect_channels: self.spect_channels,
            save_interval: self.save_interval,
            latest_spectrum: latest_spectrum.or_else(|| self.buffers.accumulated_spectrum.clone()),
            spectrogram: self.buffers.spectrum_view_queue.to_vec(),
            timestamp_deque: self.buffers.timestamp_queue.to_vec(),
            // NOTE: `0.0` is the sentinel for "no newly recorded delta" on refresh/resume snapshots.
            time_delta: time_delta.unwrap_or(0.0),
            estimated_dose: self.buffers.accumulated_dose_estimate,
            status: self.state,
            gps_queue: self.buffers.gps_queue.to_vec(),
            count_rate_queue: self.buffers.count_rate_queue.to_vec(),
            dose_rate_queue: self.buffers.dose_rate_queue.to_vec(),
        })
    }
    fn init_database(&self) -> Result<()> {
        // INVARIANT: `header` and `summary` are singleton rows (`CHECK (id = 1)`); `avg_cps`,
        // `avg_dr`, and `temperature` in `spectrogram` are stored as fixed-point milli-units (* 1000).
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
        self.connection.execute(
            "INSERT OR IGNORE INTO header
             (id, created, device_id, channels, calibration, concat, save_interval, meta)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                self.start_date,
                self.device_id,
                self.spect_channels as i64,
                cal_json,
                self.concat_factor as i64,
                self.save_interval,
                meta_json,
            ],
        )?;

        Ok(())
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
            // Table names come from sqlite_master; safe to interpolate after
            // quoting — but table names are schema-controlled, so simple
            // identifier quoting is enough.
            self.connection
                .execute(&format!("DROP TABLE IF EXISTS \"{table}\""), [])?;
        }
        self.init_database()
    }
    fn load_from_db(&mut self) -> Result<()> {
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
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => SpectrogramError::MissingHeader,
                other => SpectrogramError::Sqlite(other),
            })?;

        self.start_date = created;
        self.device_id = device_id;
        self.spect_channels = channels as usize;
        self.concat_factor = concat as usize;
        self.save_interval = save_interval;
        self.calibration_coeff = match calibration {
            Some(s) if !s.is_empty() => serde_json::from_str(&s)?,
            _ => Vec::new(),
        };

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
                    Some(Array1::from_iter(counts.into_iter().map(|v| v as f64)));
            }
            self.buffers.duration = total_duration;
            self.buffers.accumulated_dose_estimate = total_dose.unwrap_or(0.0);
            self.buffers.latest_timestamp = last_update.unwrap_or(0.0);
        }

        let limit = self.buffers.spectrum_view_queue.capacity() as i64;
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

        // INVARIANT: Query returns newest-first (`ORDER BY timestamp DESC`); reverse before
        // pushing so all rolling deques stay in chronological oldest-to-newest order.
        for (ts, avg_cps, avg_dr, lat, lon, spec_blob, _meta) in rows.into_iter().rev() {
            let counts = decompress_spectrum(&spec_blob, self.spect_channels)?;
            let spectrum: Array1<f64> = Array1::from_iter(counts.into_iter().map(|v| v as f64));
            self.buffers.spectrum_view_queue.push(spectrum);
            self.buffers.timestamp_queue.push(ts);
            // NOTE: Rescale persisted fixed-point milli-units back to CPS and uSv/h.
            self.buffers.count_rate_queue.push(avg_cps as f64 / 1000.0);
            let dr = avg_dr.map(|v| v as f64 / 1000.0).unwrap_or(f64::NAN);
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

        let mut diff = Array1::<f64>::zeros(spectrum.len());
        for i in 0..spectrum.len() {
            let d = spectrum[i] - prev[i];
            if d < 0.0 {
                return Err(SpectrogramError::NegativeDiff {
                    channel: i,
                    value: d,
                });
            }
            diff[i] = d;
        }

        self.buffers.latest_spectrum = Some(spectrum.clone());

        // Concat: pad to a multiple of concat_factor, reshape, sum groups.
        let cf = self.concat_factor;
        let pad = (cf - (diff.len() % cf)) % cf;
        let padded_len = diff.len() + pad;
        let n_out = padded_len / cf;
        let mut result = Array1::<f64>::zeros(n_out);
        for i in 0..n_out {
            let mut acc = 0.0;
            for k in 0..cf {
                let idx = i * cf + k;
                if idx < diff.len() {
                    acc += diff[idx];
                }
            }
            result[i] = acc;
        }
        Ok(result)
    }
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
    fn insert_spectrogram(
        &self,
        timestamp: f64,
        avg_cps: f64,
        avg_dr: f64,
        processed: &Array1<f64>,
        meta: Value,
    ) -> Result<()> {
        let avg_cps_int: i64 = (avg_cps * 1000.0).round() as i64;
        let avg_dr_int: Option<i64> = if avg_dr.is_nan() {
            None
        } else {
            Some((avg_dr * 1000.0).round() as i64)
        };
        let temp_int: Option<i64> = if self.buffers.temperature.is_nan() {
            None
        } else {
            Some((self.buffers.temperature * 1000.0).round() as i64)
        };
        let (lat, lon) = self
            .buffers
            .latest_gps
            .as_ref()
            .map_or((None, None), |g| (g.latitude, g.longitude));

        let spectrum_bytes = compress_spectrum_f64(&processed.to_vec())?;

        let meta_bytes: Option<Vec<u8>> = if meta.as_object().map(|m| m.is_empty()).unwrap_or(true)
        {
            None
        } else {
            let raw = serde_json::to_vec(&meta)?;
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::new(6));
            use std::io::Write;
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
    fn update_summary(&self, ts: f64) -> Result<()> {
        let acc_bytes = match &self.buffers.accumulated_spectrum {
            Some(acc) => compress_spectrum_f64(&acc.to_vec())?,
            None => Vec::new(),
        };
        let dose = if self.buffers.accumulated_dose_estimate != 0.0 {
            self.buffers.accumulated_dose_estimate
        } else {
            0.0
        };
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

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// Silence the unused warning when `meta` is always empty.
#[allow(dead_code)]
fn zlib_decompress(data: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut dec = ZlibDecoder::new(data);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bounded_deque_and_spectrogram_lifecycle() {
        let mut dq = BoundedDeque::new(2);
        assert!(dq.is_empty());
        assert_eq!(dq.capacity(), 2);
        dq.push(1);
        dq.push(2);
        dq.push(3);
        assert_eq!(dq.len(), 2);
        assert_eq!(dq.last(), Some(&3));
        assert_eq!(dq.iter().copied().collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(dq.to_vec(), vec![2, 3]);
        dq.resize(1);
        assert_eq!(dq.to_vec(), vec![3]);
        let nan_dq = BoundedDeque::filled_nan(2);
        assert_eq!(nan_dq.len(), 2);

        let dir = std::env::temp_dir().join("luracs_test_spectogram");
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
                    save_interval: 1.0,
                    spect_channels: 4,
                    device_id: "dev0".into(),
                    calibration_coeff: vec![1.0, 0.0],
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
                save_interval: 1.0,
                spect_channels: 4,
                device_id: "dev0".into(),
                calibration_coeff: vec![1.0, 0.0],
                concat_factor: 1,
                header_meta: json!({"note": "test"}),
            },
        )
        .unwrap();
        assert_eq!(sp.device_id(), "dev0");
        assert_eq!(sp.spect_channels(), 4);
        assert_eq!(sp.concat_factor(), 1);
        assert!((sp.save_interval() - 1.0).abs() < 1e-12);
        assert_eq!(sp.calibration_coeff(), &[1.0, 0.0]);
        let _ = sp.start_date();

        sp.receive_current(
            "dev0",
            &WrappedRealTimePackage {
                cps: 12.0,
                dr: 0.5,
                timestamp: 100.0,
                ..Default::default()
            },
        );
        sp.receive_status(
            "dev0",
            &WrappedStatusPackage {
                temperature: 25.0,
                timestamp: 100.0,
                ..Default::default()
            },
        );
        sp.receive_gps(&GpsData {
            valid: true,
            latitude: Some(48.0),
            longitude: Some(11.0),
            ..Default::default()
        });

        // First & second spectrum (diff >= 0, triggers DB save)
        sp.receive_spectrum(
            "dev0",
            &WrappedSpectrumPackage {
                y_axis: vec![1.0, 2.0, 3.0, 4.0].into(),
                live_time: 1.0,
                real_time: Some(1.0),
                calib_coeff: None,
                timestamp: 100.0,
            },
        )
        .unwrap();
        sp.receive_spectrum(
            "dev0",
            &WrappedSpectrumPackage {
                y_axis: vec![2.0, 4.0, 6.0, 8.0].into(),
                live_time: 2.0,
                real_time: Some(2.0),
                calib_coeff: None,
                timestamp: 102.0,
            },
        )
        .unwrap();

        // Channel mismatch error (after baseline is established)
        assert!(matches!(
            sp.receive_spectrum(
                "dev0",
                &WrappedSpectrumPackage {
                    y_axis: vec![1.0, 2.0].into(),
                    live_time: 1.0,
                    real_time: Some(1.0),
                    calib_coeff: None,
                    timestamp: 103.0,
                }
            ),
            Err(SpectrogramError::ChannelMismatch { .. })
        ));

        // Negative diff error
        assert!(matches!(
            sp.receive_spectrum(
                "dev0",
                &WrappedSpectrumPackage {
                    y_axis: vec![0.0, 4.0, 6.0, 8.0].into(),
                    live_time: 3.0,
                    real_time: Some(3.0),
                    calib_coeff: None,
                    timestamp: 104.0,
                }
            ),
            Err(SpectrogramError::NegativeDiff { .. })
        ));

        sp.set_paused(true);
        sp.set_paused(false);
        sp.request_data();
        sp.resize_deque(4);
        assert!(!sp.drain_events().is_empty());
        sp.close();

        // Concat factor 2 + overwrite existing DB (clean_db)
        let mut sp2 = Spectrogram::open(
            "sg_test",
            &dir,
            cfg,
            SpectrogramMode::New {
                save_interval: 1.0,
                spect_channels: 4,
                device_id: "dev0".into(),
                calibration_coeff: vec![1.0, 0.0],
                concat_factor: 2,
                header_meta: Value::Null,
            },
        )
        .unwrap();
        assert_eq!(sp2.spect_channels(), 2);
        sp2.receive_spectrum(
            "dev0",
            &WrappedSpectrumPackage {
                y_axis: vec![1.0, 2.0, 3.0, 4.0].into(),
                live_time: 1.0,
                real_time: Some(1.0),
                calib_coeff: None,
                timestamp: 100.0,
            },
        )
        .unwrap();
        sp2.receive_spectrum(
            "dev0",
            &WrappedSpectrumPackage {
                y_axis: vec![2.0, 4.0, 6.0, 8.0].into(),
                live_time: 2.0,
                real_time: Some(2.0),
                calib_coeff: None,
                timestamp: 102.0,
            },
        )
        .unwrap();
        sp2.close();

        // Resume from DB
        let mut resumed = Spectrogram::open("sg_test", &dir, cfg, SpectrogramMode::Resume).unwrap();
        assert!(!resumed.drain_events().is_empty());
        resumed.close();

        drop(std::fs::remove_dir_all(&dir));
    }
}
