//! SQLite parser for spectrogram and spectrum-log databases.
//!
//! Reads three tables: `header` (device metadata, `id = 1`), `summary`
//! (accumulated spectrum and totals, `id = 1`), and `spectrogram` (time-series
//! spectra, count rate, dose rate, temperature, GPS coordinates, and JSON
//! metadata).

use flate2::read::ZlibDecoder;
use jiff::ZonedDateTime;
use luracs_domain::datetime;
use luracs_numerics::{CompressionError, decompress_spectrum};
use ndarray::{Array1, Array2};
use rusqlite::{Connection, params, params_from_iter, types::Value as SqlValue};
use serde_json::Value as JsonValue;
use std::io::Read;
use std::path::Path;
use thiserror::Error;

/// Error returned when opening or querying a spectrogram SQLite database.
#[derive(Debug, Error)]
pub enum DbParseError {
    /// Underlying SQLite driver error.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// I/O error while reading or inflating compressed metadata blobs.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON deserialization failure for calibration coefficients or row metadata.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Decompression failure for a stored spectrum blob.
    #[error("decompression error: {0}")]
    Decompress(#[from] CompressionError),

    /// Required `header` row (`id = 1`) was missing.
    #[error("no header row found in database")]
    NoHeader,

    /// Required `summary` row (`id = 1`) was missing.
    #[error("no summary row found in database")]
    NoSummary,

    /// Stored Unix timestamp (seconds) could not be converted to a datetime.
    #[error("invalid unix timestamp: {0}")]
    InvalidTimestamp(i64),

    /// Flattened spectrogram buffer length did not match `(rows, channels)`.
    #[error("spectra buffer is not row-major shape ({rows}, {channels}): {msg}")]
    ShapeMismatch {
        /// Number of spectrogram rows.
        rows: usize,
        /// Number of channels per spectrum from the header.
        channels: usize,
        /// Underlying `ndarray` shape error message.
        msg: String,
    },

    /// Query attempted after [`DbParser::close`] released the connection.
    #[error("DbParser has been closed")]
    Closed,
}

/// Convenience result alias for spectrogram database operations.
pub type DbResult<T> = std::result::Result<T, DbParseError>;

/// Device and acquisition metadata stored in the database `header` table.
#[derive(Debug, Clone)]
pub struct DbHeader {
    /// Database creation timestamp.
    pub created: ZonedDateTime,
    /// Detector or logging device identifier.
    pub device_id: String,
    /// Number of channels per stored spectrum.
    pub channels: usize,
    /// Hardware channel concatenation factor (`1` means no binning).
    pub concat: i64,
    /// Interval between saved spectrogram rows, in seconds.
    pub save_interval: f64,
    /// Energy calibration polynomial coefficients (matching [`luracs_domain::Spectrum::apply_calibration`]).
    pub calibration: Vec<f64>,
    /// Raw metadata string from the header row.
    pub meta: String,
}

/// Accumulated totals stored in the database `summary` table.
#[derive(Debug, Clone)]
pub struct DbSummary {
    /// Total measurement duration, in seconds.
    pub total_duration: f64,
    /// Total accumulated dose.
    pub total_dose: f64,
    /// Timestamp of the last summary update.
    pub last_update: ZonedDateTime,
    /// Summed channel counts across the full acquisition.
    pub total_spectrum: Array1<f64>,
}

/// Columnar spectrogram slice returned by [`DbParser`] time-series queries.
#[derive(Debug, Clone)]
pub struct DbDataColumns {
    /// Row timestamps as Unix epoch seconds.
    pub timestamps: Array1<f64>,
    /// Row timestamps converted to [`ZonedDateTime`].
    pub timestamps_datetime: Vec<ZonedDateTime>,
    /// Sensor temperatures in degrees Celsius (`NaN` when absent or zero).
    pub temperatures: Array1<f32>,
    /// Average count rates in counts/s.
    pub avg_cps: Array1<f32>,
    /// Average dose rates (`NaN` when absent or zero).
    pub avg_dr: Array1<f32>,
    /// GPS longitudes in decimal degrees (`NaN` when absent).
    pub longitude: Array1<f64>,
    /// GPS latitudes in decimal degrees (`NaN` when absent).
    pub latitude: Array1<f64>,
    /// Channel count matrix with shape `(rows, channels)`.
    pub spectra: Array2<i32>,
    /// Inflated per-row JSON metadata objects.
    pub meta: Vec<JsonValue>,
}

struct SpectrogramRow {
    timestamp: f64,
    avg_cps: f64,
    avg_dr: Option<f64>,
    temperature: Option<f64>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    spectrum_blob: Vec<u8>,
    meta_blob: Option<Vec<u8>>,
}

/// Reader for SQLite spectrogram and spectrum-log databases.
pub struct DbParser {
    // NOTE: `Option` allows `close()` to drop the underlying SQLite handle early.
    connection: Option<Connection>,
    channels: usize,
}

impl DbParser {
    /// Opens a spectrogram SQLite database at `path` and reads its header.
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Sqlite`] if the file cannot be opened or
    /// queried, [`DbParseError::NoHeader`] if the `header` row is missing, or
    /// [`DbParseError::Json`] / [`DbParseError::InvalidTimestamp`] if header
    /// fields are malformed.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use luracs_io::DbParser;
    ///
    /// let parser = DbParser::open("recording.db")?;
    /// let header = parser.get_header()?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(path: impl AsRef<Path>) -> DbResult<Self> {
        let path = path.as_ref();
        let conn = Connection::open(path)?;
        let parser = Self::from_connection(conn)?;
        tracing::debug!(path = %path.display(), channels = parser.channels, "Opened spectrogram database");
        Ok(parser)
    }

    /// Wraps an existing [`rusqlite::Connection`] and validates its `header` row.
    ///
    /// # Errors
    ///
    /// Returns any error produced by [`Self::get_header`] while loading the
    /// channel count from `header`.
    pub fn from_connection(conn: Connection) -> DbResult<Self> {
        let mut parser = Self {
            connection: Some(conn),
            channels: 0,
        };
        let header = parser.get_header()?;
        parser.channels = header.channels;
        Ok(parser)
    }

    /// Closes the underlying SQLite connection; subsequent queries return [`DbParseError::Closed`].
    pub fn close(&mut self) {
        self.connection = None;
    }

    /// Reads the single device metadata row from the `header` table (`id = 1`).
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Closed`] if the parser was closed,
    /// [`DbParseError::NoHeader`] if no row exists, [`DbParseError::Sqlite`] on
    /// query failure, [`DbParseError::Json`] if calibration JSON is invalid, or
    /// [`DbParseError::InvalidTimestamp`] if `created` cannot be converted.
    pub fn get_header(&self) -> DbResult<DbHeader> {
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
            Some(s) if !s.is_empty() => serde_json::from_str(&s)?,
            _ => Vec::new(),
        };

