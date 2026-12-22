//! CSV and XLSX exporters for spectra and regions of interest (ROIs).
//!
//! Both formats consume the same `Cell`-based row builders so column headers
//! and cell positions stay in lockstep across [`csv_export`] and [`xlsx_export`].

/// CSV export functions for spectra and ROIs backed by [`craft_csv`].
pub mod csv_export {
    use std::fs::File;
    use std::io::{BufWriter, Write};

    use super::{
        Cell, CsvXlsxResult, Path, ROI_HEADERS, Roi, SPECTRUM_HEADERS, Spectrum, roi_row,
        spectrum_rows, with_extension,
    };

    /// Exports an iterator of ROIs to a `.csv` file with the standard 20-column ROI header.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Io`](super::CsvXlsxError::Io) if the output file cannot be created,
    /// written, or flushed.
    pub fn rois<'roi, I, P>(rois: I, path: P) -> CsvXlsxResult<()>
    where
        I: IntoIterator<Item = &'roi Roi>,
        P: AsRef<Path>,
    {
        let out_path = with_extension(path, "csv");
        let mut wtr = BufWriter::new(File::create(&out_path)?);
        let mut line = String::new();
        write_record(&mut wtr, &mut line, ROI_HEADERS)?;
        let mut count = 0_usize;
        for roi in rois {
            write_record(
                &mut wtr,
                &mut line,
                roi_row(roi).iter().map(Cell::to_csv_field),
            )?;
            count = count.saturating_add(1);
        }
        wtr.flush()?;
        tracing::info!(path = %out_path.display(), count, "Exported ROIs to CSV");
        Ok(())
    }

    /// Exports ROIs from multiple spectra into one `.csv` table with a leading `Spectrum` column.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Io`](super::CsvXlsxError::Io) if the output file cannot be created,
    /// written, or flushed.
    pub fn rois_with_spectrum<'roi, I, P, S>(rows: I, path: P) -> CsvXlsxResult<()>
    where
        I: IntoIterator<Item = (S, &'roi Roi)>,
        P: AsRef<Path>,
        S: AsRef<str> + 'roi,
    {
        let out_path = with_extension(path, "csv");
        let mut wtr = BufWriter::new(File::create(&out_path)?);
        let mut line = String::new();
        write_record(
            &mut wtr,
            &mut line,
            std::iter::once("Spectrum").chain(ROI_HEADERS),
        )?;
        let mut count = 0_usize;
        for (spectrum, roi) in rows {
            write_record(
                &mut wtr,
                &mut line,
                std::iter::once(spectrum.as_ref().to_owned())
                    .chain(roi_row(roi).iter().map(Cell::to_csv_field)),
            )?;
            count = count.saturating_add(1);
        }
        wtr.flush()?;
        tracing::info!(path = %out_path.display(), count, "Exported spectrum ROI table to CSV");
        Ok(())
    }

    /// Exports a spectrum's foreground energy/channel axis, counts, and count rate (CPS) to `.csv`.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Io`](super::CsvXlsxError::Io) if the output file cannot be created,
    /// written, or flushed.
    pub fn spectrum<P: AsRef<Path>>(spectrum: &Spectrum, path: P) -> CsvXlsxResult<()> {
        let out_path = with_extension(path, "csv");
        let mut wtr = BufWriter::new(File::create(&out_path)?);
        let mut line = String::new();
        write_record(&mut wtr, &mut line, SPECTRUM_HEADERS)?;
        for row in spectrum_rows(spectrum) {
            write_record(&mut wtr, &mut line, row.iter().map(Cell::to_csv_field))?;
        }
        wtr.flush()?;
        tracing::info!(path = %out_path.display(), spectrum = %spectrum.name, "Exported spectrum to CSV");
        Ok(())
    }

    fn write_record<W: Write, I, S>(
        wtr: &mut W,
        line: &mut String,
        fields: I,
    ) -> std::io::Result<()>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        line.clear();
        for (idx, field) in fields.into_iter().enumerate() {
            if idx > 0 {
                line.push(',');
            }
            craft_csv::push_field(line, field.as_ref(), ',');
        }
        line.push('\n');
        wtr.write_all(line.as_bytes())
    }
}

/// Excel (`.xlsx`) export functions for spectra and ROIs.
pub mod xlsx_export {
    use super::{
        Cell, CsvXlsxResult, Path, ROI_COLS, ROI_HEADERS, Roi, SPECTRUM_HEADERS, Spectrum,
        Workbook, Worksheet, background_rows, roi_row, spectrum_rows, with_extension, write_cell,
    };

    /// Worksheet selection flags for [`spectrum_with`].
    ///
    /// `instrument` is retained for API compatibility and currently has no effect.
    #[derive(Debug, Clone, Copy)]
    pub struct Options {
        /// Reserved flag for instrument metadata export (currently unused).
        pub instrument: bool,
        /// Include the `ROIs` sheet when the spectrum has at least one ROI.
        pub rois: bool,
        /// Include foreground and (when present) background spectrum sheets.
        pub spectra: bool,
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

