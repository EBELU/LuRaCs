//! N42 measurement-report XML writer.
//!
//! Reuses [`N42Writer`] for the spectrum preamble, appends an
//! `LRC:LuRaCs/MeasurementReport` extension, and embeds a human-readable text
//! summary as an XML comment above the root element.

use std::path::PathBuf;

use jiff::ZonedDateTime;
use luracs_domain::datetime;

use luracs_domain::Spectrum;
use luracs_domain::{GroundMeasurement, MeasurementReport};

use super::n42_writer::{
    N42Result, N42Writer, WriteOptions, XmlNode, XmlValue, append_text, append_text_attrs,
};

/// Writer that exports a [`Spectrum`] together with a [`MeasurementReport`] to N42 XML.
pub struct N42ReportWriter<'a> {
    inner: N42Writer<'a>,
    report: &'a MeasurementReport,
}

impl<'a> N42ReportWriter<'a> {
    /// Creates an [`N42ReportWriter`] targeting `<file_name>.xml` with an embedded text summary comment.
    ///
    /// # Errors
    ///
    /// Returns [`super::n42_writer::N42Error`] if constructing the underlying
    /// [`N42Writer`] fails.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use luracs_domain::{MeasurementReport, Spectrum};
    /// use luracs_io::N42ReportWriter;
    ///
    /// let spectrum = Spectrum::new(1024, "field_sample");
    /// let report = MeasurementReport::default();
    /// N42ReportWriter::new(&spectrum, "field_report", &report)?.write_out()?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn new(
        spectrum: &'a Spectrum,
        file_name: impl Into<PathBuf>,
        report: &'a MeasurementReport,
    ) -> N42Result<Self> {
        let comment = format_text_report(report);
        let inner = N42Writer::new(
            spectrum,
            file_name,
            WriteOptions {
                export_spectrum: true,
                export_rois: false,
                export_instrument: false,
                comment: Some(comment),
            },
        )?;
        Ok(Self { inner, report })
    }

    /// Builds the N42 document with the `MeasurementReport` extension and writes it to `<file_name>.xml`.
    ///
    /// # Errors
    ///
    /// Returns [`super::n42_writer::N42Error`] if XML serialization or file
    /// writing fails.
    pub fn write_out(&self) -> N42Result<()> {
        // Build the standard root (preamble + spectrum), then append our
        // own LRC:LuRaCs section.
        let mut root = self.inner.build_root()?;

        let mut ext = XmlNode::new("LRC:LuRaCs").attr("version", "1");
        self.write_measurement_report(&mut ext);
        root.push(ext);

        self.inner.write_root(&root)
    }

    fn write_measurement_report(&self, ext: &mut XmlNode) {
        let mut branch = XmlNode::new("MeasurementReport");

        // Unprefixed <Date> inherits the root default N42 namespace.
        append_text(
            &mut branch,
            "Date",
            XmlValue::scalar(py_isoformat(&self.report.date)),
        );

        // --- MetaData ---
        let mut meta = XmlNode::new("MetaData");
        append_text(
            &mut meta,
            "Creator",
            XmlValue::scalar(self.report.author_name.clone()),
        );
        append_text_attrs(
            &mut meta,
            "Location",
            XmlValue::scalar(self.report.location.clone()),
            &[
                ("longitude", &self.report.longitude.to_string()),
                ("latitude", &self.report.latitude.to_string()),
            ],
        );
        append_text(
            &mut meta,
            "Weather",
            XmlValue::scalar(self.report.weather.clone()),
        );
        append_text(
            &mut meta,
            "WindDirection",
            XmlValue::scalar(self.report.wind_direction.clone()),
        );
        append_text_attrs(
            &mut meta,
            "WindSpeed",
            XmlValue::float(self.report.wind_speed),
            &[("unit", "m/s")],
        );
        append_text_attrs(
            &mut meta,
            "AirTemperature",
            XmlValue::float(self.report.air_temperature),
            &[("unit", "C")],
        );
        append_text(
            &mut meta,
            "Remarks",
            XmlValue::scalar(self.report.remark.clone()),
        );
        branch.push(meta);

        // --- Foreground / Background ---
        // Omit a measurement section when its start_time is absent.
        for (name, data) in [
            ("Foreground", &self.report.fg_measurement),
            ("Background", &self.report.bg_measurement),
        ] {
            if data.start_time.is_none() {
                continue;
            }
            write_ground_measurement(&mut branch, name, data);
        }

        ext.push(branch);
    }
}

