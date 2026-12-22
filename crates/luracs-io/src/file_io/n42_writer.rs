//! ANSI N42.42 XML writer for spectra, `LuRaCs` ROI extensions, and instruments.
//!
//! Backed by [`craft_xml`]. Emits standard N42.42 elements under the default
//! namespace (`http://physics.nist.gov/N42/2011/N42`) and `LuRaCs` extensions
//! under the `LRC` namespace prefix (`<LRC:LuRaCs>`).

use std::path::{Path, PathBuf};

use craft_xml::{DECL, El, Writer};
use luracs_domain::datetime;
use ndarray::Array2;
use thiserror::Error;
use uuid::Uuid;

use luracs_domain::{GenericInstrument, Roi, Spectrum, SpectrumData, UniqueInstrument};
use luracs_numerics::{BkgType, FitType, compress_spectrum, encode_base64};

const MY: &str = "https://example.com/n42/extensions";
const NS: &str = "http://physics.nist.gov/N42/2011/N42";

/// Errors returned while building or serializing N42 XML files.
#[derive(Debug, Error)]
pub enum N42Error {
    /// Compression or Base64 encoding error (for example, response matrices).
    #[error("compression / base64 error: {0}")]
    Codec(String),
    /// Filesystem I/O error while writing the XML file.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// XML serialization error.
    #[error("XML write error: {0}")]
    Xml(String),
}

/// Configurable serializer that writes a [`Spectrum`] to ANSI N42.42 XML.
#[derive(Debug)]
pub struct N42Writer<'spec> {
    file_name: PathBuf,
    opts: WriteOptions,
    spectrum: &'spec Spectrum,
}

impl<'spec> N42Writer<'spec> {
    /// Builds the `<RadInstrumentData>` XML tree according to the configured [`WriteOptions`].
    ///
    /// # Errors
    ///
    /// Returns [`N42Error::Codec`] if compressing an attached instrument's
    /// response matrix fails.
    pub fn build_root(&self) -> N42Result<El> {
        let uuid = Uuid::new_v4().to_string();
        let now = datetime::to_rfc3339(&datetime::now());

        let mut root = El::new("RadInstrumentData")
            .with_attr("xmlns", NS)
            .with_attr("xmlns:LRC", MY)
            .with_attr("n42DocUUID", uuid)
            .with_attr("n42DocDateTime", now);

        append_text(
            &mut root,
            "RadInstrumentDataCreatorName",
            XmlValue::scalar("LuRaCs"),
        );

        let mut rad_info = El::new("RadInstrumentInformation");
        append_text(
            &mut rad_info,
            "RadInstrumentIdentifier",
            XmlValue::scalar(
                self.spectrum
                    .instrument_id
                    .clone()
                    .unwrap_or_else(|| "Unknown".to_owned()),
            ),
        );
        append_text(
            &mut rad_info,
            "RadInstrumentModelName",
            XmlValue::scalar(
                self.spectrum
                    .instrument_model
                    .clone()
                    .unwrap_or_else(|| "Unknown".to_owned()),
            ),
        );
        root.push(rad_info);

        if self.opts.export_spectrum {
            self.write_spectrum_section(&mut root);
        }

        let mut extension: Option<El> = None;

        if self.opts.export_rois && !self.spectrum.rois.is_empty() {
            let ext =
                extension.get_or_insert_with(|| El::new("LRC:LuRaCs").with_attr("version", "1"));
            let mut peaks = El::new("Peaks");
            write_roi_data(&self.spectrum.rois, &mut peaks);
            ext.push(peaks);
        }

        if self.opts.export_instrument
            && let Some(inst) = &self.spectrum.instrument
        {
            let ext =
                extension.get_or_insert_with(|| El::new("LRC:LuRaCs").with_attr("version", "1"));
            write_instrument_data(inst, ext)?;
        }

        if let Some(ext) = extension {
            root.push(ext);
        }

        Ok(root)
    }

    /// Creates a new N42 writer targeting `file_name` (the `.xml` extension is appended on write).
    ///
    /// # Errors
    ///
    /// Currently infallible; returns `Result` for API consistency with fallible writers.
    pub fn new<P: Into<PathBuf>>(
        spectrum: &'spec Spectrum,
        file_name: P,
        opts: WriteOptions,
    ) -> N42Result<Self> {
        Ok(Self {
            file_name: file_name.into(),
            opts,
            spectrum,
        })
    }