    /// Exports an iterator of ROIs to a single-sheet (`ROIs`) `.xlsx` workbook.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Xlsx`](super::CsvXlsxError::Xlsx) if worksheet serialization or saving fails.
    pub fn rois<'roi, I, P>(rois: I, path: P) -> CsvXlsxResult<()>
    where
        I: IntoIterator<Item = &'roi Roi>,
        P: AsRef<Path>,
    {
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

    /// Exports a spectrum to `.xlsx` using [`Options::default`] (foreground, background, and ROIs).
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Xlsx`](super::CsvXlsxError::Xlsx) if worksheet serialization or saving fails.
    pub fn spectrum<P: AsRef<Path>>(spectrum: &Spectrum, path: P) -> CsvXlsxResult<()> {
        spectrum_with(spectrum, path, Options::default())
    }

    /// Exports a spectrum to `.xlsx` with explicit worksheet selection `opts`.
    ///
    /// # Errors
    ///
    /// Returns [`CsvXlsxError::Xlsx`](super::CsvXlsxError::Xlsx) if worksheet serialization or saving fails.
    pub fn spectrum_with<P: AsRef<Path>>(
        spectrum: &Spectrum,
        path: P,
        opts: Options,
    ) -> CsvXlsxResult<()> {
        let mut workbook = Workbook::new();
        let mut sheets_written = 0_usize;

        macro_rules! next_sheet {
            ($name:expr) => {{
                let ws = workbook.add_worksheet();
                sheets_written = sheets_written.saturating_add(1);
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

        // INVARIANT: XLSX workbooks require at least one worksheet to be valid.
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

    fn write_roi_table(ws: &mut Worksheet, rows: &[[Cell; ROI_COLS]]) -> CsvXlsxResult<()> {
        for (col_idx, header) in ROI_HEADERS.iter().enumerate() {
            let col_u16 = u16::try_from(col_idx).unwrap_or(u16::MAX);
            ws.write_string(0, col_u16, *header)?;
        }
        for (row_idx, row) in rows.iter().enumerate() {
            let row_u32 = u32::try_from(row_idx.saturating_add(1)).unwrap_or(u32::MAX);
            for (col_idx, cell) in row.iter().enumerate() {
                let col_u16 = u16::try_from(col_idx).unwrap_or(u16::MAX);
                write_cell(ws, row_u32, col_u16, cell)?;
            }
        }
        Ok(())
    }

    fn write_table<const N: usize>(
        ws: &mut Worksheet,
        headers: &[&str; N],
        rows: &[[Cell; N]],
    ) -> CsvXlsxResult<()> {
        for (col_idx, header) in headers.iter().enumerate() {
            let col_u16 = u16::try_from(col_idx).unwrap_or(u16::MAX);
            ws.write_string(0, col_u16, *header)?;
        }
        for (row_idx, row) in rows.iter().enumerate() {
            let row_u32 = u32::try_from(row_idx.saturating_add(1)).unwrap_or(u32::MAX);
            for (col_idx, cell) in row.iter().enumerate() {
                let col_u16 = u16::try_from(col_idx).unwrap_or(u16::MAX);
                write_cell(ws, row_u32, col_u16, cell)?;
            }
        }
        Ok(())
    }
}

use ndarray::Array1;
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError};
use std::path::{Path, PathBuf};

use luracs_domain::{Emission, Roi, Spectrum};
use thiserror::Error;

const ROI_COLS: usize = ROI_HEADERS.len();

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

const SPECTRUM_HEADERS: [&str; 3] = ["Energy/Channel [keV]", "Counts", "CPS"];

#[derive(Debug, Clone)]
enum Cell {
    Empty,
    Number(f64),
    // NOTE: Rounded via `format!("{:.*}")` (round-half-to-even).
    Rounded { decimals: u32, value: f64 },
    Text(String),
}

impl Cell {
    fn to_csv_field(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Number(val) => val.to_string(),
            Self::Rounded { value, decimals } => {
                let precision = usize::try_from(*decimals).unwrap_or(usize::MAX);
                format!("{value:.precision$}")
            }
            Self::Empty => String::new(),
        }
    }
}

/// Errors returned while exporting spectra or ROIs to CSV or XLSX.
#[derive(Debug, Error)]
pub enum CsvXlsxError {
    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Excel workbook serialization error.
    #[error("XLSX error: {0}")]
    Xlsx(#[from] XlsxError),
}

/// Convenience result alias for CSV and XLSX export operations.
pub type CsvXlsxResult<T> = Result<T, CsvXlsxError>;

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
            .map(|((&energy, &counts), &rate)| {
                [
                    Cell::Number(energy),
                    Cell::Number(counts),
                    Cell::Number(rate),
                ]
            })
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

fn roi_fit_cells(fit: Option<&luracs_numerics::Fit>) -> [Cell; 12] {
    match fit {
        Some(fit_res) => [
            Cell::Rounded {
                value: fit_res.mu(),
                decimals: 4,
            },
            Cell::Rounded {
                value: fit_res.fwhm(),
                decimals: 4,
            },
            Cell::Rounded {
                value: fit_res.fwhm_err(),
                decimals: 4,
            },
            Cell::Rounded {
                value: fit_res.amplitude(),
                decimals: 0,
            },
            Cell::Rounded {
                value: fit_res.peak_area,
                decimals: 0,
            },
            Cell::Rounded {
                value: fit_res.peak_area_err,
                decimals: 0,
            },
            Cell::Rounded {
                value: fit_res.gross_counts,
                decimals: 0,
            },
            Cell::Rounded {
                value: fit_res.g_err,
                decimals: 0,
            },
            Cell::Rounded {
                value: fit_res.bkg_counts,
                decimals: 0,
            },
            Cell::Rounded {
                value: fit_res.b_err,
                decimals: 0,
            },
            Cell::Rounded {
                value: fit_res.n,
                decimals: 0,
            },
            Cell::Rounded {
                value: fit_res.n_err,
                decimals: 0,
            },
        ],
        None => [
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
        ],
    }
}

fn roi_row(roi: &Roi) -> [Cell; ROI_COLS] {
    let [
        mu,
        fwhm,
        fwhm_err,
        amp,
        peak_area,
        peak_area_err,
        g_val,
        g_err,
        b_val,
        b_err,
        n_val,
        n_err,
    ] = roi_fit_cells(roi.fit.as_ref());

    let (nuclide_cell, energy_cell, intensity_cell) = match &roi.emission {
        Some(em) => (
            Cell::Text(emission_nuclide_name(em)),
            em.energy_kev
                .as_ref()
                .map_or(Cell::Empty, |qty| Cell::Number(qty.value.mean())),
            em.intensity_percent
                .as_ref()
                .map_or(Cell::Empty, |qty| Cell::Number(qty.value.mean())),
        ),
        None => (Cell::Empty, Cell::Empty, Cell::Empty),
    };

    [
        Cell::Text(roi.alias.clone()),
        Cell::Rounded {
            value: roi.roi_bound.0,
            decimals: 0,
        },
        Cell::Rounded {
            value: roi.roi_bound.1,
            decimals: 0,
        },
        Cell::Number(roi.roi_counts),
        Cell::Number(roi.live_time),
        mu,
        fwhm,
        fwhm_err,
        amp,
        peak_area,
        peak_area_err,
        g_val,
        g_err,
        b_val,
        b_err,
        n_val,
        n_err,
        nuclide_cell,
        energy_cell,
        intensity_cell,
    ]
}

// NOTE: `format!("{:.*}")` performs round-half-to-even for decimal places.
fn round_to(value: f64, decimals: u32) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let precision = usize::try_from(decimals).unwrap_or(usize::MAX);
    format!("{value:.precision$}").parse().unwrap_or(value)
}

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
        .map(|((&energy, &counts), &rate)| {
            [
                Cell::Number(energy),
                Cell::Number(counts),
                Cell::Number(rate),
            ]
        })
        .collect()
}

fn with_extension(path: impl AsRef<Path>, ext: &str) -> PathBuf {
    path.as_ref().with_extension(ext)
}

fn write_cell(ws: &mut Worksheet, row: u32, col: u16, cell: &Cell) -> Result<(), XlsxError> {
    match cell {
        Cell::Text(text) => {
            ws.write_string(row, col, text)?;
        }
        Cell::Number(val) => {
            ws.write_number(row, col, *val)?;
        }
        Cell::Rounded { value, decimals } => {
            let rounded = round_to(*value, *decimals);
            if *decimals == 0 {
                // Excel writes integer-looking values without a decimal
                // point when the number is whole.
                ws.write_number(row, col, rounded.round())?;
            } else {
                let zeros = "0".repeat(usize::try_from(*decimals).unwrap_or(0));
                let fmt = Format::new().set_num_format(format!("0.{zeros}"));
                ws.write_number_with_format(row, col, rounded, &fmt)?;
            }
        }
        Cell::Empty => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    mod prop_tests {
        use super::super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_round_to_stays_within_half_ulp_of_decimal_place(
                val in -1.0e6_f64..1.0e6_f64,
                decimals in 0_u32..=6_u32,
            ) {
                let rounded = round_to(val, decimals);
                prop_assert!(rounded.is_finite());
                let neg_exp = 0_i32.saturating_sub(i32::try_from(decimals).unwrap_or(0_i32));
                let tol = 0.500_001_f64 * 10.0_f64.powi(neg_exp);
                prop_assert!((rounded - val).abs() <= tol, "val={val}, decimals={decimals}, r={rounded}");
            }
        }
    }

    use super::*;
    use luracs_domain::SpectrumData;
    use luracs_numerics::{BkgType, Fit, FitType};

    #[test]
    fn csv_and_xlsx_export_fitted_spectrum_and_rois() {
        let dir = std::env::temp_dir().join("luracs_test_export_fitted");
        std::fs::create_dir_all(&dir).unwrap();

        let mut spec = Spectrum::new(3, "ExpSpec");
        spec.set_foreground(make_sd(vec![1.0_f64, 2.0_f64, 3.0_f64], 6, 2.0_f64), None);
        spec.set_background(make_sd(vec![0.5_f64, 1.0_f64, 1.5_f64], 6, 2.0_f64), None);

        let fit = Fit {
            region_lower: Some(0.0_f64),
            region_upper: Some(3.0_f64),
            lower: 0.5_f64,
            upper: 2.5_f64,
            peak: luracs_numerics::PeakShape::Gaussian {
                amplitude: 10.0_f64,
                amplitude_err: 1.0_f64,
                center: 1.5_f64,
                center_err: 0.1_f64,
                sigma: 1.0_f64,
                sigma_err: 0.2_f64,
            },
            continuum: luracs_numerics::ContinuumShape::None,
            quality: luracs_numerics::FitQuality::default(),
            bkg_est_channels: 1,
            gross_counts: 6.0_f64,
            bkg_counts: 1.0_f64,
            n: 5.0_f64,
            peak_area: 5.0_f64,
            g_err: 2.4_f64,
            b_err: 1.0_f64,
            n_err: 2.6_f64,
            peak_area_err: 2.6_f64,
        };
        let roi = Roi {
            tag: "r1".to_owned(),
            alias: "Peak1".to_owned(),
            spectrum: "ExpSpec".to_owned(),
            roi_bound: (0.5_f64, 2.5_f64),
            region_bound: (0.0_f64, 3.0_f64),
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 1,
            fit: Some(fit),
            roi_counts: 6.0_f64,
            live_time: 2.0_f64,
            emission: Some(Emission::annihilation()),
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_numerics::RoiWeighting::PoissonSigma,
            owner_spectrum: None,
        };
        spec.set_roi(roi);

        let csv_spec = dir.join("spec.csv");
        let csv_rois = dir.join("rois.csv");
        csv_export::spectrum(&spec, &csv_spec).unwrap();
        csv_export::rois(spec.rois.values(), &csv_rois).unwrap();
        assert!(csv_spec.exists());
        assert!(csv_rois.exists());

        let csv_table = dir.join("roi_table.csv");
        csv_export::rois_with_spectrum(
            spec.rois
                .values()
                .map(|roi_item| (spec.name.as_str(), roi_item)),
            &csv_table,
        )
        .unwrap();
        let text = std::fs::read_to_string(&csv_table).unwrap();
        let mut lines = text.lines();
        let header = lines.next().unwrap();
        assert!(header.starts_with("Spectrum,Alias,Lower Bound [keV]"));
        assert_eq!(header.split(',').count(), ROI_COLS.saturating_add(1));
        let row = lines.next().unwrap();
        assert!(row.starts_with("ExpSpec,Peak1,"));
        assert_eq!(row.split(',').count(), ROI_COLS.saturating_add(1));
        assert!(lines.next().is_none());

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

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn csv_and_xlsx_export_unfitted_and_edge_cases() {
        let dir = std::env::temp_dir().join("luracs_test_export_edge");
        std::fs::create_dir_all(&dir).unwrap();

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
        zero_lt.set_foreground(make_sd(vec![5.0_f64, 10.0_f64], 15, 0.0_f64), None);
        zero_lt.set_background(make_sd(vec![1.0_f64, 2.0_f64], 3, 0.0_f64), None);
        let roi_no_fit = Roi {
            tag: "r_nofit".to_owned(),
            alias: "Unfitted".to_owned(),
            spectrum: "ZeroLt".to_owned(),
            roi_bound: (0.0_f64, 1.0_f64),
            region_bound: (0.0_f64, 1.0_f64),
            fit_type: FitType::None,
            bkg_type: BkgType::None,
            bkg_est_channels: 1,
            fit: None,
            roi_counts: 15.0_f64,
            live_time: 0.0_f64,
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

    fn make_sd(counts: Vec<f64>, total_counts: u64, live_time: f64) -> SpectrumData {
        let channels = counts.len();
        SpectrumData {
            y_axis: Array1::from_vec(counts),
            channels,
            total_counts,
            live_time,
            real_time: (live_time > 0.0_f64).then_some(live_time),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        }
    }
}
