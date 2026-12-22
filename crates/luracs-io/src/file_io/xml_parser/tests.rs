mod prop_tests {
    use super::super::helpers::{decompress_counted_zeroes, parse_array, parse_iso8601_duration};
    use ndarray::Array1;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn prop_parse_iso8601_duration_round_trip(secs in 0_u32..1_000_000_u32) {
            let dur_str = format!("PT{secs}S");
            let parsed = parse_iso8601_duration(Some(&dur_str)).unwrap();
            prop_assert!((parsed - f64::from(secs)).abs() < 1e-9_f64);
        }

        #[test]
        fn prop_decompress_counted_zeroes_preserves_nonzero_sum(
            vals in prop::collection::vec(1_u32..1000_u32, 0..64)
        ) {
            // An array with no zeroes is returned identically by CountedZeroes decompression.
            let arr = Array1::from_iter(vals.iter().map(|&val| f64::from(val)));
            let out = decompress_counted_zeroes(&arr);
            prop_assert_eq!(out, arr);
        }

        #[test]
        fn prop_parse_array_parses_all_formatted_integers(
            vals in prop::collection::vec(0_u32..100_000_u32, 0..64)
        ) {
            let formatted = vals.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ");
            let arr = parse_array(&formatted);
            prop_assert_eq!(arr.len(), vals.len());
            for (idx, &val) in vals.iter().enumerate() {
                let item = arr.get(idx).copied().unwrap();
                prop_assert!((item - f64::from(val)).abs() < 1e-9_f64);
            }
        }
    }
}

use std::path::Path;

use luracs_domain::{
    Emission, GenericInstrument, Roi, Spectrum, SpectrumData, UniqueInstrument, cm, dimensionless,
};
use luracs_numerics::{BkgType, EfficiencySignature, Fit, FitType, Quantity, ResolutionSignature};
use ndarray::{Array1, Array2};
use serde_json::Map;

use super::helpers::decompress_counted_zeroes;
use super::{XmlParseError, XmlParser};
use crate::file_io::{N42Writer, WriteOptions};

fn build_roundtrip_instrument() -> UniqueInstrument {
    let now = luracs_domain::datetime::now();
    let generic = GenericInstrument {
        detector_dimensions_cm: Some(vec![Quantity::new(7.62_f64, 0.1_f64, cm())]),
        detector_material: Some("NaI(Tl)".to_owned()),
        detector_shape: Some("Cylindrical".to_owned()),
        detector_type: "Scintillator".to_owned(),
        int_efficiency_created: Some(now.clone()),
        int_efficiency_description: Some("test eff".to_owned()),
        int_efficiency_e_points: Some(vec![662.0_f64]),
        int_efficiency_eff_points: Some(vec![Quantity::new(0.5_f64, 0.02_f64, dimensionless())]),
        int_efficiency_fn: Some(EfficiencySignature::ExpAtten),
        int_efficiency_params: Some(vec![
            Quantity::new(1.0_f64, 0.05_f64, dimensionless()),
            Quantity::new(0.001_f64, 0.0001_f64, dimensionless()),
        ]),
        manufacturer: "Acme".to_owned(),
        model: "NaI-3x3".to_owned(),
        remark: "inst remark".to_owned(),
        resolution_created: Some(now.clone()),
        resolution_e_points: Some(vec![662.0_f64]),
        resolution_fn: Some(ResolutionSignature::KOverSqrtE),
        resolution_fwhm_points: Some(vec![Quantity::new(45.0_f64, 1.0_f64, dimensionless())]),
        resolution_params: Some(vec![70.0_f64]),
        response_matrix: Some(Array2::eye(2)),
        response_matrix_shape: Some([2, 2]),
    };
    let mut unique = UniqueInstrument::from_template("Det-Roundtrip", &generic);
    unique.calibration_poly_order = Some(1);
    unique.calibration_coefficients = Some(vec![2.0_f64, 10.0_f64]);
    unique.calibration_energy_points = Some(vec![10.0_f64, 12.0_f64]);
    unique.calibration_channel_points = Some(vec![0.0_f64, 1.0_f64]);
    unique.calibration_date = Some(now);
    unique
}