    /// Builds the N42 XML tree and writes it to `<file_name>.xml`.
    ///
    /// # Errors
    ///
    /// Returns [`N42Error`] if tree construction, XML serialization, or writing
    /// to disk fails.
    pub fn write_out(&self) -> N42Result<()> {
        let root = self.build_root()?;
        self.write_root(&root)
    }

    /// Serializes an arbitrary [`craft_xml::El`] root (such as an extended N42 tree) to `<file_name>.xml`.
    ///
    /// # Errors
    ///
    /// Returns [`N42Error::Io`] on filesystem write failure.
    pub fn write_root(&self, root: &El) -> N42Result<()> {
        let path = self.file_name.with_extension("xml");
        let mut writer = Writer::pretty("  ");
        writer.raw(DECL);
        if let Some(comment) = &self.opts.comment {
            let sanitized = sanitize_xml_comment(comment);
            writer.raw("<!--");
            writer.raw(&sanitized);
            writer.raw("-->\n");
        }
        writer.tree(root);
        let xml = writer.finish();
        std::fs::write(&path, xml.as_bytes())?;
        tracing::debug!(path = %path.display(), bytes = xml.len(), "Wrote N42 XML file");
        Ok(())
    }

    fn write_spectrum_section(&self, root: &mut El) {
        let spec = self.spectrum;

        let fg_id = spec
            .foreground
            .as_ref()
            .and_then(|data| data.spectrum_name.clone())
            .unwrap_or_else(|| spec.name.clone());

        let bg_id = spec
            .background
            .as_ref()
            .and_then(|data| data.spectrum_name.clone())
            .unwrap_or_else(|| "BkgSample0".to_owned());

        if spec.calibrated
            && let Some(coeffs) = &spec.calibration_coefficients
        {
            let mut energy_cal = El::new("EnergyCalibration").with_attr("id", "EnergyCal0");
            // INVARIANT: `Spectrum` stores polynomial coefficients highest-degree-first
            // (`polyval` order); N42 `<CoefficientValues>` requires lowest-degree-first.
            let reversed: Vec<f64> = coeffs.iter().rev().copied().collect();
            append_text(
                &mut energy_cal,
                "CoefficientValues",
                XmlValue::floats(reversed),
            );
            root.push(energy_cal);
        }

        if !spec.remark.is_empty() {
            append_text(root, "Remark", XmlValue::scalar(spec.remark.clone()));
        }

        if let Some(fg) = &spec.foreground {
            write_spectrum_data(root, fg, "foreground", &fg_id);
        }
        if let Some(bg) = &spec.background {
            write_spectrum_data(root, bg, "background", &bg_id);
        }
    }
}

/// Section selection and header comment options for [`N42Writer`].
#[derive(Debug, Clone)]
pub struct WriteOptions {
    /// Optional XML comment emitted directly above `<RadInstrumentData>`.
    pub comment: Option<String>,
    /// Include `<LRC:LuRaCs><Instrument>` metadata when an instrument is attached.
    pub export_instrument: bool,
    /// Include `<LRC:LuRaCs><Peaks>` ROI metadata when ROIs are present.
    pub export_rois: bool,
    /// Include calibration, remark, foreground, and background `<RadMeasurement>` sections.
    pub export_spectrum: bool,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self {
            comment: None,
            export_instrument: true,
            export_rois: true,
            export_spectrum: true,
        }
    }
}

/// Text value encoded into a [`craft_xml::El`] element body.
#[derive(Debug, Clone)]
pub enum XmlValue {
    /// Space-delimited list of string tokens.
    List(Vec<String>),
    /// Single string value.
    Scalar(String),
}

impl XmlValue {
    /// Constructs a scalar [`XmlValue`] from a floating-point number.
    #[must_use]
    pub fn float(val: f64) -> Self {
        Self::Scalar(val.to_string())
    }

    fn floats<I: IntoIterator<Item = f64>>(vals: I) -> Self {
        Self::List(vals.into_iter().map(|val| val.to_string()).collect())
    }

    fn int(val: i64) -> Self {
        Self::Scalar(val.to_string())
    }

    fn into_text(self) -> String {
        match self {
            Self::List(vals) => vals.join(" "),
            Self::Scalar(text) => text,
        }
    }

    fn ints<I: IntoIterator<Item = i64>>(vals: I) -> Self {
        Self::List(vals.into_iter().map(|val| val.to_string()).collect())
    }

