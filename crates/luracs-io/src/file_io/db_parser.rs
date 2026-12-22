//! SQLite parser for spectrogram and spectrum-log databases.
//!
//! Reads the three schema tables:
//! - `header` — singleton (`id = 1`) device metadata and calibration polynomial
//! - `summary` — singleton (`id = 1`) accumulated spectrum and exposure totals
//! - `spectrogram` — chronological time-series of spectra, count rates, dose rates, GPS, and metadata

use flate2::read::ZlibDecoder;
use jiff::ZonedDateTime;
use luracs_domain::datetime;
use luracs_numerics::{CompressionError, decompress_spectrum};
use ndarray::{Array1, Array2};
use rusqlite::{Connection, params, params_from_iter, types::Value as SqlValue};
use serde_json::Value as JsonValue;
use std::io::Read as _;
use std::path::Path;
use thiserror::Error;

use super::{f64_to_f32, f64_to_i64_saturating};

/// Columnar time-series extracted from the `spectrogram` table.
///
/// All arrays and vectors share the same length `N` (number of rows), ordered
/// chronologically from oldest to newest.
#[derive(Debug, Clone)]
pub struct DbDataColumns {
    /// Mean count rates in counts/s.
    pub avg_cps: Array1<f32>,
    /// Mean dose rates in µSv/h (`NaN` when unavailable).
    pub avg_dr: Array1<f32>,
    /// WGS-84 latitudes in decimal degrees (`NaN` when unavailable).
    pub latitude: Array1<f64>,
    /// WGS-84 longitudes in decimal degrees (`NaN` when unavailable).
    pub longitude: Array1<f64>,
    /// Decoded JSON metadata objects, one per row.
    pub meta: Vec<JsonValue>,
    /// Per-row channel counts with shape `(rows, channels)`.
    pub spectra: Array2<i32>,
    /// Detector temperatures in °C (`NaN` when unavailable).
    pub temperatures: Array1<f32>,
    /// Unix epoch timestamps in seconds.
    pub timestamps: Array1<f64>,
    /// Parsed timezone-aware timestamps corresponding to [`Self::timestamps`].
    pub timestamps_datetime: Vec<ZonedDateTime>,
}

/// Device metadata and calibration read from the singleton `header` table (`id = 1`).
#[derive(Debug, Clone)]
pub struct DbHeader {
    /// Energy calibration polynomial coefficients in keV (matches `Spectrum::apply_calibration`).
    pub calibration: Vec<f64>,
    /// Number of energy channels per spectrum.
    pub channels: usize,
    /// Physical-to-logical channel concatenation factor (`1` means unbinned).
    pub concat: i64,
    /// Recording creation timestamp.
    pub created: ZonedDateTime,
    /// Detector serial or identifier string.
    pub device_id: String,
    /// Raw JSON metadata string stored in the header row.
    pub meta: String,
    /// Logging cadence in seconds.
    pub save_interval: f64,
}

/// Errors returned while opening or querying a spectrogram SQLite database.
#[derive(Debug, Error)]
pub enum DbParseError {
    /// Query attempted after [`DbParser::close`] released the connection.
    #[error("DbParser has been closed")]
    Closed,

