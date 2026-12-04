use ndarray::Array1;
use roxmltree::Node;

use luracs_numerics::polyfit_weighted;

use super::helpers::{
    build_spectrum, child, descendant, descendant_no_ns, descendants, get_descendant_text,
    get_text, parse_array, parse_iso8601_duration, safe_iso,
};
use super::{DHS, N42, ParsedData, XmlParser, XmlParserResult};

impl XmlParser {
    pub(super) fn parse_raysid(root: Node<'_, '_>, name: &str) -> XmlParserResult<ParsedData> {
        let mut data = ParsedData::new(name.to_string());

        data.instrument_id = get_descendant_text(root, Some(N42), "RadInstrumentIdentifier")
            .or_else(|| {
                descendant(root, Some(N42), "RadInstrumentInformation")
                    .and_then(|n| n.attribute("id"))
                    .map(String::from)
            });
        data.instrument_model = get_descendant_text(root, Some(N42), "RadInstrumentModelName");
        data.instrument_class_code = get_descendant_text(root, Some(N42), "RadInstrumentClassCode");
        data.remark = get_descendant_text(root, Some(N42), "Remark");

        // Calibration is a degree-3 polynomial fit to energy boundary values.
        if let Some(ec) = descendant(root, Some(N42), "EnergyCalibration")
            && let Some(ebv) = child(ec, Some(N42), "EnergyBoundaryValues")
            && let Some(text) = ebv.text()
        {
            let b = parse_array(text);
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

        // `<DHS:Raysid>` sits at the root level in Raysid N42 exports (check `meas` as fallback).
        // Unprefixed children inside `<DHS:Raysid>` inherit the default `N42` namespace.
        let root_dose = child(root, Some(DHS), "Raysid")
            .and_then(|n| child(n, Some(N42), "AverageDoseRate"))
            .and_then(|n| n.text())
            .and_then(|t| t.trim().parse().ok());

        for meas in descendants(root, Some(N42), "RadMeasurement") {
            let code = get_text(meas, Some(N42), "MeasurementClassCode").unwrap_or_default();
            let kind = if code.to_lowercase().contains("foreground") {
                "fg"
            } else {
                "bg"
            };

            let Some(spec) = child(meas, Some(N42), "Spectrum") else {
                continue;
            };

            let y = get_text(spec, Some(N42), "ChannelData")
                .map(|t| parse_array(&t))
                .unwrap_or_else(|| Array1::zeros(0));

            let live = parse_iso8601_duration(
                child(spec, Some(N42), "LiveTimeDuration").and_then(|n| n.text()),
            );
            let real = parse_iso8601_duration(
                child(meas, Some(N42), "RealTimeDuration").and_then(|n| n.text()),
            );

            let dose = child(meas, Some(DHS), "Raysid")
                .and_then(|n| child(n, Some(N42), "AverageDoseRate"))
                .and_then(|n| n.text())
                .and_then(|t| t.trim().parse().ok())
                .or(root_dose);

            let sd = build_spectrum(
                y,
                live,
                real,
                dose,
                safe_iso(child(meas, Some(N42), "StartDateTime").and_then(|n| n.text())),
                safe_iso(child(meas, Some(N42), "EndDateTime").and_then(|n| n.text())),
                spec.attribute("id").map(String::from),
            );

            if kind == "fg" {
                data.foreground = Some(sd);
            } else {
                data.background = Some(sd);
            }
        }
        Ok(data)
    }

    // -----------------------------------------------------------------------
    // RadiaCode
    // -----------------------------------------------------------------------

    pub(super) fn parse_radiacode(root: Node<'_, '_>, name: &str) -> XmlParserResult<ParsedData> {
        let mut data = ParsedData::new(name.to_string());

        data.instrument_model = descendant_no_ns(root, "Name").or_else(|| {
            descendant(root, Some(""), "Name")
                .and_then(|n| n.text())
                .map(String::from)
        });
        data.instrument_model = Some(
            descendant(root, None, "DeviceConfigReference")
                .and_then(|n| child(n, None, "Name"))
                .and_then(|n| n.text())
                .unwrap_or("Unknown")
                .to_string(),
        );

        if let Some(cal) = descendant(root, None, "EnergyCalibration")
            && let Some(coeffs_node) = descendant(cal, None, "Coefficients")
        {
            let mut coeffs: Vec<f64> = descendants(coeffs_node, None, "Coefficient")
                .filter_map(|n| n.text().and_then(|t| t.parse().ok()))
                .collect();
            coeffs.reverse();
            coeffs.truncate(3);
            if !coeffs.is_empty() {
                data.calibration = Some(coeffs);
            }
        }

        for result in descendants(root, None, "ResultData") {
            if let Some(fg_spec) =
                descendant(result, None, "EnergySpectrum").and_then(|n| child(n, None, "Spectrum"))
            {
                data.instrument_id = descendant(result, None, "SerialNumber")
                    .and_then(|n| n.text())
                    .map(String::from);

                let y: Array1<f64> = descendants(fg_spec, None, "DataPoint")
                    .filter_map(|n| n.text().and_then(|t| t.parse().ok()))
                    .collect();
                let live = descendant(result, None, "EnergySpectrum")
                    .and_then(|n| child(n, None, "LiveTime"))
                    .and_then(|n| n.text())
                    .and_then(|t| t.parse().ok());
                let real = descendant(result, None, "EnergySpectrum")
                    .and_then(|n| child(n, None, "MeasurementTime"))
                    .and_then(|n| n.text())
                    .and_then(|t| t.parse().ok());
                let spectrum_name = descendant(result, None, "SpectrumName")
                    .and_then(|n| n.text())
                    .map(String::from);
                let instrument = descendant(result, None, "DeviceConfigReference")
                    .and_then(|n| child(n, None, "Name"))
                    .and_then(|n| n.text())
                    .map(String::from);

                data.foreground = Some(build_spectrum(
                    y,
                    live,
                    real,
                    None,
                    safe_iso(descendant(result, None, "StartTime").and_then(|n| n.text())),
                    safe_iso(descendant(result, None, "EndTime").and_then(|n| n.text())),
                    spectrum_name,
                ));
                drop(instrument);
            }

            if let Some(bg_spec) = descendant(result, None, "BackgroundEnergySpectrum")
                .and_then(|n| child(n, None, "Spectrum"))
            {
                let y: Array1<f64> = descendants(bg_spec, None, "DataPoint")
                    .filter_map(|n| n.text().and_then(|t| t.parse().ok()))
                    .collect();
                let live = descendant(result, None, "BackgroundEnergySpectrum")
                    .and_then(|n| child(n, None, "LiveTime"))
                    .and_then(|n| n.text())
                    .and_then(|t| t.parse().ok());
                let real = descendant(result, None, "BackgroundEnergySpectrum")
                    .and_then(|n| child(n, None, "MeasurementTime"))
                    .and_then(|n| n.text())
                    .and_then(|t| t.parse().ok());
                let spectrum_name = descendant(result, None, "SpectrumName")
                    .and_then(|n| n.text())
                    .map(String::from);

                data.background = Some(build_spectrum(
                    y,
                    live,
                    real,
                    None,
                    safe_iso(descendant(result, None, "StartTime").and_then(|n| n.text())),
                    safe_iso(descendant(result, None, "EndTime").and_then(|n| n.text())),
                    spectrum_name,
                ));
            }
        }
        Ok(data)
    }

    // -----------------------------------------------------------------------
    // N42 (with LuRaCs extensions)
    // -----------------------------------------------------------------------

}