    /// Constructs a scalar [`XmlValue`] from a string.
    #[must_use]
    pub fn scalar<S: Into<String>>(val: S) -> Self {
        Self::Scalar(val.into())
    }

    /// Constructs a space-separated list [`XmlValue`] from an iterator of strings.
    #[must_use]
    pub fn strings<I, S>(vals: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::List(vals.into_iter().map(Into::into).collect())
    }
}

/// Convenience result alias for N42 XML write operations.
pub type N42Result<T> = Result<T, N42Error>;

/// Appends a child text element `<name>value</name>` to `parent`.
pub fn append_text(parent: &mut El, name: &str, value: XmlValue) {
    parent.push(text_node(name, value, &[]));
}

/// Appends a child text element with attributes to `parent`.
pub fn append_text_attrs(parent: &mut El, name: &str, value: XmlValue, attrs: &[(&str, &str)]) {
    parent.push(text_node(name, value, attrs));
}

fn bkg_type_str(bkg_type: BkgType) -> String {
    match bkg_type {
        BkgType::Linear => "Linear".to_owned(),
        BkgType::None => "None".to_owned(),
        BkgType::Quadratic => "Quadratic".to_owned(),
        BkgType::Stepped => "Stepped".to_owned(),
    }
}

// NOTE: Legacy XML attributes expect capitalized `"True"` / `"False"`.
const fn bool_py(flag: bool) -> &'static str {
    if flag { "True" } else { "False" }
}

fn encode_response_matrix(matrix: &Array2<f64>) -> N42Result<String> {
    let flat: Vec<u32> = matrix
        .iter()
        .map(|&val| super::f64_to_u32_saturating(val))
        .collect();
    let compressed = compress_spectrum(&flat).map_err(|err| N42Error::Codec(err.to_string()))?;
    Ok(encode_base64(&compressed))
}

fn fit_type_str(fit_type: FitType) -> String {
    match fit_type {
        FitType::CrystalBall => "CrystalBall".to_owned(),
        FitType::Gaussian => "Gaussian".to_owned(),
        FitType::Hypermet => "Hypermet".to_owned(),
        FitType::None => "None".to_owned(),
        FitType::SkewedGaussian => "SkewedGaussian".to_owned(),
        FitType::Voigt => "Voigt".to_owned(),
    }
}

fn meta_bool(meta: &serde_json::Map<String, serde_json::Value>, key: &str, default: bool) -> bool {
    meta.get(key)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(default)
}

fn sanitize_xml_comment(comment: &str) -> String {
    let mut sanitized = comment.replace("--", "- -");
    if sanitized.ends_with('-') {
        sanitized.push(' ');
    }
    sanitized
}

fn text_node(name: &str, value: XmlValue, attrs: &[(&str, &str)]) -> El {
    let mut elem = El::new(name).with_text(value.into_text());
    for &(key, val) in attrs {
        elem = elem.with_attr(key, val);
    }
    elem
}

fn write_coupled_points(
    parent: &mut El,
    point_name: &str,
    column_names: &[&str],
    columns: &[Vec<String>],
) {
    let count = columns.iter().map(Vec::len).min().unwrap_or(0);
    for row_idx in 0..count {
        let mut data_point = El::new(point_name);
        for (col_idx, col) in columns.iter().enumerate() {
            if let (Some(&col_name), Some(cell)) = (column_names.get(col_idx), col.get(row_idx)) {
                append_text(&mut data_point, col_name, XmlValue::scalar(cell.clone()));
            }
        }
        parent.push(data_point);
    }
}

fn write_generic_instrument_fields(
    instrument: &GenericInstrument,
    section: &mut El,
) -> N42Result<()> {
    append_text(section, "Model", XmlValue::scalar(instrument.model.clone()));
    append_text(
        section,
        "Manufacturer",
        XmlValue::scalar(instrument.manufacturer.clone()),
    );

    if let Some(material) = &instrument.detector_material {
        append_text(
            section,
            "DetectorMaterial",
            XmlValue::scalar(material.clone()),
        );
    }
    if let Some(shape) = &instrument.detector_shape {
        append_text(section, "DetectorShape", XmlValue::scalar(shape.clone()));
    }
    append_text(
        section,
        "DetectorType",
        XmlValue::scalar(instrument.detector_type.clone()),
    );

    if let Some(dims) = &instrument.detector_dimensions_cm {
        append_text_attrs(
            section,
            "DetectorDimensions",
            XmlValue::floats(dims.iter().map(|quant| quant.value.mean())),
            &[("unit", "cm")],
        );
        append_text_attrs(
            section,
            "DetectorDimensionsUncertainty",
            XmlValue::floats(dims.iter().map(|quant| quant.value.std_dev())),
            &[("unit", "cm")],
        );
    }

    write_instrument_resolution(instrument, section);
    write_instrument_efficiency(instrument, section);
    write_instrument_response_matrix(instrument, section)
}