        let created = datetime::from_unix_secs(created_secs as i64)
            .ok_or(DbParseError::InvalidTimestamp(created_secs as i64))?;

        Ok(DbHeader {
            created,
            device_id,
            channels: channels_i64 as usize,
            concat,
            save_interval,
            calibration,
            meta,
        })
    }
    /// Reads the accumulated spectrum and totals from the `summary` table (`id = 1`).
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Closed`] if closed, [`DbParseError::NoSummary`]
    /// if no summary row exists, [`DbParseError::Sqlite`] on query failure,
    /// [`DbParseError::Decompress`] if the spectrum blob is corrupt, or
    /// [`DbParseError::InvalidTimestamp`] if `last_update` is invalid.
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
                Array1::from_iter(counts.into_iter().map(|v| v as f64))
            }
            _ => Array1::zeros(self.channels),
        };

        let last_update = datetime::from_unix_secs(last_update_secs as i64)
            .ok_or(DbParseError::InvalidTimestamp(last_update_secs as i64))?;

        Ok(DbSummary {
            total_duration,
            total_dose,
            last_update,
            total_spectrum,
        })
    }
    /// Queries all spectrogram rows within the inclusive `[start_date, end_date]` range, ordered oldest to newest.
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Closed`] if closed, [`DbParseError::Sqlite`] on
    /// query failure, or decompression, JSON, timestamp, or shape errors while
    /// unpacking rows.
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
        for r in iter {
            rows.push(r?);
        }
        self.rows_to_datacolumns(rows)
    }
    /// Queries the `nr_of_rows` most recent spectrogram rows, returned oldest to newest.
    ///
    /// # Errors
    ///
    /// Returns [`DbParseError::Closed`] if closed, [`DbParseError::Sqlite`] on
    /// query failure, or decompression, JSON, timestamp, or shape errors while
    /// unpacking rows.
    pub fn get_spectrogram_rows(&self, nr_of_rows: usize) -> DbResult<DbDataColumns> {
        let mut stmt = self.conn()?.prepare(
            "SELECT timestamp, avg_cps, avg_dr, temperature,
                    latitude, longitude, spectrum, meta
             FROM spectrogram
             ORDER BY timestamp DESC
             LIMIT ?",
        )?;

        let iter = stmt.query_map(params![nr_of_rows as i64], row_to_spectrogram_row)?;

        let mut rows: Vec<SpectrogramRow> = Vec::with_capacity(nr_of_rows);
        for r in iter {
            rows.push(r?);
        }
        // INVARIANT: Query selects the newest rows via `ORDER BY timestamp DESC LIMIT ?`;
        // reverse so callers always receive chronological order.
        rows.reverse();
        self.rows_to_datacolumns(rows)
    }
    fn conn(&self) -> DbResult<&Connection> {
        self.connection.as_ref().ok_or(DbParseError::Closed)
    }
    fn rows_to_datacolumns(&self, rows: Vec<SpectrogramRow>) -> DbResult<DbDataColumns> {
        let n = rows.len();
        let ch = self.channels;

        let mut timestamps = Vec::with_capacity(n);
        let mut timestamps_datetime = Vec::with_capacity(n);
        let mut temperatures = Vec::with_capacity(n);
        let mut avg_cps = Vec::with_capacity(n);
        let mut avg_dr = Vec::with_capacity(n);
        let mut longitudes = Vec::with_capacity(n);
        let mut latitudes = Vec::with_capacity(n);
        let mut spectra_flat: Vec<i32> = Vec::with_capacity(n * ch);
        let mut meta = Vec::with_capacity(n);

        for r in rows {
            let dt = datetime::from_unix_secs(r.timestamp as i64)
                .ok_or(DbParseError::InvalidTimestamp(r.timestamp as i64))?;

            timestamps.push(r.timestamp);
            timestamps_datetime.push(dt);

            // NOTE: Sensor values are stored in milli-units; 0 encodes an unknown reading -> NaN.
            temperatures.push(match r.temperature {
                Some(t) if t != 0.0 => (t / 1000.0) as f32,
                _ => f32::NAN,
            });
            avg_cps.push((r.avg_cps / 1000.0) as f32);
            avg_dr.push(match r.avg_dr {
                Some(d) if d != 0.0 => (d / 1000.0) as f32,
                _ => f32::NAN,
            });

            latitudes.push(r.latitude.unwrap_or(f64::NAN));
            longitudes.push(r.longitude.unwrap_or(f64::NAN));

            let counts = decompress_spectrum(&r.spectrum_blob, ch)?;
            spectra_flat.extend(counts.into_iter().map(|v| v as i32));

            // NOTE: The `meta` column stores zlib-compressed UTF-8 JSON; NULL or empty blobs default to `{}`.
            let meta_value = match r.meta_blob {
                Some(blob) if !blob.is_empty() => {
                    let mut decoder = ZlibDecoder::new(&blob[..]);
                    let mut json_str = String::new();
                    decoder.read_to_string(&mut json_str)?;
                    serde_json::from_str(&json_str)?
                }
                _ => JsonValue::Object(serde_json::Map::new()),
            };
            meta.push(meta_value);
        }

        let spectra = Array2::from_shape_vec((n, ch), spectra_flat).map_err(|e| {
            DbParseError::ShapeMismatch {
                rows: n,
                channels: ch,
                msg: e.to_string(),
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

#[cfg(test)]
pub mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use luracs_numerics::compress_spectrum;
    use std::io::Write;

    /// Builds an in-memory SQLite database populated with sample `header`, `summary`, and `spectrogram` rows.
    ///
    /// # Panics
    ///
    /// Panics if SQLite schema creation, spectrum compression, or fixture insertion fails.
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
    fn test_db_parser_queries_and_close() {
        let conn = build_test_db_connection();
        let mut parser = DbParser::from_connection(conn).unwrap();

        let header = parser.get_header().unwrap();
        assert_eq!(header.device_id, "RC-102");
        assert_eq!(header.channels, 4);
        assert_eq!(header.calibration, vec![0.0, 2.0]);

        let summary = parser.get_summary().unwrap();
        assert!((summary.total_duration - 20.0).abs() < 1e-12);
        assert_eq!(
            summary.total_spectrum.as_slice().unwrap(),
            &[10.0, 20.0, 30.0, 40.0]
        );

        let cols = parser.get_spectrogram_by_date(None, None).unwrap();
        assert_eq!(cols.timestamps.len(), 2);
        assert_eq!(cols.spectra.dim(), (2, 4));
        assert!(cols.temperatures[1].is_nan());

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
        assert!(real_db.get_header().is_ok());
        real_db.close();
    }
}