    /// Spectrum blob decompression failure.
    #[error("decompression error: {0}")]
    Decompress(#[from] CompressionError),

    /// Unix timestamp outside the representable range.
    #[error("invalid unix timestamp: {0}")]
    InvalidTimestamp(i64),

    /// I/O error while inflating zlib-compressed metadata blobs.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON deserialization error in calibration or row metadata.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Expected singleton row (`id = 1`) missing from the `header` table.
    #[error("no header row found in database")]
    NoHeader,

    /// Expected singleton row (`id = 1`) missing from the `summary` table.
    #[error("no summary row found in database")]
    NoSummary,

    /// Flattened spectrum buffer length does not match `(rows, channels)`.
    #[error("spectra buffer is not row-major shape ({rows}, {channels}): {msg}")]
    ShapeMismatch {
        /// Expected channel count per row.
        channels: usize,
        /// Underlying `ndarray` shape error message.
        msg: String,
        /// Number of spectrogram rows.
        rows: usize,
    },

    /// Underlying SQLite error from `rusqlite`.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Reader for `LuRaCs` SQLite spectrogram databases.
#[derive(Debug)]
pub struct DbParser {
    channels: usize,
    // INVARIANT: `None` after `close()`; all query methods check via `conn()`
    // and return `DbParseError::Closed`.
    connection: Option<Connection>,
}

/// Convenience result alias for spectrogram database queries.
pub type DbResult<T> = Result<T, DbParseError>;

/// Accumulated totals read from the singleton `summary` table (`id = 1`).
#[derive(Debug, Clone)]
pub struct DbSummary {
    /// Timestamp of the last summary update.
    pub last_update: ZonedDateTime,
    /// Total accumulated dose in µSv.
    pub total_dose: f64,
    /// Total accumulated measurement duration in seconds.
    pub total_duration: f64,
    /// Accumulated channel counts across the full recording.
    pub total_spectrum: Array1<f64>,
}

struct SpectrogramRow {
    avg_cps: f64,
    avg_dr: Option<f64>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    meta_blob: Option<Vec<u8>>,
    spectrum_blob: Vec<u8>,
    temperature: Option<f64>,
    timestamp: f64,
}

impl DbParser {
    /// Closes the underlying SQLite connection; subsequent queries return [`DbParseError::Closed`].
    pub fn close(&mut self) {
        self.connection = None;
    }
    fn conn(&self) -> DbResult<&Connection> {
        self.connection.as_ref().ok_or(DbParseError::Closed)
    }
    /// Wraps an existing [`Connection`] and immediately validates the `header` row.
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError`] if the `header` table is missing, malformed, or
    /// contains an invalid timestamp or calibration JSON.
    pub fn from_connection(conn: Connection) -> DbResult<Self> {
        let mut parser = Self {
            connection: Some(conn),
            channels: 0,
        };
        let header = parser.get_header()?;
        parser.channels = header.channels;
        Ok(parser)
    }
    /// Reads the singleton metadata row (`id = 1`) from the `header` table.
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Closed`] if closed, [`DbParseError::NoHeader`] if
    /// row `id = 1` does not exist, [`DbParseError::Json`] if `calibration` is
    /// invalid JSON, [`DbParseError::InvalidTimestamp`] if `created` is out of
    /// range, or [`DbParseError::Sqlite`] on query failure.
    pub fn get_header(&self) -> DbResult<DbHeader> {
        // INVARIANT: The database schema stores device metadata in a singleton
        // row with `id = 1`.
        let mut stmt = self.conn()?.prepare(
            "SELECT created, device_id, channels, calibration,
                    concat, save_interval, meta
             FROM header WHERE id = 1",
        )?;

        let mut rows = stmt.query([])?;
        let row = rows.next()?.ok_or(DbParseError::NoHeader)?;

        let created_secs: f64 = row.get(0)?;
        let device_id: String = row.get(1)?;
        let channels_i64: i64 = row.get(2)?;
        let calibration_raw: Option<String> = row.get(3)?;
        let concat: i64 = row.get(4)?;
        let save_interval: f64 = row.get(5)?;
        let meta: String = row.get(6)?;

        let calibration: Vec<f64> = match calibration_raw {
            Some(raw_cal) if !raw_cal.is_empty() => serde_json::from_str(&raw_cal)?,
            _ => Vec::new(),
        };

        let created_ts = f64_to_i64_saturating(created_secs);
        let created = datetime::from_unix_secs(created_ts)
            .ok_or(DbParseError::InvalidTimestamp(created_ts))?;

        Ok(DbHeader {
            created,
            device_id,
            channels: usize::try_from(channels_i64.max(0)).unwrap_or(usize::MAX),
            concat,
            save_interval,
            calibration,
            meta,
        })
    }
    /// Returns spectrogram rows within the inclusive `[start_date, end_date]` range, ordered oldest to newest.
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Closed`] if closed, [`DbParseError::Sqlite`] on
    /// query failure, [`DbParseError::Decompress`] if a spectrum blob is corrupt,
    /// [`DbParseError::Io`] or [`DbParseError::Json`] if a metadata blob fails to
    /// inflate/parse, or [`DbParseError::InvalidTimestamp`] for out-of-range
    /// timestamps.
    pub fn get_spectrogram_by_date(
        &self,
        start_date: Option<ZonedDateTime>,
        end_date: Option<ZonedDateTime>,
    ) -> DbResult<DbDataColumns> {
        let mut query = String::from(
            "SELECT timestamp, avg_cps, avg_dr, temperature,
                    latitude, longitude, spectrum, meta
             FROM spectrogram",
        );

        let mut conditions: Vec<&'static str> = Vec::new();
        let mut params: Vec<SqlValue> = Vec::new();

        if let Some(sd) = start_date {
            conditions.push("timestamp >= ?");
            params.push(SqlValue::Integer(sd.timestamp().as_second()));
        }
        if let Some(ed) = end_date {
            conditions.push("timestamp <= ?");
            params.push(SqlValue::Integer(ed.timestamp().as_second()));
        }
        if !conditions.is_empty() {
            query.push_str(" WHERE ");
            query.push_str(&conditions.join(" AND "));
        }
        query.push_str(" ORDER BY timestamp ASC");

        let mut stmt = self.conn()?.prepare(&query)?;
        let iter = stmt.query_map(params_from_iter(params), row_to_spectrogram_row)?;

        let mut rows = Vec::new();
        for row in iter {
            rows.push(row?);
        }
        self.rows_to_datacolumns(rows)
    }
    /// Returns the `nr_of_rows` most recent spectrogram rows, ordered oldest to newest.
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Closed`] if closed, [`DbParseError::Sqlite`] on
    /// query failure, [`DbParseError::Decompress`] if a spectrum blob is corrupt,
    /// [`DbParseError::Io`] or [`DbParseError::Json`] if a metadata blob fails to
    /// inflate/parse, or [`DbParseError::InvalidTimestamp`] for out-of-range
    /// timestamps.
    pub fn get_spectrogram_rows(&self, nr_of_rows: usize) -> DbResult<DbDataColumns> {
        // INVARIANT: Query `DESC LIMIT ?` to fetch the newest tail, then
        // reverse in memory so `DbDataColumns` is always chronological (ASC).
        let mut stmt = self.conn()?.prepare(
            "SELECT timestamp, avg_cps, avg_dr, temperature,
                    latitude, longitude, spectrum, meta
             FROM spectrogram
             ORDER BY timestamp DESC
             LIMIT ?",
        )?;

        let limit = i64::try_from(nr_of_rows).unwrap_or(i64::MAX);
        let iter = stmt.query_map(params![limit], row_to_spectrogram_row)?;

        let mut rows: Vec<SpectrogramRow> = Vec::with_capacity(nr_of_rows);
        for row in iter {
            rows.push(row?);
        }
        rows.reverse();
        self.rows_to_datacolumns(rows)
    }
    /// Reads the singleton accumulated totals (`id = 1`) from the `summary` table.
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Closed`] if closed, [`DbParseError::NoSummary`]
    /// if row `id = 1` does not exist, [`DbParseError::Decompress`] if the
    /// accumulated spectrum blob is corrupt, [`DbParseError::InvalidTimestamp`]
    /// if `last_update` is out of range, or [`DbParseError::Sqlite`] on query
    /// failure.
    pub fn get_summary(&self) -> DbResult<DbSummary> {
        let mut stmt = self.conn()?.prepare(
            "SELECT accumulated_spectrum, total_duration, total_dose, last_update
             FROM summary WHERE id = 1",
        )?;

        let mut rows = stmt.query([])?;
        let row = rows.next()?.ok_or(DbParseError::NoSummary)?;

        let acc_blob: Option<Vec<u8>> = row.get(0)?;
        let total_duration: f64 = row.get(1)?;
        let total_dose: f64 = row.get(2)?;
        let last_update_secs: f64 = row.get(3)?;

        let total_spectrum = match acc_blob {
            Some(blob) if !blob.is_empty() => {
                let counts = decompress_spectrum(&blob, self.channels)?;
                Array1::from_iter(counts.into_iter().map(f64::from))
            }
            _ => Array1::zeros(self.channels),
        };

        let last_update_ts = f64_to_i64_saturating(last_update_secs);
        let last_update = datetime::from_unix_secs(last_update_ts)
            .ok_or(DbParseError::InvalidTimestamp(last_update_ts))?;

        Ok(DbSummary {
            last_update,
            total_dose,
            total_duration,
            total_spectrum,
        })
    }

    /// Opens a spectrogram database at `path` and immediately validates its header.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use luracs_io::DbParser;
    ///
    /// let parser = DbParser::open("recording.db")?;
    /// let header = parser.get_header()?;
    /// println!("Device {} ({} channels)", header.device_id, header.channels);
    /// # Ok::<(), luracs_io::DbParseError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Sqlite`] if the file cannot be opened as SQLite,
    /// or any error from [`Self::get_header`].
    pub fn open<P: AsRef<Path>>(path: P) -> DbResult<Self> {
        let path = path.as_ref();
        let conn = Connection::open(path)?;
        let parser = Self::from_connection(conn)?;
        tracing::debug!(path = %path.display(), channels = parser.channels, "Opened spectrogram database");
        Ok(parser)
    }
    fn rows_to_datacolumns(&self, rows: Vec<SpectrogramRow>) -> DbResult<DbDataColumns> {
        let row_count = rows.len();
        let ch = self.channels;

        let mut timestamps = Vec::with_capacity(row_count);
        let mut timestamps_datetime = Vec::with_capacity(row_count);
        let mut temperatures = Vec::with_capacity(row_count);
        let mut avg_cps = Vec::with_capacity(row_count);
        let mut avg_dr = Vec::with_capacity(row_count);
        let mut longitudes = Vec::with_capacity(row_count);
        let mut latitudes = Vec::with_capacity(row_count);
        let mut spectra_flat: Vec<i32> = Vec::with_capacity(row_count.saturating_mul(ch));
        let mut meta = Vec::with_capacity(row_count);

        for row in rows {
            let ts = f64_to_i64_saturating(row.timestamp);
            let dt = datetime::from_unix_secs(ts).ok_or(DbParseError::InvalidTimestamp(ts))?;

            timestamps.push(row.timestamp);
            timestamps_datetime.push(dt);

            // NOTE: Database stores temperature, CPS, and dose rate scaled by
            // 1000 (milli-units); exact `0.0` is the sentinel for missing
            // temperature or dose rate and maps to `NaN`.
            temperatures.push(match row.temperature {
                Some(temp) if temp != 0.0_f64 => f64_to_f32(temp / 1000.0_f64),
                _ => f32::NAN,
            });
            avg_cps.push(f64_to_f32(row.avg_cps / 1000.0_f64));
            avg_dr.push(match row.avg_dr {
                Some(dose) if dose != 0.0_f64 => f64_to_f32(dose / 1000.0_f64),
                _ => f32::NAN,
            });

            latitudes.push(row.latitude.unwrap_or(f64::NAN));
            longitudes.push(row.longitude.unwrap_or(f64::NAN));

            let counts = decompress_spectrum(&row.spectrum_blob, ch)?;
            spectra_flat.extend(
                counts
                    .into_iter()
                    .map(|val| i32::from_le_bytes(val.to_le_bytes())),
            );

            let meta_value = match row.meta_blob {
                Some(blob) if !blob.is_empty() => {
                    let mut decoder = ZlibDecoder::new(&*blob);
                    let mut json_str = String::new();
                    decoder.read_to_string(&mut json_str)?;
                    serde_json::from_str(&json_str)?
                }
                _ => JsonValue::Object(serde_json::Map::new()),
            };
            meta.push(meta_value);
        }

        let spectra = Array2::from_shape_vec((row_count, ch), spectra_flat).map_err(|err| {
            DbParseError::ShapeMismatch {
                rows: row_count,
                channels: ch,
                msg: err.to_string(),
            }
        })?;

        Ok(DbDataColumns {
            timestamps: Array1::from_vec(timestamps),
            timestamps_datetime,
            temperatures: Array1::from_vec(temperatures),
            avg_cps: Array1::from_vec(avg_cps),
            avg_dr: Array1::from_vec(avg_dr),
            longitude: Array1::from_vec(longitudes),
            latitude: Array1::from_vec(latitudes),
            spectra,
            meta,
        })
    }
}