/// Writes a standalone stub N42 XML file containing only a [`GenericInstrument`].
///
/// The `.xml` extension is appended to `file_name`.
///
/// # Errors
///
/// Returns [`N42Error`] if response-matrix compression, XML serialization, or
/// writing to disk fails.
pub fn write_generic_instrument_xml<P: Into<PathBuf>>(
    instrument: &GenericInstrument,
    file_name: P,
) -> N42Result<()> {
    let mut dummy = Spectrum::new(1, "Dummy");
    dummy.instrument_model = Some(instrument.model.clone());
    let writer = N42Writer::new(
        &dummy,
        file_name,
        WriteOptions {
            comment: None,
            export_instrument: false,
            export_rois: false,
            export_spectrum: false,
        },
    )?;
    let mut root = writer.build_root()?;
    let mut ext = El::new("LRC:LuRaCs").with_attr("version", "1");
    let mut section = El::new("Instrument").with_attr("generic_instrument", "true");
    write_generic_instrument_fields(instrument, &mut section)?;
    if !instrument.remark.is_empty() {
        append_text(
            &mut section,
            "Remark",
            XmlValue::scalar(instrument.remark.clone()),
        );
    }
    ext.push(section);
    root.push(ext);
    writer.write_root(&root)
}

fn write_instrument_data(instrument: &UniqueInstrument, root: &mut El) -> N42Result<()> {
    let mut section = El::new("Instrument").with_attr("generic_instrument", "false");

    append_text(
        &mut section,
        "Name",
        XmlValue::scalar(instrument.name.clone()),
    );
    write_generic_instrument_fields(instrument, &mut section)?;

    if let Some(coeffs) = &instrument.calibration_coefficients {
        let mut cal = El::new("Calibration");
        append_text(
            &mut cal,
            "PolynomialOrder",
            XmlValue::int(i64::from(instrument.calibration_poly_order.unwrap_or(0))),
        );
        append_text(
            &mut cal,
            "Coefficients",
            XmlValue::floats(coeffs.iter().copied()),
        );

        let mut points = El::new("CalibrationPoints").with_attr("energy_unit", "keV");
        if let (Some(e_pts), Some(c_pts)) = (
            &instrument.calibration_energy_points,
            &instrument.calibration_channel_points,
        ) {
            let cols = vec![
                e_pts.iter().map(ToString::to_string).collect(),
                c_pts.iter().map(ToString::to_string).collect(),
            ];
            write_coupled_points(&mut points, "DataPoint", &["Energy", "Channel"], &cols);
        }
        cal.push(points);

        if let Some(dt) = &instrument.calibration_date {
            append_text(
                &mut cal,
                "CreatedTS",
                XmlValue::scalar(datetime::to_rfc3339(dt)),
            );
        }
        section.push(cal);
    }

    if !instrument.remark.is_empty() {
        append_text(
            &mut section,
            "Remark",
            XmlValue::scalar(instrument.remark.clone()),
        );
    }

    root.push(section);
    Ok(())
}

