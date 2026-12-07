use chrono::{DateTime, Utc};
use ndarray::Array1;
use physure_core::quantity::Quantity;
use roxmltree::Node;
use serde_json::{Map, Value};

use luracs_domain::{GenericInstrument, Roi, UniqueInstrument, cm, dimensionless, kev};
use luracs_numerics::{BkgType, EfficiencySignature, Fit, FitType, ResolutionSignature};

use super::helpers::{
    build_spectrum, child, combine_dims, combine_quantity_pairs, decompress_counted_zeroes,
    descendant, descendants, get_descendant_text, get_float, get_text, meta_from_attr, parse_array,
    parse_array_opt, parse_emission, parse_iso8601_duration, parse_pair_at, safe_iso, str_to_bool,
};
use super::{InstrumentData, LRC, N42, ParsedData, PeakExtras, XmlParser, XmlParserResult};

impl XmlParser {
    pub(super) fn parse_n42(
        root: Node<'_, '_>,
        name: &str,
        meta_only: bool,
    ) -> XmlParserResult<ParsedData> {
        let mut data = ParsedData::new(name.to_string());
        // Derive the N42 namespace from the root element so N42-2006, N42-2011,
        // N42-2012 (e.g. InterSpec/ORTEC/Mirion), and N42-2020 all parse cleanly.
        let n42 = root.tag_name().namespace();

        data.instrument_id = get_descendant_text(root, n42, "RadInstrumentIdentifier");
        data.instrument_model = get_descendant_text(root, n42, "RadInstrumentModelName");
        data.instrument_class_code = get_descendant_text(root, n42, "RadInstrumentClassCode");
        data.remark = get_descendant_text(root, n42, "Remark");

        if let Some(ec) = descendant(root, n42, "EnergyCalibration")
            && let Some(text) = child(ec, n42, "CoefficientValues").and_then(|n| n.text())
        {
            let mut coeffs: Vec<f64> = text
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect();
            coeffs.reverse();
            if !coeffs.is_empty() {
                data.calibration = Some(coeffs);
            }
        }

        for meas in descendants(root, n42, "RadMeasurement") {
            let code = get_text(meas, n42, "MeasurementClassCode")
                .unwrap_or_default()
                .to_lowercase();
            let kind = if code.contains("foreground") {
                "fg"
            } else {
                "bg"
            };
            let Some(spec) = child(meas, n42, "Spectrum") else {
                continue;
            };

            let y = if meta_only {
                Array1::zeros(0)
            } else {
                let chan = child(spec, n42, "ChannelData");
                let mut parsed = chan
                    .and_then(|n| n.text())
                    .map(parse_array)
                    .unwrap_or_else(|| Array1::zeros(0));
                if chan.and_then(|n| n.attribute("compressionCode")) == Some("CountedZeroes") {
                    parsed = decompress_counted_zeroes(&parsed);
                }
                parsed
            };

            let live =
                parse_iso8601_duration(child(spec, n42, "LiveTimeDuration").and_then(|n| n.text()));
            let real =
                parse_iso8601_duration(child(meas, n42, "RealTimeDuration").and_then(|n| n.text()));
            let sd = build_spectrum(
                y,
                live,
                real,
                None,
                safe_iso(child(meas, n42, "StartDateTime").and_then(|n| n.text())),
                safe_iso(child(meas, n42, "EndDateTime").and_then(|n| n.text())),
                Some(name.to_string()),
            );

            if kind == "fg" {
                data.foreground = Some(sd);
            } else {
                data.background = Some(sd);
            }
        }

        if let Some(lrc) = child(root, Some(LRC), "LuRaCs") {
            let (peaks, peak_data) = Self::parse_rois_v1(lrc);
            data.peaks = peaks;
            data.peak_data = peak_data;
            data.instrument = Self::parse_instrument(lrc)?;
        }

        Ok(data)
    }

    // -----------------------------------------------------------------------
    // ROIs
    // -----------------------------------------------------------------------