fn build_roundtrip_fit() -> Fit {
    Fit {
        b_err: 2.0_f64,
        bkg_counts: 4.0_f64,
        bkg_est_channels: 2,
        continuum: luracs_numerics::ContinuumShape::Stepped {
            center: 13.0_f64,
            linear_coeffs: [1.0_f64, 0.0_f64],
            sigma: 1.0_f64,
            step: 5.0_f64,
        },
        g_err: 5.0_f64,
        gross_counts: 30.0_f64,
        lower: 11.0_f64,
        n: 26.0_f64,
        n_err: 5.4_f64,
        peak: luracs_numerics::PeakShape::Gaussian {
            amplitude: 30.0_f64,
            amplitude_err: 2.0_f64,
            center: 13.0_f64,
            center_err: 0.1_f64,
            sigma: 1.0_f64,
            sigma_err: 0.2_f64,
        },
        peak_area: 26.0_f64,
        peak_area_err: 5.4_f64,
        quality: luracs_numerics::FitQuality::default(),
        region_lower: Some(10.0_f64),
        region_upper: Some(16.0_f64),
        upper: 15.0_f64,
    }
}

fn build_roundtrip_spectrum() -> Spectrum {
    let mut spec = Spectrum::new(4, "FullN42");
    spec.remark = "roundtrip test".to_owned();
    spec.instrument_model = Some("NaI".to_owned());
    spec.instrument_id = Some("SN-1".to_owned());
    spec.apply_calibration(vec![2.0_f64, 10.0_f64]);

    let now = luracs_domain::datetime::now();
    let make_sd = |counts: Vec<f64>| SpectrumData {
        avg_cps: Some(10.0_f64),
        avg_dose_rate: Some(0.12_f64),
        channels: 4,
        end_date: Some(now.clone()),
        instrument: None,
        live_time: 10.0_f64,
        real_time: Some(10.5_f64),
        spectrum_name: Some("fg".to_owned()),
        start_date: Some(now.clone()),
        total_counts: 100,
        y_axis: Array1::from_vec(counts),
    };
    spec.set_foreground(make_sd(vec![10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64]), None);
    spec.set_background(make_sd(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64]), None);
    spec.set_instrument(build_roundtrip_instrument());

    let fit = build_roundtrip_fit();
    let mut emission = Emission::annihilation();
    emission.parent_nuclide = Some(iridium::NuclideId::from_name("Cs-137").unwrap());
    spec.set_roi(Roi {
        alias: "Peak1".to_owned(),
        bkg_est_channels: 2,
        bkg_type: BkgType::Stepped,
        emission: Some(emission),
        fit: Some(fit),
        fit_type: FitType::Gaussian,
        live_time: 10.0_f64,
        merge: false,
        meta: Map::new(),
        movable: true,
        owner_spectrum: None,
        region_bound: (10.0_f64, 16.0_f64),
        roi_bound: (11.0_f64, 15.0_f64),
        roi_counts: 30.0_f64,
        spectrum: "FullN42".to_owned(),
        tag: "r1".to_owned(),
        weighting: luracs_numerics::RoiWeighting::PoissonCash,
    });
    spec
}