fn write_instrument_efficiency(instrument: &GenericInstrument, section: &mut El) {
    let Some(fn_name) = &instrument.int_efficiency_fn else {
        return;
    };
    let mut eff = El::new("Efficiency").with_attr("type", "intrinsic");

    if let Some(dt) = &instrument.int_efficiency_created {
        append_text(
            &mut eff,
            "CreatedTS",
            XmlValue::scalar(datetime::to_rfc3339(dt)),
        );
    }
    append_text(
        &mut eff,
        "Function",
        XmlValue::scalar(format!("{fn_name:?}")),
    );

    if let Some(params) = &instrument.int_efficiency_params {
        append_text(
            &mut eff,
            "Parameters",
            XmlValue::floats(params.iter().map(|quant| quant.value.mean())),
        );
        append_text(
            &mut eff,
            "ParametersUncertainty",
            XmlValue::floats(params.iter().map(|quant| quant.value.std_dev())),
        );
    }

    let mut points = El::new("EfficiencyPoints")
        .with_attr("energy_unit", "keV")
        .with_attr("efficiency_unit", "unitless");
    if let (Some(eff_pts), Some(e_pts)) = (
        &instrument.int_efficiency_eff_points,
        &instrument.int_efficiency_e_points,
    ) {
        let cols = vec![
            eff_pts
                .iter()
                .map(|quant| quant.value.mean().to_string())
                .collect(),
            eff_pts
                .iter()
                .map(|quant| quant.value.std_dev().to_string())
                .collect(),
            e_pts.iter().map(ToString::to_string).collect(),
        ];
        write_coupled_points(
            &mut points,
            "DataPoint",
            &["Efficiency", "EfficiencyUncertainty", "Energy"],
            &cols,
        );
    }
    eff.push(points);

    if let Some(dt) = &instrument.int_efficiency_created {
        append_text(
            &mut eff,
            "Created",
            XmlValue::scalar(datetime::to_rfc3339(dt)),
        );
    }
    if let Some(desc) = &instrument.int_efficiency_description {
        append_text(&mut eff, "Description", XmlValue::scalar(desc.clone()));
    }
    section.push(eff);
}

fn write_instrument_resolution(instrument: &GenericInstrument, section: &mut El) {
    let Some(fn_name) = &instrument.resolution_fn else {
        return;
    };
    let mut res = El::new("Resolution").with_attr("type", "energy");

    if let Some(dt) = &instrument.resolution_created {
        append_text(
            &mut res,
            "CreatedTS",
            XmlValue::scalar(datetime::to_rfc3339(dt)),
        );
    }
    append_text(
        &mut res,
        "Function",
        XmlValue::scalar(format!("{fn_name:?}")),
    );
    if let Some(params) = &instrument.resolution_params {
        append_text(
            &mut res,
            "Parameters",
            XmlValue::floats(params.iter().copied()),
        );
    }

    let mut points = El::new("ResolutionPoints")
        .with_attr("energy_unit", "keV")
        .with_attr("FWHM_unit", "keV");
    if let (Some(fwhm), Some(e_pts)) = (
        &instrument.resolution_fwhm_points,
        &instrument.resolution_e_points,
    ) {
        let cols = vec![
            fwhm.iter()
                .map(|quant| quant.value.mean().to_string())
                .collect(),
            fwhm.iter()
                .map(|quant| quant.value.std_dev().to_string())
                .collect(),
            e_pts.iter().map(ToString::to_string).collect(),
        ];
        write_coupled_points(
            &mut points,
            "DataPoint",
            &["FWHM", "FWHMUncertainty", "Energy"],
            &cols,
        );
    }
    res.push(points);
    section.push(res);
}

fn write_instrument_response_matrix(
    instrument: &GenericInstrument,
    section: &mut El,
) -> N42Result<()> {
    let Some(matrix) = &instrument.response_matrix else {
        return Ok(());
    };
    let encoded = encode_response_matrix(matrix)?;
    let shape = instrument.response_matrix_shape.as_ref().map_or_else(
        || format!("{} {}", matrix.nrows(), matrix.ncols()),
        |dims| format!("{} {}", dims[0], dims[1]),
    );
    append_text_attrs(
        section,
        "ResponseMatrix",
        XmlValue::scalar(encoded),
        &[
            ("matrix_shape", shape.as_str()),
            ("compression", "Base64-zLib"),
        ],
    );
    Ok(())
}

/// Writes `spectrum` to an N42 XML file at `path` (with `.xml` extension) using [`WriteOptions::default`].
///
/// # Examples
///
/// ```no_run
/// use luracs_domain::Spectrum;
/// use luracs_io::write_n42_file;
///
/// let spectrum = Spectrum::new(1024, "Sample");
/// write_n42_file(&spectrum, "sample")?;
/// # Ok::<(), luracs_io::N42Error>(())
/// ```
///
/// # Errors
///
/// Returns [`N42Error`] if XML construction, response-matrix encoding, or
/// filesystem writing fails.
pub fn write_n42_file<P: AsRef<Path>>(spectrum: &Spectrum, path: P) -> N42Result<()> {
    N42Writer::new(
        spectrum,
        path.as_ref().to_path_buf(),
        WriteOptions::default(),
    )?
    .write_out()
}

