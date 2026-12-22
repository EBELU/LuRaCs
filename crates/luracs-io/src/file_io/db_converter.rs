//! Converters from spectrogram SQLite databases to XLSX workbooks and [`Spectrum`] values.
//!
//! Each worksheet (`Header`, `Summary`, `Spectrogram`) is constructed column-wise
//! and padded with blank cells for uneven column lengths.

use std::path::Path;

use jiff::ZonedDateTime;
use luracs_domain::datetime;
use ndarray::{Array1, Axis};
use rust_xlsxwriter::{Workbook, Worksheet, XlsxError};
use thiserror::Error;

use luracs_domain::{Spectrum, SpectrumData};

use super::db_parser::{DbDataColumns, DbHeader, DbParseError, DbParser, DbSummary};
use super::{f64_to_u64_saturating, i64_to_f64};

#[derive(Debug, Clone)]
enum Cell {
    Empty,
    Float(f64),
    Int(i64),
    Str(String),
}

impl Cell {
    fn write(&self, ws: &mut Worksheet, row: u32, col: u16) -> Result<(), XlsxError> {
        match self {
            Self::Str(text) => {
                ws.write_string(row, col, text)?;
            }
            Self::Int(val) => {
                ws.write_number(row, col, i64_to_f64(*val))?;
            }
            Self::Float(val) => {
                ws.write_number(row, col, *val)?;
            }
            Self::Empty => {}
        }
        Ok(())
    }
}

/// Namespace for spectrogram database conversion and XLSX export helpers.
#[derive(Debug, Clone, Copy)]
pub struct DbWriter;

impl DbWriter {
    /// Builds a [`Spectrum`] from the database summary or a time-bounded spectrogram slice.
    ///
    /// When both `start_time` and `stop_time` are `None`, uses the pre-accumulated
    /// `summary` spectrum; otherwise sums all spectrogram rows in the inclusive
    /// range `[start_time, stop_time]`.
    ///
    /// # Errors
    ///
    /// Returns [`DbWriterError::DbParse`] if reading the header, summary, or
    /// spectrogram rows from `parser` fails.
    ///
    /// # Panics
    ///
    /// Panics if [`DbDataColumns`] violates its parallel-length invariant (i.e.
    /// `timestamps_datetime` is non-empty while `timestamps` is empty), which
    /// cannot occur for data returned by [`DbParser`].
    pub fn build_spectrum_from_db<P: AsRef<Path>>(
        parser: &DbParser,
        new_name: P,
        start_time: Option<ZonedDateTime>,
        stop_time: Option<ZonedDateTime>,
    ) -> DbWriterResult<Spectrum> {
        let new_path = new_name.as_ref();
        let stem = new_path
            .file_stem()
            .and_then(|file_stem| file_stem.to_str())
            .unwrap_or("spectrum")
            .to_owned();

        let header = parser.get_header()?;
        let summary = parser.get_summary()?;

        let mut new_spectrum = Spectrum::new(header.channels, stem.clone());
        new_spectrum.instrument_id = Some(header.device_id.clone());

        let (y_axis, live_time, start_date, end_date) =
            if start_time.is_none() && stop_time.is_none() {
                (
                    summary.total_spectrum.clone(),
                    summary.total_duration,
                    header.created.clone(),
                    summary.last_update,
                )
            } else {
                let data = parser.get_spectrogram_by_date(start_time, stop_time)?;

                let y_axis: Array1<f64> = data.spectra.map_axis(Axis(0), |col| {
                    col.iter().map(|&val| f64::from(val)).sum::<f64>()
                });

                if let (Some(first_dt), Some(last_dt), Some(&first_ts), Some(&last_ts)) = (
                    data.timestamps_datetime.first(),
                    data.timestamps_datetime.last(),
                    data.timestamps.first(),
                    data.timestamps.last(),
                ) {
                    (
                        y_axis,
                        last_ts - first_ts,
                        first_dt.clone(),
                        last_dt.clone(),
                    )
                } else {
                    (
                        y_axis,
                        0.0_f64,
                        header.created.clone(),
                        header.created.clone(),
                    )
                }
            };

        let total_counts = f64_to_u64_saturating(y_axis.sum().max(0.0_f64));

        let spectrum_data = SpectrumData {
            y_axis,
            channels: header.channels,
            total_counts,
            live_time,
            real_time: Some(live_time),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: Some(start_date),
            end_date: Some(end_date),
            spectrum_name: Some(stem),
            instrument: None,
        };
        new_spectrum.set_foreground(spectrum_data, None);

        // NOTE: Scale each polynomial coefficient by `concat^i` when physical
        // channels were binned into fewer logical channels (`E(c) = sum a_i (concat * c)^i`).
        let mut calibration = header.calibration.clone();
        if header.concat != 1 {
            let concat_f = i64_to_f64(header.concat);
            for (deg, coeff) in calibration.iter_mut().enumerate() {
                *coeff *= concat_f.powi(i32::try_from(deg).unwrap_or(i32::MAX));
            }
        }
        if !calibration.is_empty() {
            new_spectrum.apply_calibration(calibration);
        }

        Ok(new_spectrum)
    }