fn write_ground_measurement(branch: &mut XmlNode, name: &str, data: &GroundMeasurement) {
    let mut sec = XmlNode::new(name);

    // Guarded by the caller, but keep the check here for direct callers.
    if let Some(st) = &data.start_time {
        append_text(&mut sec, "Start", XmlValue::scalar(py_isoformat(st)));
    }

    append_text_attrs(
        &mut sec,
        "MeanCountRate",
        XmlValue::scalar(py_round_str(data.mean_count_rate, 4)),
        &[("unit", "/s")],
    );
    append_text_attrs(
        &mut sec,
        "MeanDoseRate",
        XmlValue::scalar(py_round_str(data.mean_dose_rate, 4)),
        &[("unit", "uSv/h")],
    );

    append_text(
        &mut sec,
        "Stops",
        XmlValue::strings(data.stop_timestamps.iter().map(py_isoformat)),
    );

    append_text_attrs(
        &mut sec,
        "CountRatePoints",
        XmlValue::strings(data.count_rate_data.iter().map(|v| py_round_str(*v, 2))),
        &[("unit", "/s")],
    );
    append_text_attrs(
        &mut sec,
        "DoseRatePoints",
        XmlValue::strings(data.dose_rate_data.iter().map(|v| py_round_str(*v, 4))),
        &[("unit", "uSv/h")],
    );

    append_text(
        &mut sec,
        "TimePoints",
        XmlValue::strings(data.rate_axis.iter().map(|v| py_round_str(*v, 2))),
    );

    branch.push(sec);
}

// ---------------------------------------------------------------------------
// Python-compatible formatting helpers
// ---------------------------------------------------------------------------

/// `datetime.isoformat()` for an aware datetime: `"2024-01-01T00:00:00+01:00"` (offset preserved).
fn py_isoformat(dt: &ZonedDateTime) -> String {
    datetime::to_rfc3339(dt)
}

/// `str(round(v, n))` — round to `n` decimals then format without trailing
/// zeros beyond the requested precision (Rust's `Debug` for `f64` matches
/// Python's `str(float)` for finite values).
fn py_round_str(v: f64, decimals: u32) -> String {
    let rounded: f64 = format!("{:.*}", decimals as usize, v).parse().unwrap_or(v);
    format!("{:?}", rounded)
}

/// `str(round(v))` — round-half-to-even, integer result.
fn py_round_int(v: f64) -> String {
    format!("{}", v.round_ties_even() as i64)
}

/// `str(datetime)` — `"2024-01-01 00:00:00+00:00"` (space instead of `T`).
fn py_str_dt(dt: &ZonedDateTime) -> String {
    dt.strftime("%Y-%m-%d %H:%M:%S%:z").to_string()
}

fn py_str_opt_dt(dt: &Option<ZonedDateTime>) -> String {
    dt.as_ref().map(py_str_dt).unwrap_or_else(|| "None".into())
}

/// `str([...])` for a list of datetimes.
fn py_list_dt(items: &[ZonedDateTime]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|d| format!("'{}'", py_str_dt(d)))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

// ---------------------------------------------------------------------------
// Text report (embedded as an XML comment)
// ---------------------------------------------------------------------------

