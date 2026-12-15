use super::helpers::decompress_counted_zeroes;
use super::*;
use crate::file_io::{N42Writer, WriteOptions};
use luracs_domain::{Emission, cm, dimensionless};
use luracs_numerics::Quantity;
use luracs_numerics::{BkgType, EfficiencySignature, Fit, FitType, ResolutionSignature};
use ndarray::Array1;
use ndarray::Array2;
use serde_json::Map;

#[test]
fn test_n42_write_and_xml_parser_roundtrip() {
    let dir = std::env::temp_dir().join("luracs_test_n42_roundtrip");
    std::fs::create_dir_all(&dir).unwrap();
    let stem = dir.join("full_n42");

    let mut spec = Spectrum::new(4, "FullN42");
    spec.remark = "roundtrip test".to_string();
    spec.instrument_model = Some("NaI".to_string());
    spec.instrument_id = Some("SN-1".to_string());
    spec.apply_calibration(vec![2.0, 10.0]);

    let now = luracs_domain::datetime::now();
    let make_sd = |counts: Vec<f64>| SpectrumData {
        y_axis: Array1::from_vec(counts),
        channels: 4,
        total_counts: 100,
        live_time: 10.0,
        real_time: Some(10.5),
        avg_dose_rate: Some(0.12),
        avg_cps: Some(10.0),
        start_date: Some(now.clone()),
        end_date: Some(now.clone()),
        spectrum_name: Some("fg".to_string()),
        instrument: None,
    };
    spec.set_foreground(make_sd(vec![10.0, 20.0, 30.0, 40.0]), None);
    spec.set_background(make_sd(vec![1.0, 2.0, 3.0, 4.0]), None);

    let generic = GenericInstrument {
        model: "NaI-3x3".to_string(),
        manufacturer: "Acme".to_string(),
        detector_type: "Scintillator".to_string(),
        detector_material: Some("NaI(Tl)".to_string()),
        detector_shape: Some("Cylindrical".to_string()),
        detector_dimensions_cm: Some(vec![Quantity::new(7.62, 0.1, cm())]),
        resolution_fn: Some(ResolutionSignature::KOverSqrtE),
        resolution_params: Some(vec![70.0]),
        resolution_e_points: Some(vec![662.0]),
        resolution_fwhm_points: Some(vec![Quantity::new(45.0, 1.0, dimensionless())]),
        resolution_created: Some(now.clone()),
        int_efficiency_fn: Some(EfficiencySignature::ExpAtten),
        int_efficiency_params: Some(vec![
            Quantity::new(1.0, 0.05, dimensionless()),
            Quantity::new(0.001, 0.0001, dimensionless()),
        ]),
        int_efficiency_e_points: Some(vec![662.0]),
        int_efficiency_eff_points: Some(vec![Quantity::new(0.5, 0.02, dimensionless())]),
        int_efficiency_created: Some(now.clone()),
        int_efficiency_description: Some("test eff".to_string()),
        response_matrix: Some(Array2::eye(2)),
        response_matrix_shape: Some([2, 2]),
        remark: "inst remark".to_string(),
    };
    let mut unique = UniqueInstrument::from_template("Det-Roundtrip", &generic);
    unique.calibration_poly_order = Some(1);
    unique.calibration_coefficients = Some(vec![2.0, 10.0]);
    unique.calibration_energy_points = Some(vec![10.0, 12.0]);
    unique.calibration_channel_points = Some(vec![0.0, 1.0]);
    unique.calibration_date = Some(now.clone());
    spec.set_instrument(unique);

    let fit = Fit {
        region_lower: Some(10.0),
        region_upper: Some(16.0),
        lower: 11.0,
        upper: 15.0,
        peak: luracs_numerics::PeakShape::Gaussian {
            amplitude: 30.0,
            amplitude_err: 2.0,
            center: 13.0,
            center_err: 0.1,
            sigma: 1.0,
            sigma_err: 0.2,
        },
        continuum: luracs_numerics::ContinuumShape::Stepped {
            linear_coeffs: [1.0, 0.0],
            step: 5.0,
            center: 13.0,
            sigma: 1.0,
        },
        quality: luracs_numerics::FitQuality::default(),
        bkg_est_channels: 2,
        g: 30.0,
        b: 4.0,
        n: 26.0,
        peak_area: 26.0,
        g_err: 5.0,
        b_err: 2.0,
        n_err: 5.4,
        peak_area_err: 5.4,
    };
    let mut em = Emission::annihilation();
    em.parent_nuclide = Some(iridium::NuclideId::from_name("Cs-137").unwrap());
    spec.set_roi(Roi {
        tag: "r1".to_string(),
        alias: "Peak1".to_string(),
        spectrum: "FullN42".to_string(),
        roi_bound: (11.0, 15.0),
        region_bound: (10.0, 16.0),
        fit_type: FitType::Gaussian,
        bkg_type: BkgType::Stepped,
        bkg_est_channels: 2,
        fit: Some(fit),
        roi_counts: 30.0,
        live_time: 10.0,
        emission: Some(em),
        meta: Map::new(),
        merge: false,
        movable: true,
        weighting: luracs_numerics::RoiWeighting::PoissonCash,
        owner_spectrum: None,
    });

    N42Writer::new(&spec, &stem, WriteOptions::default())
        .unwrap()
        .write_out()
        .unwrap();

    let xml_path = stem.with_extension("xml");
    let parser = XmlParser::open(&xml_path, false).unwrap();
    assert_eq!(parser.get_rois().len(), 1);
    assert_eq!(parser.get_roi_data().len(), 1);
    assert_eq!(
        parser.get_rois()[0].weighting,
        luracs_numerics::RoiWeighting::PoissonCash
    );
    assert!(matches!(
        parser.get_rois()[0].fit.as_ref().unwrap().continuum,
        luracs_numerics::ContinuumShape::Stepped { step, .. } if (step - 5.0).abs() < 1e-6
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

    // Real Raysid & RadiaCode XML fixtures + unknown root error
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

    // Counted-zeroes decompression
    let decomp = decompress_counted_zeroes(&Array1::from_vec(vec![1.0, 0.0, 3.0, 2.0]));
    assert_eq!(decomp.as_slice().unwrap(), &[1.0, 0.0, 0.0, 0.0, 2.0]);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_xml_parser_n42_2012_namespace() {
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
        &[1.0, 2.0, 5.0, 10.0, 3.0]
    );
    assert!(spec.background.is_some());
    assert!((spec.x_axis[0] - 10.0).abs() < 1e-9);
    assert!((spec.x_axis[4] - 12.0).abs() < 1e-9);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_xml_parser_sanitizes_undeclared_n42_prefix_in_report() {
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