    /// Exports the full database to an XLSX workbook with `Header`, `Summary`, and `Spectrogram` sheets.
    ///
    /// Setting `include_spectrogram_data` to `false` omits the per-channel
    /// `Ch0..ChN` columns while keeping all timestamp, rate, temperature, GPS,
    /// and metadata columns.
    ///
    /// # Errors
    ///
    /// Returns [`DbWriterError::DbParse`] if querying `parser` fails, or
    /// [`DbWriterError::Xlsx`] if worksheet serialization or saving to
    /// `new_name` fails.
    pub fn export_full_xlsx<P: AsRef<Path>>(
        parser: &DbParser,
        new_name: P,
        include_spectrogram_data: bool,
    ) -> DbWriterResult<()> {
        let mut workbook = Workbook::new();

        {
            let header = parser.get_header()?;
            let ws = workbook.add_worksheet();
            ws.set_name("Header")?;
            header_to_sheet(&header).write(ws)?;
        }

        {
            let summary = parser.get_summary()?;
            let ws = workbook.add_worksheet();
            ws.set_name("Summary")?;
            summary_to_sheet(&summary).write(ws)?;
        }

        {
            let data = parser.get_spectrogram_by_date(None, None)?;
            let ws = workbook.add_worksheet();
            ws.set_name("Spectrogram")?;
            data_to_sheet(&data, include_spectrogram_data).write(ws)?;
        }

        let out_path = new_name.as_ref();
        workbook.save(out_path)?;
        tracing::info!(
            path = %out_path.display(),
            include_spectrogram_data,
            "Exported spectrogram database to XLSX"
        );
        Ok(())
    }
}