fn format_text_report(r: &MeasurementReport) -> String {
    format!(
        "\n\
======================\n\
| Measurement Report |\n\
======================\n\
\n\
Date: {date}\n\
Creator: {author}\n\
Location: {location} (Long: {lon}, Lat: {lat})\n\
Detector: {detector}\n\
\n\
Weather: {weather}\n\
Wind Direction: {wind_dir}\n\
Wind Speed: {wind_speed} m/s\n\
Air Temperature: {air_temp} C\n\
\n\
Remarks: {remark}\n\
\n\
== Foreground Summary ==\n\
Start: {fg_start}\n\
Measurement Time: {fg_time:.2} s\n\
Accumulated Counts: {fg_counts}\n\
Accumulated Dose: {fg_dose:.4} uSv\n\
Mean Count Rate: {fg_cr:.2} /s\n\
Mean Dose Rate: {fg_dr:.3} uSv/h\n\
Stops: {fg_stops}\n\
\n\
== Background Summary ==\n\
Start: {bg_start}\n\
Measurement Time: {bg_time:.2} s\n\
Accumulated Counts: {bg_counts}\n\
Accumulated Dose: {bg_dose:.4} uSv\n\
Mean Count Rate: {bg_cr:.2} /s\n\
Mean Dose Rate: {bg_dr:.3} uSv/h\n\
Stops: {bg_stops}\n\
\n\
========================\n",
        date = py_str_dt(&r.date),
        author = r.author_name,
        location = r.location,
        lon = r.longitude,
        lat = r.latitude,
        detector = r.fg_measurement.detector_name,
        weather = r.weather,
        wind_dir = r.wind_direction,
        wind_speed = r.wind_speed,
        air_temp = r.air_temperature,
        remark = r.remark,
        fg_start = py_str_opt_dt(&r.fg_measurement.start_time),
        fg_time = r.fg_measurement.measurement_time,
        fg_counts = py_round_int(r.fg_measurement.accumulated_counts),
        fg_dose = r.fg_measurement.accumulated_dose,
        fg_cr = r.fg_measurement.mean_count_rate,
        fg_dr = r.fg_measurement.mean_dose_rate,
        fg_stops = py_list_dt(&r.fg_measurement.stop_timestamps),
        bg_start = py_str_opt_dt(&r.bg_measurement.start_time),
        bg_time = r.bg_measurement.measurement_time,
        bg_counts = py_round_int(r.bg_measurement.accumulated_counts),
        bg_dose = r.bg_measurement.accumulated_dose,
        bg_cr = r.bg_measurement.mean_count_rate,
        bg_dr = r.bg_measurement.mean_dose_rate,
        bg_stops = py_list_dt(&r.bg_measurement.stop_timestamps),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::SpectrumData;
    use ndarray::Array1;

    #[test]
    fn test_n42_report_writer_writes_xml_with_comment() {
        let dir = std::env::temp_dir().join("luracs_test_n42_report");
        std::fs::create_dir_all(&dir).unwrap();
        let stem = dir.join("report_out");

        let mut spec = Spectrum::new(4, "ReportSpec");
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![10.0, 20.0, 30.0, 40.0]),
                channels: 4,
                total_counts: 100,
                live_time: 5.0,
                real_time: Some(5.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let now = datetime::now();
        let mut rep = MeasurementReport {
            date: now.clone(),
            author_name: "Alice".to_string(),
            location: "Lab".to_string(),
            longitude: 11.5,
            latitude: 48.1,
            weather: "Clear".to_string(),
            wind_direction: "N".to_string(),
            wind_speed: 3.2,
            air_temperature: 21.5,
            remark: "Test report".to_string(),
            ..Default::default()
        };
        rep.fg_measurement.detector_name = "Det-A".to_string();
        rep.fg_measurement.start_time = Some(now.clone());
        rep.fg_measurement.measurement_time = 5.0;
        rep.fg_measurement.accumulated_counts = 100.0;
        rep.fg_measurement.stop_timestamps = vec![now];
        rep.fg_measurement.count_rate_data = vec![20.0];
        rep.fg_measurement.dose_rate_data = vec![0.1];
        rep.fg_measurement.rate_axis = vec![1.0];

        let writer = N42ReportWriter::new(&spec, &stem, &rep).unwrap();
        writer.write_out().unwrap();

        let xml_path = stem.with_extension("xml");
        let xml = std::fs::read_to_string(&xml_path).unwrap();
        assert!(xml.contains("MeasurementReport"));
        assert!(xml.contains("Alice"));
        assert!(xml.contains("Foreground Summary"));
        assert!(xml.contains("<Date>"));
        assert!(!xml.contains("<n42:Date>"));
        // Written report must be strictly valid XML (no undeclared namespace prefixes).
        roxmltree::Document::parse(&xml).expect("N42 report XML must be valid XML");

        drop(std::fs::remove_dir_all(&dir));
    }
}
