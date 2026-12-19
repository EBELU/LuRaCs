//! ANSI N42.42 parser and `<LRC:LuRaCs>` ROI/instrument extension decoder.

use craft_xml::{El, Local};
use luracs_numerics::Quantity;
use ndarray::Array1;
use serde_json::{Map, Value};

use luracs_domain::{GenericInstrument, Roi, UniqueInstrument, cm, dimensionless, kev};
use luracs_numerics::{BkgType, EfficiencySignature, Fit, FitType, ResolutionSignature};

use super::helpers::{
    build_spectrum, combine_dims, combine_quantity_pairs, decompress_counted_zeroes,
    get_descendant_text, get_float, get_text, meta_from_attr, non_empty_text, parse_array,
    parse_array_opt, parse_emission, parse_iso8601_duration, parse_pair_at, safe_iso, str_to_bool,
};
use super::{InstrumentData, LRC, ParsedData, PeakExtras, XmlParser, XmlParserResult};

type ParsedCalibration = (
    Option<u32>,
    Option<Vec<f64>>,
    Option<Vec<f64>>,
    Option<Vec<f64>>,
    Option<jiff::ZonedDateTime>,
);

type ParsedEfficiency = (
    Option<EfficiencySignature>,
    Option<Vec<Quantity>>,
    Option<Vec<Quantity>>,
    Option<Vec<f64>>,
    Option<jiff::ZonedDateTime>,
    Option<String>,
);

type ParsedResolution = (
    Option<ResolutionSignature>,
    Option<Vec<f64>>,
    Option<Vec<Quantity>>,
    Option<Vec<f64>>,
    Option<jiff::ZonedDateTime>,
);

fn find_lrc_extension(root: &El) -> Option<&El> {
    let root_lrc_prefix = root
        .ns_decls()
        .find_map(|(prefix, uri)| (uri == LRC).then_some(prefix));
    root.children(Local("LuRaCs")).find(|el| {
        let self_declares_lrc = el
            .ns_decls()
            .any(|(prefix, uri)| prefix == el.prefix() && uri == LRC);
        self_declares_lrc || root_lrc_prefix.is_none_or(|p| el.prefix() == p)
    })
}

fn parse_instrument_calibration(instrument: &El) -> ParsedCalibration {
    let Some(cal) = instrument.child(Local("Calibration")) else {
        return (None, None, None, None, None);
    };
    let order = get_text(cal, "PolynomialOrder")
        .and_then(|t| t.parse::<u32>().ok())
        .unwrap_or(1);
    let coeffs = parse_array_opt(get_text(cal, "Coefficients").as_deref()).map(|a| a.to_vec());

    let mut e_pts: Vec<f64> = Vec::new();
    let mut c_pts: Vec<f64> = Vec::new();
    for dp in cal.find_all(Local("DataPoint")) {
        e_pts.push(get_float(dp, "Energy"));
        c_pts.push(get_float(dp, "Channel"));
    }
    let date = get_text(cal, "Date").and_then(|t| luracs_domain::datetime::parse_lenient(&t));
    (
        Some(order),
        coeffs,
        if e_pts.is_empty() { None } else { Some(e_pts) },
        if c_pts.is_empty() { None } else { Some(c_pts) },
        date,
    )
}

