//! ANSI N42.42 measurement report XML writer.
//!
//! Wraps [`N42Writer`] to emit the standard spectrum preamble, appends a
//! `<LRC:LuRaCs><MeasurementReport>` extension, and embeds a human-readable
//! summary as an XML comment above the root element.

use std::path::PathBuf;

use craft_xml::El;
use jiff::ZonedDateTime;
use luracs_domain::datetime;

use luracs_domain::Spectrum;
use luracs_domain::{GroundMeasurement, MeasurementReport};

use super::n42_writer::{
    N42Result, N42Writer, WriteOptions, XmlValue, append_text, append_text_attrs,
};

/// Writer that serializes a [`Spectrum`] and [`MeasurementReport`] into an N42 XML file.
#[derive(Debug)]
pub struct N42ReportWriter<'report> {
    inner: N42Writer<'report>,
    report: &'report MeasurementReport,
}

impl<'report> N42ReportWriter<'report> {
    /// Creates a report writer targeting `file_name` (the `.xml` extension is appended on write).
    ///
    /// # Errors
    ///
    /// Returns [`super::n42_writer::N42Error`] if initializing the underlying [`N42Writer`] fails.
    pub fn new<P: Into<PathBuf>>(
        spectrum: &'report Spectrum,
        file_name: P,
        report: &'report MeasurementReport,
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

    fn write_measurement_report(&self, ext: &mut El) {
        let mut branch = El::new("MeasurementReport");

        // NOTE: Unprefixed `<Date>` inherits the root default N42 namespace.
        append_text(
            &mut branch,
            "Date",
            XmlValue::scalar(py_isoformat(&self.report.date)),
        );

        let mut meta = El::new("MetaData");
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

        // NOTE: Omit foreground/background sections when `start_time` is absent.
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

    /// Builds the N42 XML tree with the `<LRC:LuRaCs><MeasurementReport>` extension and writes it to disk.
    ///
    /// # Errors
    ///
    /// Returns [`super::n42_writer::N42Error`] if XML construction, serialization, or writing fails.
    pub fn write_out(&self) -> N42Result<()> {
        let mut root = self.inner.build_root()?;

        let mut ext = El::new("LRC:LuRaCs").with_attr("version", "1");
        self.write_measurement_report(&mut ext);
        root.push(ext);

        self.inner.write_root(&root)
    }
}

fn format_text_report(report: &MeasurementReport) -> String {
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
        date = py_str_dt(&report.date),
        author = report.author_name,
        location = report.location,
        lon = report.longitude,
        lat = report.latitude,
        detector = report.fg_measurement.detector_name,
        weather = report.weather,
        wind_dir = report.wind_direction,
        wind_speed = report.wind_speed,
        air_temp = report.air_temperature,
        remark = report.remark,
        fg_start = py_str_opt_dt(report.fg_measurement.start_time.as_ref()),
        fg_time = report.fg_measurement.measurement_time,
        fg_counts = py_round_int(report.fg_measurement.accumulated_counts),
        fg_dose = report.fg_measurement.accumulated_dose,
        fg_cr = report.fg_measurement.mean_count_rate,
        fg_dr = report.fg_measurement.mean_dose_rate,
        fg_stops = py_list_dt(&report.fg_measurement.stop_timestamps),
        bg_start = py_str_opt_dt(report.bg_measurement.start_time.as_ref()),
        bg_time = report.bg_measurement.measurement_time,
        bg_counts = py_round_int(report.bg_measurement.accumulated_counts),
        bg_dose = report.bg_measurement.accumulated_dose,
        bg_cr = report.bg_measurement.mean_count_rate,
        bg_dr = report.bg_measurement.mean_dose_rate,
        bg_stops = py_list_dt(&report.bg_measurement.stop_timestamps),
    )
}

fn py_isoformat(dt: &ZonedDateTime) -> String {
    datetime::to_rfc3339(dt)
}

fn py_list_dt(items: &[ZonedDateTime]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|stamp| format!("'{}'", py_str_dt(stamp)))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn py_round_int(value: f64) -> String {
    format!("{}", super::f64_to_i64_saturating(value.round_ties_even()))
}

// NOTE: Round to `decimals` places then format via `Debug` to omit trailing
// zeros beyond the requested precision.
fn py_round_str(value: f64, decimals: u32) -> String {
    let precision = usize::try_from(decimals).unwrap_or(usize::MAX);
    let rounded: f64 = format!("{value:.precision$}").parse().unwrap_or(value);
    format!("{rounded:?}")
}

fn py_str_dt(dt: &ZonedDateTime) -> String {
    dt.strftime("%Y-%m-%d %H:%M:%S%:z").to_string()
}

fn py_str_opt_dt(dt: Option<&ZonedDateTime>) -> String {
    dt.map_or_else(|| "None".into(), py_str_dt)
}

fn write_ground_measurement(branch: &mut El, name: &str, data: &GroundMeasurement) {
    let mut sec = El::new(name);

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
        XmlValue::strings(data.count_rate_data.iter().map(|val| py_round_str(*val, 2))),
        &[("unit", "/s")],
    );
    append_text_attrs(
        &mut sec,
        "DoseRatePoints",
        XmlValue::strings(data.dose_rate_data.iter().map(|val| py_round_str(*val, 4))),
        &[("unit", "uSv/h")],
    );

    append_text(
        &mut sec,
        "TimePoints",
        XmlValue::strings(data.rate_axis.iter().map(|val| py_round_str(*val, 2))),
    );

    branch.push(sec);
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::SpectrumData;
    use ndarray::Array1;

    #[test]
    fn n42_report_writer_writes_xml_with_comment() {
        let dir = std::env::temp_dir().join("luracs_test_n42_report");
        std::fs::create_dir_all(&dir).unwrap();
        let stem = dir.join("report_out");

        let mut spec = Spectrum::new(4, "ReportSpec");
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64]),
                channels: 4,
                total_counts: 100,
                live_time: 5.0_f64,
                real_time: Some(5.0_f64),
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
            author_name: "Alice".to_owned(),
            location: "Lab".to_owned(),
            longitude: 11.5_f64,
            latitude: 48.1_f64,
            weather: "Clear".to_owned(),
            wind_direction: "N".to_owned(),
            wind_speed: 3.2_f64,
            air_temperature: 21.5_f64,
            remark: "Test report".to_owned(),
            ..Default::default()
        };
        rep.fg_measurement.detector_name = "Det-A".to_owned();
        rep.fg_measurement.start_time = Some(now.clone());
        rep.fg_measurement.measurement_time = 5.0_f64;
        rep.fg_measurement.accumulated_counts = 100.0_f64;
        rep.fg_measurement.stop_timestamps = vec![now];
        rep.fg_measurement.count_rate_data = vec![20.0_f64];
        rep.fg_measurement.dose_rate_data = vec![0.1_f64];
        rep.fg_measurement.rate_axis = vec![1.0_f64];

        let writer = N42ReportWriter::new(&spec, &stem, &rep).unwrap();
        writer.write_out().unwrap();

        let xml_path = stem.with_extension("xml");
        let xml = std::fs::read_to_string(&xml_path).unwrap();
        assert!(xml.contains("MeasurementReport"));
        assert!(xml.contains("Alice"));
        assert!(xml.contains("Foreground Summary"));
        assert!(xml.contains("<Date>"));
        assert!(!xml.contains("<n42:Date>"));
        // Written report must be strictly valid XML.
        craft_xml::Options::default()
            .strict()
            .parse(xml.as_bytes())
            .expect("N42 report XML must be valid XML");

        drop(std::fs::remove_dir_all(&dir));
    }
}