    fn parse_rois_v1(ext_root: Node<'_, '_>) -> (Vec<Roi>, Vec<Option<PeakExtras>>) {
        let mut peaks = Vec::new();
        let mut peak_data = Vec::new();

        for roi in descendants(ext_root, Some(N42), "Roi") {
            let alias = roi.attribute("alias").unwrap_or("").to_string();
            let spectrum = roi.attribute("spectrum_ref").unwrap_or("").to_string();

            let cont = child(roi, Some(N42), "PeakContinuum");
            let (region_counts, live_time, e_low, e_high) =
                cont.map_or((0.0, 0.0, 0.0, 0.0), |c| {
                    (
                        get_float(c, Some(N42), "RegionCounts"),
                        get_float(c, Some(N42), "LiveTime"),
                        get_float(c, Some(N42), "LowerEnergy"),
                        get_float(c, Some(N42), "UpperEnergy"),
                    )
                });

            let mut meta: Map<String, Value> = Map::new();
            if let Some(c) = cont {
                meta_from_attr(&mut meta, "merge", c.attribute("merge"));
                meta_from_attr(&mut meta, "movable", c.attribute("movable"));
                meta_from_attr(
                    &mut meta,
                    "background_subtracted",
                    c.attribute("background_subtracted"),
                );
            }

            let Some(fit_node) = child(roi, Some(N42), "Fit") else {
                continue;
            };
            let fit_type = fit_node
                .text()
                .and_then(|t| t.parse::<FitType>().ok())
                .unwrap_or(FitType::None);
            let bkg_type = descendant(roi, Some(N42), "BackgroundType")
                .and_then(|n| n.text())
                .and_then(|t| t.parse::<BkgType>().ok())
                .unwrap_or(BkgType::None);
            let weighting = fit_node
                .attribute("weighting")
                .and_then(|t| t.parse::<luracs_numerics::RoiWeighting>().ok())
                .unwrap_or_default();
            meta_from_attr(
                &mut meta,
                "chi2_weighted_err",
                fit_node.attribute("chi2_weighted_err"),
            );

            // Peak fit results
            let (fit, extras) = child(roi, Some(N42), "Peak").map_or_else(
                || (None, PeakExtras::default()),
                |peak| {
                    let params = parse_array_opt(
                        child(peak, Some(N42), "FitParameters").and_then(|n| n.text()),
                    );
                    let param_errs = parse_array_opt(
                        child(peak, Some(N42), "FitParametersErr").and_then(|n| n.text()),
                    );
                    let bkg_params = parse_array_opt(
                        child(peak, Some(N42), "BackgroundParameters").and_then(|n| n.text()),
                    );
                    let centroid_pair = parse_pair_at(peak, Some(N42), "Centroid");
                    let sigma_pair = parse_pair_at(peak, Some(N42), "StandardDeviation");
                    let amp_pair = parse_pair_at(peak, Some(N42), "Amplitude");
                    let peak_area_pair = parse_pair_at(peak, Some(N42), "PeakArea");
                    let n_pair = parse_pair_at(peak, Some(N42), "NetCounts");
                    let b_pair = parse_pair_at(peak, Some(N42), "BkgCounts");
                    let g_pair = parse_pair_at(peak, Some(N42), "GrossCounts");

                    let fit = match (params, param_errs) {
                        (Some(p), Some(pe)) => {
                            luracs_numerics::PeakShape::from_raw_params(
                                fit_type,
                                p.as_slice().unwrap_or(&[]),
                                pe.as_slice().unwrap_or(&[]),
                            )
                            .map(|peak_shape| {
                                let (c0, s0) = match peak_shape {
                                    luracs_numerics::PeakShape::Gaussian {
                                        center, sigma, ..
                                    }
                                    | luracs_numerics::PeakShape::SkewedGaussian {
                                        center,
                                        sigma,
                                        ..
                                    } => (center, sigma),
                                };
                                let continuum = luracs_numerics::ContinuumShape::from_raw_params(
                                    bkg_type,
                                    bkg_params.as_ref().and_then(|a| a.as_slice()),
                                    c0,
                                    s0,
                                );
                                Fit {
                                    region_lower: None,
                                    region_upper: None,
                                    lower: e_low,
                                    upper: e_high,
                                    peak: peak_shape,
                                    continuum,
                                    quality: luracs_numerics::FitQuality::default(),
                                    bkg_est_channels: 3,
                                    g: g_pair.map(|(v, _)| v).unwrap_or(0.0),
                                    b: b_pair.map(|(v, _)| v).unwrap_or(0.0),
                                    n: n_pair.map(|(v, _)| v).unwrap_or(0.0),
                                    peak_area: peak_area_pair.map(|(v, _)| v).unwrap_or(0.0),
                                    g_err: g_pair.map(|(_, e)| e).unwrap_or(0.0),
                                    b_err: b_pair.map(|(_, e)| e).unwrap_or(0.0),
                                    n_err: n_pair.map(|(_, e)| e).unwrap_or(0.0),
                                    peak_area_err: peak_area_pair.map(|(_, e)| e).unwrap_or(0.0),
                                }
                            })
                        }
                        _ => None,
                    };
                    let extras = PeakExtras {
                        centroid: centroid_pair.map(|(a, _)| a),
                        centroid_err: centroid_pair.map(|(_, b)| b),
                        sigma: sigma_pair.map(|(a, _)| a),
                        sigma_err: sigma_pair.map(|(_, b)| b),
                        amplitude: amp_pair.map(|(a, _)| a),
                        amplitude_err: amp_pair.map(|(_, b)| b),
                        peak_area: peak_area_pair.map(|(a, _)| a),
                    };
                    (fit, extras)
                },
            );

            // Emission (nuclide)
            let emission = child(roi, Some(N42), "Nuclide").and_then(parse_emission);

            let movable = roi
                .attribute("movable")
                .and_then(str_to_bool)
                .unwrap_or(false);

            peaks.push(Roi {
                tag: String::new(),
                alias,
                spectrum,
                roi_bound: (e_low, e_high),
                region_bound: (0.0, 0.0),
                fit_type,
                bkg_type,
                bkg_est_channels: 3,
                fit,
                roi_counts: region_counts,
                live_time,
                emission,
                meta,
                merge: true,
                movable,
                weighting,
                owner_spectrum: None,
            });
            peak_data.push(Some(extras));
        }

        (peaks, peak_data)
    }