/// Errors returned while converting or exporting a spectrogram database.
#[derive(Debug, Error)]
pub enum DbWriterError {
    /// Database query or decompression error from [`DbParser`].
    #[error("database parse error: {0}")]
    DbParse(#[from] DbParseError),

    /// Excel workbook construction or save error.
    #[error("XLSX error: {0}")]
    Xlsx(#[from] XlsxError),
}

/// Convenience result alias for [`DbWriter`] operations.
pub type DbWriterResult<T> = Result<T, DbWriterError>;

struct Sheet {
    columns: Vec<Vec<Cell>>,
    headers: Vec<String>,
}

impl Sheet {
    const fn new() -> Self {
        Self {
            headers: Vec::new(),
            columns: Vec::new(),
        }
    }

    fn push(&mut self, header: impl Into<String>, cells: Vec<Cell>) {
        self.headers.push(header.into());
        self.columns.push(cells);
    }

    fn scalar(&mut self, header: impl Into<String>, cell: Cell) {
        self.push(header, vec![cell]);
    }

    fn write(self, ws: &mut Worksheet) -> Result<(), XlsxError> {
        for (col_idx, header) in self.headers.iter().enumerate() {
            let col_u16 = u16::try_from(col_idx).unwrap_or(u16::MAX);
            ws.write_string(0, col_u16, header)?;
        }
        let n_rows = self.columns.iter().map(Vec::len).max().unwrap_or(0);
        for row_idx in 0..n_rows {
            let row_u32 = u32::try_from(row_idx.saturating_add(1)).unwrap_or(u32::MAX);
            for (col_idx, col) in self.columns.iter().enumerate() {
                let col_u16 = u16::try_from(col_idx).unwrap_or(u16::MAX);
                let cell = col.get(row_idx).unwrap_or(&Cell::Empty);
                cell.write(ws, row_u32, col_u16)?;
            }
        }
        Ok(())
    }
}

fn data_to_sheet(cols: &DbDataColumns, include_spectra: bool) -> Sheet {
    let mut sheet = Sheet::new();

    sheet.push(
        "timestamps",
        cols.timestamps
            .iter()
            .map(|val| Cell::Float(*val))
            .collect(),
    );
    sheet.push(
        "timestamps_datetime",
        cols.timestamps_datetime
            .iter()
            .map(|dt| Cell::Str(datetime::to_rfc3339(dt)))
            .collect(),
    );
    sheet.push(
        "temperatures",
        cols.temperatures
            .iter()
            .map(|val| Cell::Float(f64::from(*val)))
            .collect(),
    );
    sheet.push(
        "avg_cps",
        cols.avg_cps
            .iter()
            .map(|val| Cell::Float(f64::from(*val)))
            .collect(),
    );
    sheet.push(
        "avg_dr",
        cols.avg_dr
            .iter()
            .map(|val| Cell::Float(f64::from(*val)))
            .collect(),
    );
    sheet.push(
        "longitude",
        cols.longitude.iter().map(|val| Cell::Float(*val)).collect(),
    );
    sheet.push(
        "latitude",
        cols.latitude.iter().map(|val| Cell::Float(*val)).collect(),
    );

    if include_spectra {
        let (nrows, ncols) = (cols.spectra.nrows(), cols.spectra.ncols());
        for col_idx in 0..ncols {
            let col: Vec<Cell> = (0..nrows)
                .map(|row_idx| {
                    let count = cols
                        .spectra
                        .get((row_idx, col_idx))
                        .copied()
                        .unwrap_or_default();
                    Cell::Int(i64::from(count))
                })
                .collect();
            sheet.push(format!("Ch{col_idx}"), col);
        }
    }

    sheet.push(
        "meta",
        cols.meta
            .iter()
            .map(|val| Cell::Str(val.to_string()))
            .collect(),
    );
    sheet
}

fn header_to_sheet(header: &DbHeader) -> Sheet {
    let mut sheet = Sheet::new();
    sheet.scalar("created", Cell::Str(datetime::to_rfc3339(&header.created)));
    sheet.scalar("device_id", Cell::Str(header.device_id.clone()));
    sheet.scalar(
        "channels",
        Cell::Int(i64::try_from(header.channels).unwrap_or(i64::MAX)),
    );
    sheet.scalar("concat", Cell::Int(header.concat));
    sheet.scalar("save_interval", Cell::Float(header.save_interval));
    sheet.push(
        "calibration",
        header
            .calibration
            .iter()
            .map(|coeff| Cell::Float(*coeff))
            .collect(),
    );
    sheet.scalar("meta", Cell::Str(header.meta.clone()));
    sheet
}

fn summary_to_sheet(sum: &DbSummary) -> Sheet {
    let mut sheet = Sheet::new();
    sheet.scalar("total_duration", Cell::Float(sum.total_duration));
    sheet.scalar("total_dose", Cell::Float(sum.total_dose));
    sheet.scalar(
        "last_update",
        Cell::Str(datetime::to_rfc3339(&sum.last_update)),
    );
    sheet.push(
        "total_spectrum",
        sum.total_spectrum
            .iter()
            .map(|val| Cell::Float(*val))
            .collect(),
    );
    sheet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_writer_export_xlsx_and_build_spectrum() {
        let dir = std::env::temp_dir().join("luracs_test_db_conv");
        std::fs::create_dir_all(&dir).unwrap();
        let xlsx_path = dir.join("db_export.xlsx");

        let conn = super::super::db_parser::tests::build_test_db_connection();
        let parser = DbParser::from_connection(conn).unwrap();

        DbWriter::export_full_xlsx(&parser, &xlsx_path, true).unwrap();
        assert!(xlsx_path.exists());

        let spec_full =
            DbWriter::build_spectrum_from_db(&parser, dir.join("full.xml"), None, None).unwrap();
        assert_eq!(spec_full.channels, 4);
        assert!(spec_full.calibrated);

        let t0 = datetime::from_unix_secs(1_700_000_000).unwrap();
        let t1 = datetime::from_unix_secs(1_700_000_020).unwrap();
        let spec_slice =
            DbWriter::build_spectrum_from_db(&parser, dir.join("slice.xml"), Some(t0), Some(t1))
                .unwrap();
        assert_eq!(spec_slice.channels, 4);
        assert_eq!(spec_slice.foreground.unwrap().total_counts, 200);

        drop(std::fs::remove_dir_all(&dir));
    }
}