fn write_roi_fit_section(peak: &mut El, roi: &Roi) {
    let Some(fit) = &roi.fit else {
        return;
    };
    let mut fit_el = El::new("Peak");

    if let Some(bkg_params) = fit.continuum.to_raw_params() {
        append_text(
            &mut fit_el,
            "BackgroundParameters",
            XmlValue::floats(bkg_params),
        );
    }

    let (raw_params, raw_errs) = fit.peak.to_raw_params();
    append_text(&mut fit_el, "FitParameters", XmlValue::floats(raw_params));
    append_text(&mut fit_el, "FitParametersErr", XmlValue::floats(raw_errs));

    append_text(
        &mut fit_el,
        "Centroid",
        XmlValue::floats([fit.mu(), fit.mu_err()]),
    );
    append_text(
        &mut fit_el,
        "StandardDeviation",
        XmlValue::floats([fit.sigma(), fit.sigma_err()]),
    );
    append_text(
        &mut fit_el,
        "Amplitude",
        XmlValue::floats([fit.amplitude(), fit.a_err()]),
    );
    append_text(
        &mut fit_el,
        "PeakArea",
        XmlValue::floats([fit.peak_area, fit.peak_area_err]),
    );
    append_text(
        &mut fit_el,
        "NetCounts",
        XmlValue::floats([fit.n, fit.n_err]),
    );
    append_text(
        &mut fit_el,
        "BkgCounts",
        XmlValue::floats([fit.bkg_counts, fit.b_err]),
    );
    // NOTE: Preserves legacy LuRaCs schema quirk where `GrossCounts`
    // records `b_err` instead of `g_err`.
    append_text(
        &mut fit_el,
        "GrossCounts",
        XmlValue::floats([fit.gross_counts, fit.b_err]),
    );

    peak.push(fit_el);
}

fn write_roi_nuclide_section(peak: &mut El, roi: &Roi) {
    let Some(emission) = &roi.emission else {
        return;
    };
    let Some(nuclide_id) = &emission.parent_nuclide else {
        return;
    };
    let mut nuclide = El::new("Nuclide");
    append_text(&mut nuclide, "Name", XmlValue::scalar(nuclide_id.to_name()));

    if let Some(quant) = &emission.energy_kev {
        append_text_attrs(
            &mut nuclide,
            "Energy",
            XmlValue::floats([quant.value.mean(), quant.value.std_dev()]),
            &[("unit", "keV")],
        );
    }
    if let Some(quant) = &emission.intensity_percent {
        append_text_attrs(
            &mut nuclide,
            "Intensity",
            XmlValue::floats([quant.value.mean(), quant.value.std_dev()]),
            &[("unit", "%")],
        );
    }
    if let Some(kind) = emission.r#type {
        append_text(&mut nuclide, "Type", XmlValue::scalar(kind.as_str()));
        let origin_str = if emission.is_annihilation() {
            "annih."
        } else {
            "decay"
        };
        append_text(&mut nuclide, "EmissionOrigin", XmlValue::scalar(origin_str));
    }
    peak.push(nuclide);
}

fn write_one_roi(parent: &mut El, tag: &str, roi: &Roi) {
    let mut peak = El::new("Roi")
        .with_attr("id", tag)
        .with_attr("alias", &roi.alias)
        .with_attr("spectrum_ref", &roi.spectrum)
        .with_attr("version", "1");

    // --- Continuum ---
    let mut continuum = El::new("PeakContinuum")
        .with_attr("merge", bool_py(meta_bool(&roi.meta, "merge", true)))
        .with_attr("movable", bool_py(meta_bool(&roi.meta, "movable", true)))
        .with_attr(
            "background_subtracted",
            bool_py(meta_bool(&roi.meta, "background_subtracted", false)),
        );

    append_text(
        &mut continuum,
        "RegionCounts",
        XmlValue::float(roi.roi_counts),
    );
    append_text(&mut continuum, "LiveTime", XmlValue::float(roi.live_time));
    append_text(
        &mut continuum,
        "LowerEnergy",
        XmlValue::float(roi.roi_bound.0),
    );
    append_text(
        &mut continuum,
        "UpperEnergy",
        XmlValue::float(roi.roi_bound.1),
    );
    peak.push(continuum);

    // --- Fit type / background type ---
    append_text_attrs(
        &mut peak,
        "Fit",
        XmlValue::scalar(fit_type_str(roi.fit_type)),
        &[
            (
                "chi2_weighted_err",
                bool_py(meta_bool(&roi.meta, "chi2_weighted_err", true)),
            ),
            ("weighting", roi.weighting.as_str()),
        ],
    );
    append_text(
        &mut peak,
        "BackgroundType",
        XmlValue::scalar(bkg_type_str(roi.bkg_type)),
    );

    write_roi_fit_section(&mut peak, roi);
    write_roi_nuclide_section(&mut peak, roi);

    parent.push(peak);
}