fn parse_instrument_efficiency(instrument: &El) -> ParsedEfficiency {
    let Some(eff) = instrument.child(Local("Efficiency")) else {
        return (None, None, None, None, None, None);
    };
    let fn_name: Option<EfficiencySignature> =
        get_text(eff, "Function").and_then(|t| t.parse::<EfficiencySignature>().ok());

    let means = parse_array_opt(get_text(eff, "Parameters").as_deref());
    let uncerts = parse_array_opt(get_text(eff, "ParametersUncertainty").as_deref());
    let params = combine_quantity_pairs(means, uncerts, dimensionless);
    let created =
        get_text(eff, "CreatedTS").and_then(|t| luracs_domain::datetime::parse_lenient(&t));
    let desc = get_text(eff, "Description");

    let mut eff_pts: Vec<Quantity> = Vec::new();
    let mut e_pts: Vec<f64> = Vec::new();
    for dp in eff.find_all(Local("DataPoint")) {
        let v = get_float(dp, "Efficiency");
        let vu = get_float(dp, "EfficiencyUncertainty");
        let e = get_float(dp, "Energy");
        eff_pts.push(Quantity::new(v, vu, dimensionless()));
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

fn parse_instrument_resolution(instrument: &El) -> ParsedResolution {
    let Some(res) = instrument.child(Local("Resolution")) else {
        return (None, None, None, None, None);
    };
    let fn_name: Option<ResolutionSignature> =
        get_text(res, "Function").and_then(|t| t.parse::<ResolutionSignature>().ok());

    let params = parse_array_opt(get_text(res, "Parameters").as_deref()).map(|a| a.to_vec());
    let created =
        get_text(res, "CreatedTS").and_then(|t| luracs_domain::datetime::parse_lenient(&t));

    let mut fwhm: Vec<Quantity> = Vec::new();
    let mut e_pts: Vec<f64> = Vec::new();
    for dp in res.find_all(Local("DataPoint")) {
        let f = get_float(dp, "FWHM");
        let fu = get_float(dp, "FWHMUncertainty");
        let e = get_float(dp, "Energy");
        fwhm.push(Quantity::new(f, fu, kev()));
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

impl XmlParser {
    fn parse_instrument(ext_root: &El) -> XmlParserResult<Option<InstrumentData>> {
        let Some(instrument) = ext_root.find(Local("Instrument")) else {
            return Ok(None);
        };

        let is_generic = instrument
            .attr("generic_instrument")
            .and_then(str_to_bool)
            .unwrap_or(false);

        // Shared fields
        let model = get_text(instrument, "Model").unwrap_or_default();
        let manufacturer = get_text(instrument, "Manufacturer").unwrap_or_default();
        let detector_type = get_text(instrument, "DetectorType").unwrap_or_default();
        let detector_material = get_text(instrument, "DetectorMaterial");
        let detector_shape = get_text(instrument, "DetectorShape");
        let remark = get_text(instrument, "Remark").unwrap_or_default();

        let dims = combine_dims(
            parse_array_opt(get_text(instrument, "DetectorDimensions").as_deref()),
            parse_array_opt(get_text(instrument, "DetectorDimensionsUncertainty").as_deref()),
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
        let name = get_text(instrument, "Name").unwrap_or_default();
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

    pub(super) fn parse_n42(
        root: &El,
        name: &str,
        meta_only: bool,
    ) -> XmlParserResult<ParsedData> {
        let mut data = ParsedData::new(name.to_string());

        data.instrument_id = get_descendant_text(root, "RadInstrumentIdentifier");
        data.instrument_model = get_descendant_text(root, "RadInstrumentModelName");
        data.instrument_class_code = get_descendant_text(root, "RadInstrumentClassCode");
        data.remark = get_descendant_text(root, "Remark");

        if let Some(ec) = root.find(Local("EnergyCalibration"))
            && let Some(text) = get_text(ec, "CoefficientValues")
        {
            let mut coeffs: Vec<f64> = text
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect();
            // INVARIANT: N42 `<CoefficientValues>` lists terms ascending
            // `[a0, a1, ...]`; reverse to descending `[a_n, ..., a0]` for
            // `Spectrum::apply_calibration`.
            coeffs.reverse();
            if !coeffs.is_empty() {
                data.calibration = Some(coeffs);
            }
        }

        for meas in root.find_all(Local("RadMeasurement")) {
            let code = get_text(meas, "MeasurementClassCode")
                .unwrap_or_default()
                .to_lowercase();
            let kind = if code.contains("foreground") {
                "fg"
            } else {
                "bg"
            };
            let Some(spec) = meas.child(Local("Spectrum")) else {
                continue;
            };

            let y = if meta_only {
                Array1::zeros(0)
            } else {
                let chan = spec.child(Local("ChannelData"));
                let mut parsed = chan
                    .and_then(non_empty_text)
                    .map(|t| parse_array(&t))
                    .unwrap_or_else(|| Array1::zeros(0));
                if chan.and_then(|n| n.attr("compressionCode")) == Some("CountedZeroes") {
                    parsed = decompress_counted_zeroes(&parsed);
                }
                parsed
            };

            let live = parse_iso8601_duration(get_text(spec, "LiveTimeDuration").as_deref());
            let real = parse_iso8601_duration(get_text(meas, "RealTimeDuration").as_deref());
            let sd = build_spectrum(
                y,
                live,
                real,
                None,
                safe_iso(get_text(meas, "StartDateTime").as_deref()),
                safe_iso(get_text(meas, "EndDateTime").as_deref()),
                Some(name.to_string()),
            );

            if kind == "fg" {
                data.foreground = Some(sd);
            } else {
                data.background = Some(sd);
            }
        }

        if let Some(lrc) = find_lrc_extension(root) {
            let (peaks, peak_data) = Self::parse_rois_v1(lrc);
            data.peaks = peaks;
            data.peak_data = peak_data;
            data.instrument = Self::parse_instrument(lrc)?;
        }

        Ok(data)
    }

    fn parse_rois_v1(ext_root: &El) -> (Vec<Roi>, Vec<Option<PeakExtras>>) {
        let mut peaks = Vec::new();
        let mut peak_data = Vec::new();

        for roi in ext_root.find_all(Local("Roi")) {
            let alias = roi.attr("alias").unwrap_or("").to_string();
            let spectrum = roi.attr("spectrum_ref").unwrap_or("").to_string();

            let cont = roi.child(Local("PeakContinuum"));
            let (region_counts, live_time, e_low, e_high) =
                cont.map_or((0.0, 0.0, 0.0, 0.0), |c| {
                    (
                        get_float(c, "RegionCounts"),
                        get_float(c, "LiveTime"),
                        get_float(c, "LowerEnergy"),
                        get_float(c, "UpperEnergy"),
                    )
                });

            let mut meta: Map<String, Value> = Map::new();
            if let Some(c) = cont {
                meta_from_attr(&mut meta, "merge", c.attr("merge"));
                meta_from_attr(&mut meta, "movable", c.attr("movable"));
                meta_from_attr(
                    &mut meta,
                    "background_subtracted",
                    c.attr("background_subtracted"),
                );
            }

            let Some(fit_node) = roi.child(Local("Fit")) else {
                continue;
            };
            let fit_type = non_empty_text(fit_node)
                .and_then(|t| t.parse::<FitType>().ok())
                .unwrap_or(FitType::None);
            let bkg_type = get_descendant_text(roi, "BackgroundType")
                .and_then(|t| t.parse::<BkgType>().ok())
                .unwrap_or(BkgType::None);
            let weighting = fit_node
                .attr("weighting")
                .and_then(|t| t.parse::<luracs_numerics::RoiWeighting>().ok())
                .unwrap_or_default();
            meta_from_attr(
                &mut meta,
                "chi2_weighted_err",
                fit_node.attr("chi2_weighted_err"),
            );

            // Peak fit results
            let (fit, extras) = roi.child(Local("Peak")).map_or_else(
                || (None, PeakExtras::default()),
                |peak| {
                    let params = parse_array_opt(get_text(peak, "FitParameters").as_deref());
                    let param_errs = parse_array_opt(get_text(peak, "FitParametersErr").as_deref());
                    let bkg_params =
                        parse_array_opt(get_text(peak, "BackgroundParameters").as_deref());
                    let centroid_pair = parse_pair_at(peak, "Centroid");
                    let sigma_pair = parse_pair_at(peak, "StandardDeviation");
                    let amp_pair = parse_pair_at(peak, "Amplitude");
                    let peak_area_pair = parse_pair_at(peak, "PeakArea");
                    let n_pair = parse_pair_at(peak, "NetCounts");
                    let b_pair = parse_pair_at(peak, "BkgCounts");
                    let g_pair = parse_pair_at(peak, "GrossCounts");

                    let fit = match (params, param_errs) {
                        (Some(p), Some(pe)) => luracs_numerics::PeakShape::from_raw_params(
                            fit_type,
                            p.as_slice().unwrap_or(&[]),
                            pe.as_slice().unwrap_or(&[]),
                        )
                        .map(|peak_shape| {
                            let (c0, s0) = match peak_shape {
                                luracs_numerics::PeakShape::Gaussian { center, sigma, .. }
                                | luracs_numerics::PeakShape::SkewedGaussian {
                                    center,
                                    sigma,
                                    ..
                                }
                                | luracs_numerics::PeakShape::Voigt { center, sigma, .. }
                                | luracs_numerics::PeakShape::CrystalBall { center, sigma, .. }
                                | luracs_numerics::PeakShape::Hypermet { center, sigma, .. } => {
                                    (center, sigma)
                                }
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
                        }),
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
            let emission = roi.child(Local("Nuclide")).and_then(parse_emission);

            let movable = roi
                .attr("movable")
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
}
