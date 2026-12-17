//! Vendor-specific XML spectrum parsers for `RadiaCode` and Raysid exports.

use craft_xml::{El, Local};
use ndarray::Array1;

use luracs_numerics::polyfit_weighted;

use super::helpers::{
    build_spectrum, get_descendant_text, get_text, non_empty_text, parse_array,
    parse_iso8601_duration, safe_iso,
};
use super::{ParsedData, XmlParser, XmlParserResult};

impl XmlParser {
    pub(super) fn parse_radiacode(root: &El, name: &str) -> XmlParserResult<ParsedData> {
        let mut data = ParsedData::new(name.to_string());

        data.instrument_model = Some(
            root.find(Local("DeviceConfigReference"))
                .and_then(|n| get_text(n, "Name"))
                .unwrap_or_else(|| "Unknown".to_string()),
        );

        if let Some(cal) = root.find(Local("EnergyCalibration"))
            && let Some(coeffs_node) = cal.find(Local("Coefficients"))
        {
            let mut coeffs: Vec<f64> = coeffs_node
                .find_all(Local("Coefficient"))
                .filter_map(|n| non_empty_text(n).and_then(|t| t.parse().ok()))
                .collect();
            // NOTE: RadiaCode lists calibration coefficients ascending;
            // reverse to descending Horner order and cap at quadratic (3 terms).
            coeffs.reverse();
            coeffs.truncate(3);
            if !coeffs.is_empty() {
                data.calibration = Some(coeffs);
            }
        }

        for result in root.find_all(Local("ResultData")) {
            if let Some(fg_parent) = result.find(Local("EnergySpectrum"))
                && let Some(fg_spec) = fg_parent.child(Local("Spectrum"))
            {
                data.instrument_id = get_descendant_text(result, "SerialNumber");

                let y: Array1<f64> = fg_spec
                    .find_all(Local("DataPoint"))
                    .filter_map(|n| non_empty_text(n).and_then(|t| t.parse().ok()))
                    .collect();
                let live = get_text(fg_parent, "LiveTime").and_then(|t| t.parse().ok());
                let real = get_text(fg_parent, "MeasurementTime").and_then(|t| t.parse().ok());
                let spectrum_name = get_descendant_text(result, "SpectrumName");

                data.foreground = Some(build_spectrum(
                    y,
                    live,
                    real,
                    None,
                    safe_iso(get_descendant_text(result, "StartTime").as_deref()),
                    safe_iso(get_descendant_text(result, "EndTime").as_deref()),
                    spectrum_name,
                ));
            }

            if let Some(bg_parent) = result.find(Local("BackgroundEnergySpectrum"))
                && let Some(bg_spec) = bg_parent.child(Local("Spectrum"))
            {
                let y: Array1<f64> = bg_spec
                    .find_all(Local("DataPoint"))
                    .filter_map(|n| non_empty_text(n).and_then(|t| t.parse().ok()))
                    .collect();
                let live = get_text(bg_parent, "LiveTime").and_then(|t| t.parse().ok());
                let real = get_text(bg_parent, "MeasurementTime").and_then(|t| t.parse().ok());
                let spectrum_name = get_descendant_text(result, "SpectrumName");

                data.background = Some(build_spectrum(
                    y,
                    live,
                    real,
                    None,
                    safe_iso(get_descendant_text(result, "StartTime").as_deref()),
                    safe_iso(get_descendant_text(result, "EndTime").as_deref()),
                    spectrum_name,
                ));
            }
        }
        Ok(data)
    }

    pub(super) fn parse_raysid(root: &El, name: &str) -> XmlParserResult<ParsedData> {
        let mut data = ParsedData::new(name.to_string());

        data.instrument_id = get_descendant_text(root, "RadInstrumentIdentifier").or_else(|| {
            root.find(Local("RadInstrumentInformation"))
                .and_then(|n| n.attr("id"))
                .map(String::from)
        });
        data.instrument_model = get_descendant_text(root, "RadInstrumentModelName");
        data.instrument_class_code = get_descendant_text(root, "RadInstrumentClassCode");
        data.remark = get_descendant_text(root, "Remark");

        // NOTE: Raysid exports per-channel `<EnergyBoundaryValues>` instead of
        // polynomial coefficients; fit a cubic polynomial over positive entries.
        if let Some(ec) = root.find(Local("EnergyCalibration"))
            && let Some(text) = get_text(ec, "EnergyBoundaryValues")
        {
            let b = parse_array(&text);
            let xs: Vec<f64> = (0..b.len())
                .filter(|&i| b[i] > 0.0)
                .map(|i| i as f64)
                .collect();
            let ys: Vec<f64> = (0..b.len()).filter(|&i| b[i] > 0.0).map(|i| b[i]).collect();
            if xs.len() > 3 {
                let pf = polyfit_weighted(&xs, &ys, None, 3, false)?;
                data.calibration = Some(pf.coefficients);
            }
        }

        // NOTE: `<DHS:Raysid>` sits at the root level in Raysid N42 exports
        // (with per-measurement fallback).
        let root_dose = root
            .child(Local("Raysid"))
            .and_then(|n| get_text(n, "AverageDoseRate"))
            .and_then(|t| t.trim().parse().ok());

        for meas in root.find_all(Local("RadMeasurement")) {
            let code = get_text(meas, "MeasurementClassCode").unwrap_or_default();
            let kind = if code.to_lowercase().contains("foreground") {
                "fg"
            } else {
                "bg"
            };

            let Some(spec) = meas.child(Local("Spectrum")) else {
                continue;
            };

            let y = get_text(spec, "ChannelData")
                .map(|t| parse_array(&t))
                .unwrap_or_else(|| Array1::zeros(0));

            let live = parse_iso8601_duration(get_text(spec, "LiveTimeDuration").as_deref());
            let real = parse_iso8601_duration(get_text(meas, "RealTimeDuration").as_deref());

            let dose = meas
                .child(Local("Raysid"))
                .and_then(|n| get_text(n, "AverageDoseRate"))
                .and_then(|t| t.trim().parse().ok())
                .or(root_dose);

            let sd = build_spectrum(
                y,
                live,
                real,
                dose,
                safe_iso(get_text(meas, "StartDateTime").as_deref()),
                safe_iso(get_text(meas, "EndDateTime").as_deref()),
                spec.attr("id").map(String::from),
            );

            if kind == "fg" {
                data.foreground = Some(sd);
            } else {
                data.background = Some(sd);
            }
        }
        Ok(data)
    }
}