    // -----------------------------------------------------------------------
    // Instrument
    // -----------------------------------------------------------------------

    fn parse_instrument(ext_root: Node<'_, '_>) -> XmlParserResult<Option<InstrumentData>> {
        let Some(instrument) = descendant(ext_root, Some(N42), "Instrument") else {
            return Ok(None);
        };

        let is_generic = instrument
            .attribute("generic_instrument")
            .and_then(str_to_bool)
            .unwrap_or(false);

        // Shared fields
        let model = get_text(instrument, Some(N42), "Model").unwrap_or_default();
        let manufacturer = get_text(instrument, Some(N42), "Manufacturer").unwrap_or_default();
        let detector_type = get_text(instrument, Some(N42), "DetectorType").unwrap_or_default();
        let detector_material = get_text(instrument, Some(N42), "DetectorMaterial");
        let detector_shape = get_text(instrument, Some(N42), "DetectorShape");
        let remark = get_text(instrument, Some(N42), "Remark").unwrap_or_default();

        let dims = combine_dims(
            parse_array_opt(get_text(instrument, Some(N42), "DetectorDimensions").as_deref()),
            parse_array_opt(
                get_text(instrument, Some(N42), "DetectorDimensionsUncertainty").as_deref(),
            ),
            cm,
        );

        // Resolution
        let (res_fn, res_params, res_fwhm, res_e, res_created) =
            parse_instrument_resolution(instrument);

        // Efficiency
        let (eff_fn, eff_params, eff_points, eff_e_pts, eff_created, eff_desc) =
            parse_instrument_efficiency(instrument);

        let generic = GenericInstrument {
            model,
            manufacturer,
            detector_type,
            detector_material,
            detector_shape,
            detector_dimensions_cm: dims,
            resolution_fn: res_fn,
            resolution_params: res_params,
            resolution_e_points: res_e,
            resolution_fwhm_points: res_fwhm,
            resolution_created: res_created,
            int_efficiency_fn: eff_fn,
            int_efficiency_params: eff_params,
            int_efficiency_e_points: eff_e_pts,
            int_efficiency_eff_points: eff_points,
            int_efficiency_created: eff_created,
            int_efficiency_description: eff_desc,
            response_matrix: None,
            response_matrix_shape: None,
            remark,
        };

        if is_generic {
            return Ok(Some(InstrumentData::Generic(generic)));
        }

        // Unique-only fields
        let name = get_text(instrument, Some(N42), "Name").unwrap_or_default();
        let (poly_order, coeffs, cal_e_pts, cal_c_pts, cal_date) =
            parse_instrument_calibration(instrument);

        Ok(Some(InstrumentData::Unique(UniqueInstrument {
            name,
            calibration_poly_order: poly_order,
            calibration_coefficients: coeffs,
            calibration_energy_points: cal_e_pts,
            calibration_channel_points: cal_c_pts,
            calibration_date: cal_date,
            generic,
        })))
    }
}

type ParsedResolution = (
    Option<ResolutionSignature>,
    Option<Vec<f64>>,
    Option<Vec<Quantity>>,
    Option<Vec<f64>>,
    Option<DateTime<Utc>>,
);

