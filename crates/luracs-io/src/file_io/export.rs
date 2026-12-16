//! CSV and XLSX exporters for [`Spectrum`] channel data and [`Roi`] tables.
//!
//! Both formats share a common cell-based row builder so column headers and
//! per-row fields remain aligned.

use ndarray::Array1;
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError};
use std::path::{Path, PathBuf};

use luracs_domain::{Emission, Roi, Spectrum};
use thiserror::Error;

/// Error returned when exporting spectra or ROIs to CSV or XLSX.
#[derive(Debug, Error)]
pub enum CsvXlsxError {
    /// Filesystem I/O failure while creating or writing the output file.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// CSV serialization failure.
    #[error("CSV error: {0}")]
    Csv(#[from] csv::Error),

    /// XLSX workbook construction or save failure.
    #[error("XLSX error: {0}")]
    Xlsx(#[from] rust_xlsxwriter::XlsxError),
}

/// Convenience result alias for CSV and XLSX export operations.
pub type CsvXlsxResult<T> = std::result::Result<T, CsvXlsxError>;

#[derive(Debug, Clone)]
enum Cell {
    Text(String),
    Number(f64),
    // Fixed-decimal rounded numeric cell (round-half-to-even via `format!`).
    Rounded {
        value: f64,
        decimals: u32,
    },
    Empty,
}

impl Cell {
    fn to_csv_field(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Number(v) => v.to_string(),
            Self::Rounded { value, decimals } => {
                format!("{:.*}", *decimals as usize, value)
            }
            Self::Empty => String::new(),
        }
    }
}

// Round half-to-even to `decimals` fractional digits via `format!`.
fn round_to(value: f64, decimals: u32) -> f64 {
    if !value.is_finite() {
        return value;
    }
    format!("{:.*}", decimals as usize, value)
        .parse()
        .unwrap_or(value)
}

fn write_cell(
    ws: &mut Worksheet,
    row: u32,
    col: u16,
    cell: &Cell,
) -> std::result::Result<(), XlsxError> {
    match cell {
        Cell::Text(s) => {
            ws.write_string(row, col, s)?;
        }
        Cell::Number(v) => {
            ws.write_number(row, col, *v)?;
        }
        Cell::Rounded { value, decimals } => {
            let rounded = round_to(*value, *decimals);
            if *decimals == 0 {
                // Excel writes integer-looking values without a decimal
                // point when the number is whole.
                ws.write_number(row, col, rounded.round())?;
            } else {
                let fmt =
                    Format::new().set_num_format(format!("0.{}", "0".repeat(*decimals as usize)));
                ws.write_number_with_format(row, col, rounded, &fmt)?;
            }
        }
        Cell::Empty => { /* leave the cell blank */ }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Headers — single source of truth
// ---------------------------------------------------------------------------

const SPECTRUM_HEADERS: [&str; 3] = ["Energy/Channel [keV]", "Counts", "CPS"];

const ROI_HEADERS: [&str; 20] = [
    "Alias",
    "Lower Bound [keV]",
    "Upper Bound [keV]",
    "ROI Counts",
    "Live Time [s]",
    "Centroid [keV]",
    "FWHM [keV]",
    "FWHM Std [keV]",
    "Amplitude",
    "Peak Counts",
    "Peak Counts Std",
    "G",
    "G std",
    "B",
    "B std",
    "N",
    "N std",
    "Nuclide",
    "Photopeak [keV]",
    "Intensity [%]",
];

const ROI_COLS: usize = ROI_HEADERS.len();

// ---------------------------------------------------------------------------
// Row builders — the only place column data is produced
// ---------------------------------------------------------------------------

fn spectrum_rows(spectrum: &Spectrum) -> Vec<[Cell; 3]> {
    let acc = spectrum
        .get_foreground(false, false)
        .unwrap_or_else(|| Array1::zeros(spectrum.channels));
    let cps = spectrum
        .get_foreground(false, true)
        .unwrap_or_else(|| Array1::zeros(spectrum.channels));

    spectrum
        .x_axis
        .iter()
        .zip(acc.iter())
        .zip(cps.iter())
        .map(|((&e, &c), &cp)| [Cell::Number(e), Cell::Number(c), Cell::Number(cp)])
        .collect()
}

fn background_rows(spectrum: &Spectrum) -> Option<Vec<[Cell; 3]>> {
    spectrum.background.as_ref()?;
    let acc = spectrum.get_background(false, false)?;
    let cps = spectrum
        .get_background(false, true)
        .unwrap_or_else(|| Array1::zeros(spectrum.channels));

    Some(
        spectrum
            .x_axis
            .iter()
            .zip(acc.iter())
            .zip(cps.iter())
            .map(|((&e, &c), &cp)| [Cell::Number(e), Cell::Number(c), Cell::Number(cp)])
            .collect(),
    )
}

fn emission_nuclide_name(em: &Emission) -> String {
    if let Some(n) = &em.parent_nuclide {
        return n.to_name();
    }
    if em.is_annihilation() {
        "Annihilation".into()
    } else {
        String::new()
    }
}

fn roi_row(roi: &Roi) -> [Cell; ROI_COLS] {
    let mut row: Vec<Cell> = Vec::with_capacity(ROI_COLS);

    row.push(Cell::Text(roi.alias.clone()));
    row.push(Cell::Rounded {
        value: roi.roi_bound.0,
        decimals: 0,
    });
    row.push(Cell::Rounded {
        value: roi.roi_bound.1,
        decimals: 0,
    });
    row.push(Cell::Number(roi.roi_counts));
    row.push(Cell::Number(roi.live_time));

    match &roi.fit {
        Some(fit) => {
            row.extend([
                Cell::Rounded {
                    value: fit.mu(),
                    decimals: 4,
                },
                Cell::Rounded {
                    value: fit.fwhm(),
                    decimals: 4,
                },
                Cell::Rounded {
                    value: fit.fwhm_err(),
                    decimals: 4,
                },
                Cell::Rounded {
                    value: fit.a(),
                    decimals: 0,
                },
                Cell::Rounded {
                    value: fit.peak_area,
                    decimals: 0,
                },
                Cell::Rounded {
                    value: fit.peak_area_err,
                    decimals: 0,
                },
                Cell::Rounded {
                    value: fit.g,
                    decimals: 0,
                },
                Cell::Rounded {
                    value: fit.g_err,
                    decimals: 0,
                },
                Cell::Rounded {
                    value: fit.b,
                    decimals: 0,
                },
                Cell::Rounded {
                    value: fit.b_err,
                    decimals: 0,
                },
                Cell::Rounded {
                    value: fit.n,
                    decimals: 0,
                },
                Cell::Rounded {
                    value: fit.n_err,
                    decimals: 0,
                },
            ]);
        }
        None => {
            // Pad all 12 fit columns to keep trailing emission columns aligned with ROI_HEADERS.
            row.extend(std::iter::repeat_n(Cell::Empty, 12));
        }
    }

    match &roi.emission {
        Some(em) => {
            row.push(Cell::Text(emission_nuclide_name(em)));
            row.push(
                em.energy_kev
                    .as_ref()
                    .map(|q| Cell::Number(q.value.mean()))
                    .unwrap_or(Cell::Empty),
            );
            row.push(
                em.intensity_percent
                    .as_ref()
                    .map(|q| Cell::Number(q.value.mean()))
                    .unwrap_or(Cell::Empty),
            );
        }
        None => {
            row.extend(std::iter::repeat_n(Cell::Empty, 3));
        }
    }

    debug_assert_eq!(row.len(), ROI_COLS);
    row.try_into()
        .unwrap_or_else(|_| unreachable!("roi_row must produce exactly ROI_COLS cells"))
}

fn with_extension(path: impl AsRef<Path>, ext: &str) -> PathBuf {
    path.as_ref().with_extension(ext)
}

/// CSV writers for spectra and ROI tables.
pub mod csv_export {
    use super::*;

    /// Exports a spectrum's energy/channel axis, counts, and CPS to `<path>.csv`.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Io`] or [`CsvXlsxError::Csv`] if the output file
    /// cannot be created or written.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use luracs_domain::Spectrum;
    /// use luracs_io::csv_export;
    ///
    /// let spectrum = Spectrum::new(1024, "sample");
    /// csv_export::spectrum(&spectrum, "sample.csv")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn spectrum(spectrum: &Spectrum, path: impl AsRef<Path>) -> CsvXlsxResult<()> {
        let out_path = with_extension(path, "csv");
        let mut wtr = csv::Writer::from_path(&out_path)?;
        wtr.write_record(SPECTRUM_HEADERS)?;
        for row in spectrum_rows(spectrum) {
            wtr.write_record(row.iter().map(Cell::to_csv_field))?;
        }
        wtr.flush()?;
        tracing::info!(path = %out_path.display(), spectrum = %spectrum.name, "Exported spectrum to CSV");
        Ok(())
    }

    /// Exports a sequence of [`Roi`] entries to `<path>.csv`.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Io`] or [`CsvXlsxError::Csv`] if the output file
    /// cannot be created or written.
    pub fn rois<'a>(
        rois: impl IntoIterator<Item = &'a Roi>,
        path: impl AsRef<Path>,
    ) -> CsvXlsxResult<()> {
        let out_path = with_extension(path, "csv");
        let mut wtr = csv::Writer::from_path(&out_path)?;
        wtr.write_record(ROI_HEADERS)?;
        let mut count = 0usize;
        for roi in rois {
            wtr.write_record(roi_row(roi).iter().map(Cell::to_csv_field))?;
            count += 1;
        }
        wtr.flush()?;
        tracing::info!(path = %out_path.display(), count, "Exported ROIs to CSV");
        Ok(())
    }

    /// Exports ROIs from multiple spectra into `<path>.csv`, prefixing each row with a `Spectrum` column.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Io`] or [`CsvXlsxError::Csv`] if the output file
    /// cannot be created or written.
    pub fn rois_with_spectrum<'a, S: AsRef<str> + 'a>(
        rows: impl IntoIterator<Item = (S, &'a Roi)>,
        path: impl AsRef<Path>,
    ) -> CsvXlsxResult<()> {
        let out_path = with_extension(path, "csv");
        let mut wtr = csv::Writer::from_path(&out_path)?;
        wtr.write_record(std::iter::once("Spectrum").chain(ROI_HEADERS))?;
        let mut count = 0usize;
        for (spectrum, roi) in rows {
            wtr.write_record(
                std::iter::once(spectrum.as_ref().to_owned())
                    .chain(roi_row(roi).iter().map(Cell::to_csv_field)),
            )?;
            count += 1;
        }
        wtr.flush()?;
        tracing::info!(path = %out_path.display(), count, "Exported spectrum ROI table to CSV");
        Ok(())
    }
}

/// XLSX workbook writers for spectra and ROI tables.
pub mod xlsx_export {
    use super::*;

    /// Worksheet selection flags for [`spectrum_with`].
    ///
    /// `instrument` is reserved for future use and currently does not emit a
    /// worksheet.
    #[derive(Debug, Clone, Copy)]
    pub struct Options {
        /// Whether to include foreground (and, if present, background) spectrum sheets.
        pub spectra: bool,
        /// Whether to include an `ROIs` sheet when the spectrum has at least one ROI.
        pub rois: bool,
        /// Reserved flag for instrument sheet export (currently ignored).
        pub instrument: bool,
    }

    impl Default for Options {
        fn default() -> Self {
            Self {
                spectra: true,
                rois: true,
                instrument: false,
            }
        }
    }

    fn write_table<const N: usize>(
        ws: &mut Worksheet,
        headers: &[&str; N],
        rows: &[[Cell; N]],
    ) -> CsvXlsxResult<()> {
        for (col, h) in headers.iter().enumerate() {
            ws.write_string(0, col as u16, *h)?;
        }
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                write_cell(ws, (r + 1) as u32, c as u16, cell)?;
            }
        }
        Ok(())
    }