fn row_to_spectrogram_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SpectrogramRow> {
    Ok(SpectrogramRow {
        timestamp: row.get(0)?,
        avg_cps: row.get(1)?,
        avg_dr: row.get(2)?,
        temperature: row.get(3)?,
        latitude: row.get(4)?,
        longitude: row.get(5)?,
        spectrum_blob: row.get(6)?,
        meta_blob: row.get(7)?,
    })
}

/// Unit tests and in-memory SQLite fixture helpers for the spectrogram DB parser.
#[cfg(test)]
pub mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use luracs_numerics::compress_spectrum;
    use std::io::Write as _;

    /// Builds an in-memory SQLite spectrogram database populated with fixture rows for tests.
    ///
    /// # Panics
    ///
    /// Panics if SQLite setup or fixture compression fails.
    #[must_use]
    pub fn build_test_db_connection() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE header (
                id INTEGER PRIMARY KEY,
                created REAL,
                device_id TEXT,
                channels INTEGER,
                calibration TEXT,
                concat INTEGER,
                save_interval REAL,
                meta TEXT
            );
            CREATE TABLE summary (
                id INTEGER PRIMARY KEY,
                accumulated_spectrum BLOB,
                total_duration REAL,
                total_dose REAL,
                last_update REAL
            );
            CREATE TABLE spectrogram (
                timestamp REAL,
                avg_cps REAL,
                avg_dr REAL,
                temperature REAL,
                latitude REAL,
                longitude REAL,
                spectrum BLOB,
                meta BLOB
            );",
        )
        .unwrap();

        let spec_blob = compress_spectrum(&[10, 20, 30, 40]).unwrap();
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(br#"{"note":"ok"}"#).unwrap();
        let meta_blob = enc.finish().unwrap();

        conn.execute(
            "INSERT INTO header VALUES (1, 1700000000.0, 'RC-102', 4, '[0.0, 2.0]', 2, 1.0, '{}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO summary VALUES (1, ?1, 20.0, 0.5, 1700000020.0)",
            [&spec_blob],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO spectrogram VALUES (1700000005.0, 5000.0, 120.0, 25000.0, 48.1, 11.5, ?1, ?2)",
            rusqlite::params![&spec_blob, &meta_blob],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO spectrogram VALUES (1700000010.0, 6000.0, NULL, 0.0, NULL, NULL, ?1, NULL)",
            rusqlite::params![&spec_blob],
        )
        .unwrap();

        conn
    }

    #[test]
    fn db_parser_queries_and_close() {
        let conn = build_test_db_connection();
        let mut parser = DbParser::from_connection(conn).unwrap();

        let header = parser.get_header().unwrap();
        assert_eq!(header.device_id, "RC-102");
        assert_eq!(header.channels, 4);
        assert_eq!(header.calibration, vec![0.0_f64, 2.0_f64]);

        let summary = parser.get_summary().unwrap();
        assert!((summary.total_duration - 20.0_f64).abs() < 1.0e-12_f64);
        assert_eq!(
            summary.total_spectrum.as_slice().unwrap(),
            &[10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64]
        );

        let cols = parser.get_spectrogram_by_date(None, None).unwrap();
        assert_eq!(cols.timestamps.len(), 2);
        assert_eq!(cols.spectra.dim(), (2, 4));
        assert!(cols.temperatures.get(1).copied().unwrap().is_nan());

        let t0 = datetime::from_unix_secs(1_700_000_000).unwrap();
        let t1 = datetime::from_unix_secs(1_700_000_008).unwrap();
        let filtered = parser.get_spectrogram_by_date(Some(t0), Some(t1)).unwrap();
        assert_eq!(filtered.timestamps.len(), 1);

        let recent = parser.get_spectrogram_rows(1).unwrap();
        assert_eq!(recent.timestamps.len(), 1);

        parser.close();
        assert!(matches!(parser.get_header(), Err(DbParseError::Closed)));

        let mut real_db = DbParser::open(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/Debug_Sg.db"
        )))
        .unwrap();
        real_db.get_header().unwrap();
        real_db.close();
    }
}