fn write_roi_data(rois: &std::collections::HashMap<String, Roi>, peaks_section: &mut El) {
    let roi_count = i64::try_from(rois.len()).unwrap_or(i64::MAX);
    append_text(peaks_section, "NumberOfPeaks", XmlValue::int(roi_count));

    let mut sorted_rois: Vec<(&String, &Roi)> = rois.iter().collect();
    sorted_rois.sort_by(|lhs, rhs| lhs.0.cmp(rhs.0));
    for (tag, roi) in sorted_rois {
        write_one_roi(peaks_section, tag, roi);
    }
}

fn write_spectrum_data(root: &mut El, data: &SpectrumData, kind: &str, spec_id: &str) {
    let mut rad = El::new("RadMeasurement").with_attr("id", spec_id);

    append_text(&mut rad, "MeasurementClassCode", XmlValue::scalar(kind));

    // NOTE: `<StartDateTime>` is always emitted (empty text when unknown).
    let start_text = data
        .start_date
        .as_ref()
        .map_or_else(String::new, datetime::to_rfc3339);
    append_text(&mut rad, "StartDateTime", XmlValue::scalar(start_text));

    // NOTE: Omit `<RealTimeDuration>` when zero to match legacy N42 consumers.
    if let Some(real_time) = data.real_time
        && real_time != 0.0_f64
    {
        append_text(
            &mut rad,
            "RealTimeDuration",
            XmlValue::scalar(format!("PT{real_time:.2}S")),
        );
    }

    let id = data.spectrum_name.clone().unwrap_or_else(|| match kind {
        "foreground" => "Sample0Spectrum".to_owned(),
        _ => "Sample1Spectrum".to_owned(),
    });

    let mut spectrum = El::new("Spectrum")
        .with_attr("energyCalibrationReference", "EnergyCal0")
        .with_attr("id", id);

    append_text(
        &mut spectrum,
        "LiveTimeDuration",
        XmlValue::scalar(format!("PT{:.2}S", data.live_time)),
    );

    let rounded: Vec<i64> = data
        .y_axis
        .iter()
        .map(|val| super::f64_to_i64_saturating(val.round()))
        .collect();
    append_text_attrs(
        &mut spectrum,
        "ChannelData",
        XmlValue::ints(rounded),
        &[("compressionCode", "None")],
    );

    rad.push(spectrum);
    root.push(rad);
}