fn parse_instrument_resolution(instrument: Node<'_, '_>) -> ParsedResolution {
    let Some(res) = child(instrument, Some(N42), "Resolution") else {
        return (None, None, None, None, None);
    };
    let fn_name: Option<ResolutionSignature> =
        get_text(res, Some(N42), "Function").and_then(|t| t.parse::<ResolutionSignature>().ok());

    let params =
        parse_array_opt(get_text(res, Some(N42), "Parameters").as_deref()).map(|a| a.to_vec());
    let created = get_text(res, Some(N42), "CreatedTS")
        .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
        .map(|dt| dt.with_timezone(&Utc));

    let mut fwhm: Vec<Quantity> = Vec::new();
    let mut e_pts: Vec<f64> = Vec::new();
    for dp in descendants(res, Some(N42), "DataPoint") {
        let f = get_float(dp, Some(N42), "FWHM");
        let fu = get_float(dp, Some(N42), "FWHMUncertainty");
        let e = get_float(dp, Some(N42), "Energy");
        fwhm.push(Quantity::new_scalar(f, fu, kev(), None, None));
        e_pts.push(e);
    }
    (
        fn_name,
        params,
        if fwhm.is_empty() { None } else { Some(fwhm) },
        if e_pts.is_empty() { None } else { Some(e_pts) },
        created,
    )
}

type ParsedEfficiency = (
    Option<EfficiencySignature>,
    Option<Vec<Quantity>>,
    Option<Vec<Quantity>>,
    Option<Vec<f64>>,
    Option<DateTime<Utc>>,
    Option<String>,
);

fn parse_instrument_efficiency(instrument: Node<'_, '_>) -> ParsedEfficiency {
    let Some(eff) = child(instrument, Some(N42), "Efficiency") else {
        return (None, None, None, None, None, None);
    };
    let fn_name: Option<EfficiencySignature> =
        get_text(eff, Some(N42), "Function").and_then(|t| t.parse::<EfficiencySignature>().ok());

    let means = parse_array_opt(get_text(eff, Some(N42), "Parameters").as_deref());
    let uncerts = parse_array_opt(get_text(eff, Some(N42), "ParametersUncertainty").as_deref());
    let params = combine_quantity_pairs(means, uncerts, dimensionless);
    let created = get_text(eff, Some(N42), "CreatedTS")
        .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let desc = get_text(eff, Some(N42), "Description");

    let mut eff_pts: Vec<Quantity> = Vec::new();
    let mut e_pts: Vec<f64> = Vec::new();
    for dp in descendants(eff, Some(N42), "DataPoint") {
        let v = get_float(dp, Some(N42), "Efficiency");
        let vu = get_float(dp, Some(N42), "EfficiencyUncertainty");
        let e = get_float(dp, Some(N42), "Energy");
        eff_pts.push(Quantity::new_scalar(v, vu, dimensionless(), None, None));
        e_pts.push(e);
    }
    (
        fn_name,
        params,
        if eff_pts.is_empty() {
            None
        } else {
            Some(eff_pts)
        },
        if e_pts.is_empty() { None } else { Some(e_pts) },
        created,
        desc,
    )
}

type ParsedCalibration = (
    Option<u32>,
    Option<Vec<f64>>,
    Option<Vec<f64>>,
    Option<Vec<f64>>,
    Option<DateTime<Utc>>,
);

fn parse_instrument_calibration(instrument: Node<'_, '_>) -> ParsedCalibration {
    let Some(cal) = child(instrument, Some(N42), "Calibration") else {
        return (None, None, None, None, None);
    };
    let order = get_text(cal, Some(N42), "PolynomialOrder")
        .and_then(|t| t.parse::<u32>().ok())
        .unwrap_or(1);
    let coeffs =
        parse_array_opt(get_text(cal, Some(N42), "Coefficients").as_deref()).map(|a| a.to_vec());

    let mut e_pts: Vec<f64> = Vec::new();
    let mut c_pts: Vec<f64> = Vec::new();
    for dp in descendants(cal, Some(N42), "DataPoint") {
        e_pts.push(get_float(dp, Some(N42), "Energy"));
        c_pts.push(get_float(dp, Some(N42), "Channel"));
    }
    let date = get_text(cal, Some(N42), "Date")
        .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
        .map(|dt| dt.with_timezone(&Utc));
    (
        Some(order),
        coeffs,
        if e_pts.is_empty() { None } else { Some(e_pts) },
        if c_pts.is_empty() { None } else { Some(c_pts) },
        date,
    )
}