#[test]
fn n42_write_and_xml_parser_roundtrip() {
    let dir = std::env::temp_dir().join("luracs_test_n42_roundtrip");
    std::fs::create_dir_all(&dir).unwrap();
    let stem = dir.join("full_n42");
    let spec = build_roundtrip_spectrum();

    N42Writer::new(&spec, &stem, WriteOptions::default())
        .unwrap()
        .write_out()
        .unwrap();

    let xml_path = stem.with_extension("xml");
    let parser = XmlParser::open(&xml_path, false).unwrap();
    let rois = parser.get_rois();
    assert_eq!(rois.len(), 1);
    assert_eq!(parser.get_roi_data().len(), 1);
    let first_roi = rois.first().unwrap();
    assert_eq!(
        first_roi.weighting,
        luracs_numerics::RoiWeighting::PoissonCash
    );
    assert!(matches!(
        first_roi.fit.as_ref().unwrap().continuum,
        luracs_numerics::ContinuumShape::Stepped { step, .. } if (step - 5.0_f64).abs() < 1e-6_f64
    ));
    assert!(parser.get_instrument().is_some());
    assert!(parser.get_instrument_owned().is_some());
    let parsed = parser.get_spectrum().unwrap();
    assert_eq!(parsed.channels, 4);
    assert!(parsed.calibrated);
    assert!(parsed.background.is_some());
    assert!(parsed.get_instrument().is_some());
    let data = parser.into_data();
    assert_eq!(data.peaks.len(), 1);

    let meta_only = XmlParser::open(&xml_path, true).unwrap();
    assert_eq!(meta_only.get_header().name, "full_n42");

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn real_vendor_xml_and_counted_zeroes() {
    let dir = std::env::temp_dir().join(format!("luracs_test_vendor_real_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let raysid = XmlParser::open(
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/Raysid-GRF-Eu152.xml"
        )),
        false,
    )
    .unwrap();
    assert!(raysid.get_spectrum().is_some());
    let radiacode = XmlParser::open(
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/103-GRF-Eu152.xml"
        )),
        false,
    )
    .unwrap();
    assert!(radiacode.get_spectrum().is_some());
    let bad_xml = dir.join("unknown.xml");
    std::fs::write(&bad_xml, "<UnknownRoot/>").unwrap();
    assert!(matches!(
        XmlParser::open(&bad_xml, false),
        Err(XmlParseError::UnknownFormat(_))
    ));

    let decomp =
        decompress_counted_zeroes(&Array1::from_vec(vec![1.0_f64, 0.0_f64, 3.0_f64, 2.0_f64]));
    assert_eq!(
        decomp.as_slice().unwrap(),
        &[1.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 2.0_f64]
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn xml_parser_n42_2012_namespace() {
    let dir = std::env::temp_dir().join(format!("luracs_n42_2012_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let n42_path = dir.join("interspec_2012.n42");
    std::fs::write(
        &n42_path,
        r#"<?xml version="1.0" encoding="utf-8"?>
<RadInstrumentData xmlns="http://physics.nist.gov/N42/2012/N42">
  <RadInstrumentInformation id="Inst1">
    <RadInstrumentModelName>HPGe-40</RadInstrumentModelName>
  </RadInstrumentInformation>
  <EnergyCalibration id="Cal0">
    <CoefficientValues>10.0 0.5 0.0</CoefficientValues>
  </EnergyCalibration>
  <RadMeasurement id="Sample1">
    <MeasurementClassCode>Foreground</MeasurementClassCode>
    <RealTimeDuration>PT60S</RealTimeDuration>
    <Spectrum energyCalibrationReference="Cal0">
      <LiveTimeDuration>PT58S</LiveTimeDuration>
      <ChannelData>1 2 5 10 3</ChannelData>
    </Spectrum>
  </RadMeasurement>
  <RadMeasurement id="Sample2">
    <MeasurementClassCode>Background</MeasurementClassCode>
    <RealTimeDuration>PT60S</RealTimeDuration>
    <Spectrum energyCalibrationReference="Cal0">
      <LiveTimeDuration>PT59S</LiveTimeDuration>
      <ChannelData>1 1 1 1 1</ChannelData>
    </Spectrum>
  </RadMeasurement>
</RadInstrumentData>"#,
    )
    .unwrap();

    let parser = XmlParser::open(&n42_path, false).expect("open N42-2012 file");
    let spec = parser.get_spectrum().expect("parse N42-2012 spectrum");
    assert_eq!(spec.instrument_model.as_deref(), Some("HPGe-40"));
    assert_eq!(
        spec.get_foreground(false, false)
            .unwrap()
            .as_slice()
            .unwrap(),
        &[1.0_f64, 2.0_f64, 5.0_f64, 10.0_f64, 3.0_f64]
    );
    assert!(spec.background.is_some());
    assert!((spec.x_axis.first().copied().unwrap() - 10.0_f64).abs() < 1e-9_f64);
    assert!((spec.x_axis.get(4).copied().unwrap() - 12.0_f64).abs() < 1e-9_f64);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn xml_parser_sanitizes_undeclared_n42_prefix_in_report() {
    let dir = std::env::temp_dir().join(format!("luracs_undeclared_n42_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let xml_path = dir.join("legacy_report.xml");
    std::fs::write(
        &xml_path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<RadInstrumentData xmlns="http://physics.nist.gov/N42/2011/N42" xmlns:LRC="https://example.com/n42/extensions">
  <RadInstrumentInformation>
    <RadInstrumentIdentifier>MockClient</RadInstrumentIdentifier>
    <RadInstrumentModelName>Unknown</RadInstrumentModelName>
  </RadInstrumentInformation>
  <RadMeasurement id="fg">
    <MeasurementClassCode>foreground</MeasurementClassCode>
    <Spectrum id="fg">
      <LiveTimeDuration>PT10S</LiveTimeDuration>
      <ChannelData compressionCode="None">1 2 3 4</ChannelData>
    </Spectrum>
  </RadMeasurement>
  <LRC:LuRaCs version="1">
    <MeasurementReport>
      <n42:Date>2026-12-13T12:30:34+01:00</n42:Date>
    </MeasurementReport>
  </LRC:LuRaCs>
</RadInstrumentData>"#,
    )
    .unwrap();

    let parser =
        XmlParser::open(&xml_path, false).expect("open legacy report with undeclared n42:");
    let spec = parser.get_spectrum().expect("parse foreground spectrum");
    assert_eq!(spec.channels, 4);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn xml_parser_raysid_and_radiacode_with_background() {
    let dir = std::env::temp_dir().join(format!("luracs_vendor_xml_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // Raysid with foreground, background, calibration boundaries, and DHS:Raysid dose rate
    let raysid_path = dir.join("raysid.xml");
    std::fs::write(
        &raysid_path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<RadInstrumentData xmlns="http://physics.nist.gov/N42/2011/N42" xmlns:DHS="http://dhs.gov/N42">
  <RadInstrumentInformation id="Raysid">
    <RadInstrumentModelName>Raysid-5</RadInstrumentModelName>
    <RadInstrumentClassCode>Personal Radiation Detector</RadInstrumentClassCode>
  </RadInstrumentInformation>
  <EnergyCalibration>
    <EnergyBoundaryValues>0 10 20 30 40 50</EnergyBoundaryValues>
  </EnergyCalibration>
  <DHS:Raysid><AverageDoseRate>0.12</AverageDoseRate></DHS:Raysid>
  <RadMeasurement>
    <MeasurementClassCode>Foreground</MeasurementClassCode>
    <RealTimeDuration>PT10S</RealTimeDuration>
    <Spectrum id="fg_spec">
      <LiveTimeDuration>PT9S</LiveTimeDuration>
      <ChannelData>1 2 3 4 5</ChannelData>
    </Spectrum>
  </RadMeasurement>
  <RadMeasurement>
    <MeasurementClassCode>Background</MeasurementClassCode>
    <RealTimeDuration>PT20S</RealTimeDuration>
    <Spectrum id="bg_spec">
      <LiveTimeDuration>PT18S</LiveTimeDuration>
      <ChannelData>1 1 1 1 1</ChannelData>
    </Spectrum>
  </RadMeasurement>
  <RadMeasurement>
    <MeasurementClassCode>Foreground</MeasurementClassCode>
  </RadMeasurement>
</RadInstrumentData>"#,
    )
    .unwrap();

    let rs_parser = XmlParser::open(&raysid_path, false).expect("open Raysid XML");
    let rs_spec = rs_parser.get_spectrum().expect("Raysid spectrum");
    assert_eq!(rs_spec.instrument_model.as_deref(), Some("Raysid-5"));
    assert_eq!(rs_spec.instrument_id.as_deref(), Some("Raysid"));
    assert!(rs_spec.calibrated);
    assert!(rs_spec.background.is_some());

    // RadiaCode with both EnergySpectrum and BackgroundEnergySpectrum + EnergyCalibration
    let rc_path = dir.join("radiacode.xml");
    std::fs::write(
        &rc_path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ResultDataFile>
  <ResultDataList>
    <ResultData>
      <DeviceConfigReference><Name>RadiaCode-103</Name></DeviceConfigReference>
      <SerialNumber>RC-103-0001</SerialNumber>
      <SpectrumName>RC Test</SpectrumName>
      <StartTime>2026-01-01T10:00:00Z</StartTime>
      <EndTime>2026-01-01T10:01:00Z</EndTime>
      <EnergySpectrum>
        <EnergyCalibration>
          <Coefficients>
            <Coefficient>0.0</Coefficient>
            <Coefficient>2.5</Coefficient>
            <Coefficient>0.001</Coefficient>
          </Coefficients>
        </EnergyCalibration>
        <LiveTime>55.0</LiveTime>
        <MeasurementTime>60.0</MeasurementTime>
        <Spectrum>
          <DataPoint>10</DataPoint>
          <DataPoint>20</DataPoint>
          <DataPoint>30</DataPoint>
        </Spectrum>
      </EnergySpectrum>
      <BackgroundEnergySpectrum>
        <LiveTime>100.0</LiveTime>
        <MeasurementTime>105.0</MeasurementTime>
        <Spectrum>
          <DataPoint>1</DataPoint>
          <DataPoint>2</DataPoint>
          <DataPoint>3</DataPoint>
        </Spectrum>
      </BackgroundEnergySpectrum>
    </ResultData>
  </ResultDataList>
</ResultDataFile>"#,
    )
    .unwrap();

    let rc_parser = XmlParser::open(&rc_path, false).expect("open RadiaCode XML");
    let rc_spec = rc_parser.get_spectrum().expect("RadiaCode spectrum");
    assert_eq!(rc_spec.instrument_model.as_deref(), Some("RadiaCode-103"));
    assert_eq!(rc_spec.instrument_id.as_deref(), Some("RC-103-0001"));
    assert!(rc_spec.calibrated);
    assert_eq!(rc_spec.channels, 3);
    assert!(rc_spec.background.is_some());

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn xml_helpers_edge_cases() {
    use super::helpers::{
        build_spectrum, combine_quantity_pairs, is_annihilation_origin, meta_from_attr,
        parse_array_opt, parse_iso8601_duration, str_to_bool,
    };
    assert!(parse_array_opt(Some("   ")).is_none());
    assert!(parse_iso8601_duration(Some("invalid")).is_none());
    assert_eq!(str_to_bool("maybe"), None);
    assert!(is_annihilation_origin("Annih."));
    assert!(is_annihilation_origin("annihilation"));
    assert!(!is_annihilation_origin("gamma"));
    let sd = build_spectrum(
        Array1::from_vec(vec![1.0_f64, 2.0_f64]),
        Some(0.0_f64),
        None,
        None,
        None,
        None,
        None,
    );
    assert!(sd.avg_cps.is_none());

    let mut meta = Map::new();
    meta_from_attr(&mut meta, "flag", Some("true"));
    meta_from_attr(&mut meta, "label", Some("custom"));
    assert_eq!(meta.get("flag"), Some(&serde_json::Value::Bool(true)));
    assert_eq!(
        meta.get("label"),
        Some(&serde_json::Value::String("custom".to_owned()))
    );

    let quantities = combine_quantity_pairs(
        Some(Array1::from_vec(vec![1.0_f64, 2.0_f64])),
        None,
        luracs_domain::kev,
    )
    .unwrap();
    assert_eq!(quantities.len(), 2);
    assert_eq!(quantities.first().unwrap().value.std_dev(), 0.0_f64);
}