#[cfg(test)]
mod tests {
    mod prop_tests {
        use super::super::*;
        use crate::file_io::XmlParser;
        use ndarray::Array1;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(24))]
            #[test]
            fn prop_n42_write_and_parse_round_trip(
                counts in prop::collection::vec(0_u32..50_000_u32, 2..32),
                live_s in 1_u32..10_000_u32,
            ) {
                let dir = std::env::temp_dir().join(format!(
                    "luracs_n42_prop_{}_{}",
                    std::process::id(),
                    counts.len()
                ));
                std::fs::create_dir_all(&dir).unwrap();
                let mut spec = Spectrum::new(counts.len(), "PropN42");
                let total: u64 = counts.iter().map(|&cnt| u64::from(cnt)).sum();
                spec.set_foreground(
                    SpectrumData {
                        avg_cps: None,
                        avg_dose_rate: None,
                        channels: counts.len(),
                        end_date: None,
                        instrument: None,
                        live_time: f64::from(live_s),
                        real_time: Some(f64::from(live_s)),
                        spectrum_name: None,
                        start_date: None,
                        total_counts: total,
                        y_axis: Array1::from_iter(counts.iter().map(|&cnt| f64::from(cnt))),
                    },
                    None,
                );
                let stem = dir.join("prop");
                write_n42_file(&spec, &stem).unwrap();
                let parsed = XmlParser::open(stem.with_extension("xml"), false).unwrap();
                let decoded = parsed.get_spectrum().unwrap();
                let fg = decoded.foreground.unwrap();
                prop_assert_eq!(decoded.channels, counts.len());
                prop_assert!((fg.live_time - f64::from(live_s)).abs() < 1e-6_f64);
                for (idx, &cnt) in counts.iter().enumerate() {
                    let val = fg.y_axis.get(idx).copied().unwrap();
                    prop_assert!((val - f64::from(cnt)).abs() < 1e-6_f64);
                }
                drop(std::fs::remove_dir_all(&dir));
            }
        }
    }

    use super::*;

    #[test]
    fn n42_writer_enum_helpers() {
        assert_eq!(fit_type_str(FitType::Gaussian), "Gaussian");
        assert_eq!(fit_type_str(FitType::SkewedGaussian), "SkewedGaussian");
        assert_eq!(fit_type_str(FitType::Voigt), "Voigt");
        assert_eq!(fit_type_str(FitType::CrystalBall), "CrystalBall");
        assert_eq!(fit_type_str(FitType::Hypermet), "Hypermet");
        assert_eq!(fit_type_str(FitType::None), "None");
        assert_eq!(bkg_type_str(BkgType::None), "None");
        assert_eq!(bkg_type_str(BkgType::Linear), "Linear");
        assert_eq!(bkg_type_str(BkgType::Quadratic), "Quadratic");
        assert_eq!(bkg_type_str(BkgType::Stepped), "Stepped");
        assert_eq!(bool_py(true), "True");
        assert_eq!(bool_py(false), "False");
    }

    #[test]
    fn write_n42_file_with_nuclide_roi_and_generic_remark() {
        use crate::file_io::XmlParser;
        use luracs_domain::Emission;
        use luracs_numerics::Quantity;
        use ndarray::Array1;

        let dir =
            std::env::temp_dir().join(format!("luracs_n42_writer_test_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut spec = Spectrum::new(4, "WriterTest");
        spec.set_foreground(
            SpectrumData {
                avg_cps: Some(8.5_f64),
                avg_dose_rate: Some(0.15_f64),
                channels: 4,
                end_date: None,
                instrument: None,
                live_time: 10.0_f64,
                real_time: Some(11.0_f64),
                spectrum_name: Some("fg".to_owned()),
                start_date: None,
                total_counts: 85,
                y_axis: Array1::from_vec(vec![10.0_f64, 50.0_f64, 20.0_f64, 5.0_f64]),
            },
            None,
        );
        spec.apply_calibration(vec![2.0_f64, 1.0_f64]);
        let emission = Emission {
            energy_kev: Some(Quantity::new(661.657_f64, 0.003_f64, luracs_domain::kev())),
            intensity_percent: Some(Quantity::new(85.1_f64, 0.2_f64, luracs_domain::percent())),
            parent_nuclide: Some(iridium::NuclideId::from_name("Cs-137").unwrap()),
            r#type: Some(iridium::EmissionKind::Gamma),
        };
        let roi = Roi {
            alias: "Cs137".to_owned(),
            bkg_est_channels: 2,
            bkg_type: BkgType::Stepped,
            emission: Some(emission),
            fit: None,
            fit_type: FitType::SkewedGaussian,
            live_time: 10.0_f64,
            merge: false,
            meta: serde_json::Map::new(),
            movable: true,
            owner_spectrum: None,
            region_bound: (0.0_f64, 7.0_f64),
            roi_bound: (1.0_f64, 5.0_f64),
            roi_counts: 85.0_f64,
            spectrum: "WriterTest".to_owned(),
            tag: "r1".to_owned(),
            weighting: luracs_numerics::RoiWeighting::PoissonSigma,
        };
        spec.set_roi(roi);

        let stem = dir.join("spec_roundtrip");
        write_n42_file(&spec, &stem).unwrap();
        let parsed = XmlParser::open(stem.with_extension("xml"), false).unwrap();
        let decoded = parsed.get_spectrum().unwrap();
        assert_eq!(decoded.channels, 4);
        assert_eq!(decoded.rois.len(), 1);
        let first_roi = decoded.rois.values().next().unwrap();
        assert_eq!(
            first_roi
                .emission
                .as_ref()
                .and_then(|em_val| em_val.parent_nuclide),
            Some(iridium::NuclideId::from_name("Cs-137").unwrap())
        );

        let generic = GenericInstrument {
            model: "HPGe-Remark".to_owned(),
            remark: "Factory calibrated".to_owned(),
            ..Default::default()
        };
        let g_stem = dir.join("gen_remark");
        write_generic_instrument_xml(&generic, &g_stem).unwrap();
        assert!(g_stem.with_extension("xml").exists());

        drop(std::fs::remove_dir_all(&dir));
    }
}