    fn write_roi_table(ws: &mut Worksheet, rows: &[[Cell; ROI_COLS]]) -> CsvXlsxResult<()> {
        for (col, h) in ROI_HEADERS.iter().enumerate() {
            ws.write_string(0, col as u16, *h)?;
        }
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                write_cell(ws, (r + 1) as u32, c as u16, cell)?;
            }
        }
        Ok(())
    }

    /// Exports `spectrum` to `<path>.xlsx` with default [`Options`] (spectra and ROIs).
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Xlsx`] if workbook creation or saving fails.
    pub fn spectrum(spectrum: &Spectrum, path: impl AsRef<Path>) -> CsvXlsxResult<()> {
        spectrum_with(spectrum, path, Options::default())
    }

    /// Exports `spectrum` to `<path>.xlsx` using the specified worksheet [`Options`].
    ///
    /// If all options produce no sheets, writes a single `"Empty"` worksheet so
    /// the resulting workbook remains valid.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Xlsx`] if workbook creation or saving fails.
    pub fn spectrum_with(
        spectrum: &Spectrum,
        path: impl AsRef<Path>,
        opts: Options,
    ) -> CsvXlsxResult<()> {
        let mut workbook = Workbook::new();
        let mut sheets_written = 0usize;

        macro_rules! next_sheet {
            ($name:expr) => {{
                let ws = workbook.add_worksheet();
                sheets_written += 1;
                ws.set_name($name)?;
                ws
            }};
        }

        if opts.spectra {
            let ws = next_sheet!("Spectrum Foreground");
            let rows = spectrum_rows(spectrum);
            write_table(ws, &SPECTRUM_HEADERS, &rows)?;
        }

        if opts.spectra
            && let Some(rows) = background_rows(spectrum)
        {
            let ws = next_sheet!("Spectrum Background");
            write_table(ws, &SPECTRUM_HEADERS, &rows)?;
        }

        if opts.rois && !spectrum.rois.is_empty() {
            let ws = next_sheet!("ROIs");
            let rows: Vec<[Cell; ROI_COLS]> = spectrum.rois.values().map(roi_row).collect();
            write_roi_table(ws, &rows)?;
        }

        // If nothing was written, keep the workbook valid by renaming the
        // default sheet instead of removing it.
        if sheets_written == 0 {
            let ws = workbook.add_worksheet();
            ws.set_name("Empty")?;
        }

        let out_path = with_extension(path, "xlsx");
        workbook.save(&out_path)?;
        tracing::info!(
            path = %out_path.display(),
            spectrum = %spectrum.name,
            sheets = sheets_written,
            "Exported spectrum to XLSX"
        );
        Ok(())
    }

    /// Exports a sequence of [`Roi`] entries to `<path>.xlsx` on a single `"ROIs"` sheet.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Xlsx`] if workbook creation or saving fails.
    pub fn rois<'a>(
        rois: impl IntoIterator<Item = &'a Roi>,
        path: impl AsRef<Path>,
    ) -> CsvXlsxResult<()> {
        let mut workbook = Workbook::new();
        let ws = workbook.add_worksheet();
        ws.set_name("ROIs")?;
        let rows: Vec<[Cell; ROI_COLS]> = rois.into_iter().map(roi_row).collect();
        write_roi_table(ws, &rows)?;
        let out_path = with_extension(path, "xlsx");
        workbook.save(&out_path)?;
        tracing::info!(
            path = %out_path.display(),
            count = rows.len(),
            "Exported ROIs to XLSX"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::SpectrumData;
    use luracs_numerics::{BkgType, Fit, FitType};

    #[test]
    fn test_csv_and_xlsx_export_spectrum_and_rois() {
        let dir = std::env::temp_dir().join("luracs_test_export");
        std::fs::create_dir_all(&dir).unwrap();

        let mut spec = Spectrum::new(3, "ExpSpec");
        let make_sd = |counts: Vec<f64>| SpectrumData {
            y_axis: Array1::from_vec(counts),
            channels: 3,
            total_counts: 6,
            live_time: 2.0,
            real_time: Some(2.0),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        spec.set_foreground(make_sd(vec![1.0, 2.0, 3.0]), None);
        spec.set_background(make_sd(vec![0.5, 1.0, 1.5]), None);

        let fit = Fit {
            region_lower: Some(0.0),
            region_upper: Some(3.0),
            lower: 0.5,
            upper: 2.5,
            peak: luracs_numerics::PeakShape::Gaussian {
                amplitude: 10.0,
                amplitude_err: 1.0,
                center: 1.5,
                center_err: 0.1,
                sigma: 1.0,
                sigma_err: 0.2,
            },
            continuum: luracs_numerics::ContinuumShape::None,
            quality: luracs_numerics::FitQuality::default(),
            bkg_est_channels: 1,
            g: 6.0,
            b: 1.0,
            n: 5.0,
            peak_area: 5.0,
            g_err: 2.4,
            b_err: 1.0,
            n_err: 2.6,
            peak_area_err: 2.6,
        };
        let roi = Roi {
            tag: "r1".to_string(),
            alias: "Peak1".to_string(),
            spectrum: "ExpSpec".to_string(),
            roi_bound: (0.5, 2.5),
            region_bound: (0.0, 3.0),
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 1,
            fit: Some(fit),
            roi_counts: 6.0,
            live_time: 2.0,
            emission: Some(Emission::annihilation()),
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_numerics::RoiWeighting::PoissonSigma,
            owner_spectrum: None,
        };
        spec.set_roi(roi);

        // CSV
        let csv_spec = dir.join("spec.csv");
        let csv_rois = dir.join("rois.csv");
        csv_export::spectrum(&spec, &csv_spec).unwrap();
        csv_export::rois(spec.rois.values(), &csv_rois).unwrap();
        assert!(csv_spec.exists());
        assert!(csv_rois.exists());

        // Multi-spectrum ROI table: leading `Spectrum` column + standard ROI columns.
        let csv_table = dir.join("roi_table.csv");
        csv_export::rois_with_spectrum(
            spec.rois.values().map(|r| (spec.name.as_str(), r)),
            &csv_table,
        )
        .unwrap();
        let text = std::fs::read_to_string(&csv_table).unwrap();
        let mut lines = text.lines();
        let header = lines.next().unwrap();
        assert!(header.starts_with("Spectrum,Alias,Lower Bound [keV]"));
        assert_eq!(header.split(',').count(), ROI_COLS + 1);
        let row = lines.next().unwrap();
        assert!(row.starts_with("ExpSpec,Peak1,"));
        assert_eq!(row.split(',').count(), ROI_COLS + 1);
        assert!(lines.next().is_none());

        // XLSX
        let xlsx_spec = dir.join("spec.xlsx");
        let xlsx_empty = dir.join("empty.xlsx");
        let xlsx_rois = dir.join("rois.xlsx");
        xlsx_export::spectrum(&spec, &xlsx_spec).unwrap();
        xlsx_export::spectrum_with(
            &spec,
            &xlsx_empty,
            xlsx_export::Options {
                spectra: false,
                rois: false,
                instrument: false,
            },
        )
        .unwrap();
        xlsx_export::rois(spec.rois.values(), &xlsx_rois).unwrap();
        assert!(xlsx_spec.exists());
        assert!(xlsx_empty.exists());
        assert!(xlsx_rois.exists());

        // Exercise Cell::Empty, non-finite round_to, and emission_nuclide_name variants.
        assert_eq!(Cell::Empty.to_csv_field(), "");
        assert!(round_to(f64::NAN, 2).is_nan());
        assert_eq!(round_to(f64::INFINITY, 2), f64::INFINITY);
        assert_eq!(emission_nuclide_name(&Emission::empty()), "");
        let cs_em = Emission {
            parent_nuclide: Some(iridium::NuclideId::from_name("Cs-137").unwrap()),
            energy_kev: None,
            intensity_percent: None,
            r#type: Some(iridium::EmissionKind::Gamma),
        };
        assert_eq!(emission_nuclide_name(&cs_em), "Cs-137");

        // Zero live-time spectrum triggers CPS fallback to zeros, and ROI without fit hits Cell::Empty.
        let mut zero_lt = Spectrum::new(2, "ZeroLt");
        zero_lt.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![5.0, 10.0]),
                channels: 2,
                total_counts: 15,
                live_time: 0.0,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        zero_lt.set_background(
            SpectrumData {
                y_axis: Array1::from_vec(vec![1.0, 2.0]),
                channels: 2,
                total_counts: 3,
                live_time: 0.0,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        let roi_no_fit = Roi {
            tag: "r_nofit".to_string(),
            alias: "Unfitted".to_string(),
            spectrum: "ZeroLt".to_string(),
            roi_bound: (0.0, 1.0),
            region_bound: (0.0, 1.0),
            fit_type: FitType::None,
            bkg_type: BkgType::None,
            bkg_est_channels: 1,
            fit: None,
            roi_counts: 15.0,
            live_time: 0.0,
            emission: Some(cs_em),
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_numerics::RoiWeighting::Unweighted,
            owner_spectrum: None,
        };
        zero_lt.set_roi(roi_no_fit);
        let xlsx_zero = dir.join("zero_lt.xlsx");
        xlsx_export::spectrum(&zero_lt, &xlsx_zero).unwrap();
        assert!(xlsx_zero.exists());
        let csv_zero = dir.join("zero_lt_rois.csv");
        csv_export::rois(zero_lt.rois.values(), &csv_zero).unwrap();
        assert!(csv_zero.exists());

        drop(std::fs::remove_dir_all(&dir));
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_round_to_stays_within_half_ulp_of_decimal_place(
                val in -1e6_f64..1e6_f64,
                decimals in 0_u32..=6_u32,
            ) {
                let r = round_to(val, decimals);
                prop_assert!(r.is_finite());
                let tol = 0.500_001 * 10.0_f64.powi(-(decimals as i32));
                prop_assert!((r - val).abs() <= tol, "val={val}, decimals={decimals}, r={r}");
            }
        }
    }
}
