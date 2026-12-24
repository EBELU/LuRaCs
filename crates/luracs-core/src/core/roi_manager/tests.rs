use std::collections::HashMap;

use luracs_domain::{Color, Emission, Roi, Spectrum, SpectrumData};
use luracs_numerics::{BkgType, Fit, FitType, PeakShape, RoiWeighting};
use ndarray::Array1;
use serde_json::Map;

use crate::core::events::{AppCommand, NewRoi, RoiManagerEvent};

use super::curves::{MAX_ROI_CURVE_SEGMENTS, MIN_ROI_CURVE_SEGMENTS, build_roi_curve_grid};
use super::{RoiManager, RoiSettingsPatch};

/// Fit `bounds` as one merged group and return `(bound, fit)` sorted by bound.
fn fit_group(spec: Spectrum, bounds: &[(f64, f64)]) -> Vec<((f64, f64), Option<Fit>)> {
    let name = spec.name.clone();
    let mut spectra = HashMap::from([(name.clone(), spec)]);
    let mut mgr = RoiManager::new();
    let specs: Vec<NewRoi> = bounds.iter().map(|&(lo, hi)| NewRoi::new(lo, hi)).collect();
    let tags = mgr.add_and_fit_rois(specs, &mut spectra, true);
    assert_eq!(
        mgr.groupings().len(),
        1,
        "fixture ROIs must form a single group"
    );
    let mut out: Vec<((f64, f64), Option<Fit>)> = tags
        .iter()
        .map(|tag| {
            let roi = spectra
                .get(&name)
                .and_then(|spec_ref| spec_ref.rois.get(tag))
                .unwrap();
            (roi.roi_bound, roi.fit.clone())
        })
        .collect();
    out.sort_by(|lhs, rhs| lhs.0.0.total_cmp(&rhs.0.0));
    out
}

fn make_gaussian_spectrum(name: &str) -> Spectrum {
    let mut spec = Spectrum::new(100, name.to_owned());
    let y_vals: Array1<f64> = (0_u32..100)
        .map(|idx| {
            let diff = f64::from(idx) - 50.0_f64;
            300.0_f64.mul_add((-0.5_f64 * diff * diff / 9.0_f64).exp(), 10.0_f64)
        })
        .collect();
    let fg = SpectrumData {
        y_axis: y_vals,
        channels: 100,
        total_counts: 1000,
        live_time: 10.0_f64,
        real_time: Some(12.0_f64),
        avg_dose_rate: None,
        avg_cps: None,
        start_date: None,
        end_date: None,
        spectrum_name: None,
        instrument: None,
    };
    spec.set_foreground(fg, None);
    spec
}

fn make_multiplet_spectrum() -> Spectrum {
    let mut spec = Spectrum::new(120, "multi".to_owned());
    let y_vals: Array1<f64> = (0_u32..120)
        .map(|idx| {
            let x_val = f64::from(idx);
            let bkg = 0.08_f64.mul_add(-x_val, 25.0_f64);
            let p1 = 350.0_f64 * (-0.5_f64 * ((x_val - 22.0_f64) / 2.2_f64).powi(2)).exp();
            let p2a = 420.0_f64 * (-0.5_f64 * ((x_val - 54.0_f64) / 2.0_f64).powi(2)).exp();
            let p2b = 260.0_f64 * (-0.5_f64 * ((x_val - 60.0_f64) / 2.0_f64).powi(2)).exp();
            let p3 = 290.0_f64 * (-0.5_f64 * ((x_val - 95.0_f64) / 2.5_f64).powi(2)).exp();
            bkg + p1 + p2a + p2b + p3
        })
        .collect();
    spec.set_foreground(
        SpectrumData {
            y_axis: y_vals,
            channels: 120,
            total_counts: 10_000,
            live_time: 30.0_f64,
            real_time: Some(30.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    spec
}

fn spectrum_from(name: &str, x_vals: Vec<f64>, y_vals: Vec<f64>, live_time: f64) -> Spectrum {
    let channels = y_vals.len();
    let mut spec = Spectrum::new(channels, name.to_owned());
    spec.x_axis = Array1::from(x_vals);
    spec.set_foreground(
        SpectrumData {
            y_axis: Array1::from(y_vals),
            channels,
            total_counts: 0,
            live_time,
            real_time: Some(live_time),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    spec
}

fn assert_roi_maps_match(rois_seq: &HashMap<String, Roi>, rois_batch: &HashMap<String, Roi>) {
    assert_eq!(rois_batch.len(), 4);
    assert_eq!(rois_batch.len(), rois_seq.len());

    let mut seq_tags: Vec<&String> = rois_seq.keys().collect();
    seq_tags.sort();
    for tag in seq_tags {
        let r_seq = rois_seq.get(tag).expect("sequential spectrum missing tag");
        let r_bat = rois_batch.get(tag).expect("batch spectrum missing ROI tag");
        assert_eq!(r_bat.roi_bound, r_seq.roi_bound);
        assert_eq!(r_bat.region_bound, r_seq.region_bound);
        assert!((r_bat.roi_counts - r_seq.roi_counts).abs() < 1e-12_f64);
        let f_seq = r_seq.fit.as_ref().expect("sequential ROI should be fitted");
        let f_bat = r_bat.fit.as_ref().expect("batch ROI should be fitted");
        assert!((f_bat.amplitude() - f_seq.amplitude()).abs() < 1e-10_f64);
        assert!((f_bat.mu() - f_seq.mu()).abs() < 1e-10_f64);
        assert!((f_bat.sigma() - f_seq.sigma()).abs() < 1e-10_f64);
        assert!((f_bat.peak_area - f_seq.peak_area).abs() < 1e-10_f64);
        assert!((f_bat.peak_area_err - f_seq.peak_area_err).abs() < 1e-10_f64);
    }
}

#[test]
fn batch_add_and_fit_rois_matches_sequential_singletons_and_multiplets() {
    let s_base = make_multiplet_spectrum();
    let specs = vec![
        NewRoi::new(14.0_f64, 30.0_f64),
        NewRoi::new(46.0_f64, 58.0_f64), // overlaps next ROI at valley ~57 -> grouped 2-Gaussian fit
        NewRoi::new(57.0_f64, 68.0_f64),
        NewRoi::new(86.0_f64, 104.0_f64),
    ];

    // 1. Sequential AddAndFitRoi
    let mut mgr_seq = RoiManager::new();
    let mut spectra_seq = HashMap::from([("multi".to_owned(), s_base.clone())]);
    for spec in &specs {
        mgr_seq.handle_command(
            &AppCommand::AddAndFitRoi(Box::new(spec.clone())),
            &mut spectra_seq,
            true,
        );
    }

    // 2. Single-pass Batch AddAndFitRois
    let mut mgr_batch = RoiManager::new();
    let mut spectra_batch = HashMap::from([("multi".to_owned(), s_base)]);
    mgr_batch.handle_command(&AppCommand::AddAndFitRois(specs), &mut spectra_batch, true);

    // Empty batch is a clean no-op
    assert_eq!(
        mgr_batch
            .add_and_fit_rois(std::iter::empty(), &mut spectra_batch, true)
            .len(),
        0
    );

    assert_eq!(mgr_batch.registry().len(), 4);
    assert_eq!(
        mgr_batch.groupings().len(),
        3,
        "expected 2 singletons + 1 doublet group"
    );
    assert_eq!(mgr_batch.groupings(), mgr_seq.groupings());

    let rois_seq = &spectra_seq.get("multi").expect("missing multi seq").rois;
    let rois_batch = &spectra_batch
        .get("multi")
        .expect("missing multi batch")
        .rois;
    assert_roi_maps_match(rois_seq, rois_batch);

    // Verify Created events were emitted once per added ROI in batch
    let created_tags: Vec<String> = mgr_batch
        .drain_events()
        .into_iter()
        .filter_map(|ev| {
            if let RoiManagerEvent::Created { tag } = ev {
                Some(tag)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(created_tags, vec!["ROI_0", "ROI_1", "ROI_2", "ROI_3"]);
}

#[test]
fn evaluate_roi_group_curves_decouples_sampling_from_bin_size() {
    // Coarse 12-bin spectrum where the ROI spans only ~6 bins.
    let x_axis: Array1<f64> = (0_u32..12)
        .map(|idx| f64::mul_add(f64::from(idx), 10.0_f64, 50.0_f64))
        .collect();
    let y_axis: Array1<f64> = x_axis
        .iter()
        .map(|&x_val| {
            400.0_f64.mul_add(
                (-0.5_f64 * ((x_val - 100.0_f64) / 8.0_f64).powi(2)).exp(),
                20.0_f64,
            )
        })
        .collect();
    let mut spec = Spectrum::new(12, "coarse");
    spec.x_axis = x_axis;
    spec.set_foreground(
        SpectrumData {
            y_axis,
            channels: 12,
            total_counts: 1_000,
            live_time: 10.0_f64,
            real_time: Some(10.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );

    let mut mgr = RoiManager::new();
    let mut roi = NewRoi::new(70.0_f64, 130.0_f64);
    roi.fit_type = FitType::Gaussian;
    roi.bkg_type = BkgType::Linear;
    let mut spectra = HashMap::from([("coarse".to_owned(), spec)]);
    mgr.handle_command(&AppCommand::AddAndFitRoi(Box::new(roi)), &mut spectra, true);

    let curves = mgr.evaluate_roi_group_curves(
        spectra.get("coarse").expect("missing coarse"),
        None,
        false,
    );
    assert_eq!(curves.len(), 1);
    let curve = curves.first().unwrap();
    // Decoupled from the ~6 spectrum bins inside [70, 130]
    assert!(
        curve.x.len() > MIN_ROI_CURVE_SEGMENTS,
        "expected smooth oversampled curve (>= {} pts), got {}",
        MIN_ROI_CURVE_SEGMENTS + 1,
        curve.x.len()
    );
    assert_eq!(curve.x.len(), curve.total_y.len());
    assert_eq!(curve.x.first().copied(), Some(curve.x_min));
    assert_eq!(curve.x.last().copied(), Some(curve.x_max));
    assert!(curve.total_y.iter().all(|val| val.is_finite()));
    let cont = curve
        .continuum_y
        .as_ref()
        .expect("linear continuum expected");
    assert_eq!(cont.len(), curve.x.len());

    // Narrow peak inside a wide ROI gets adaptively more segments (capped at MAX)
    let narrow_grid = build_roi_curve_grid(
        0.0_f64,
        200.0_f64,
        &[PeakShape::Gaussian {
            amplitude: 100.0_f64,
            amplitude_err: 1.0_f64,
            center: 100.0_f64,
            center_err: 0.1_f64,
            sigma: 2.0_f64,
            sigma_err: 0.1_f64,
        }],
    );
    assert_eq!(narrow_grid.len(), MAX_ROI_CURVE_SEGMENTS + 1);
}

#[test]
fn failed_multiplet_group_degrades_to_independent_fits() {
    // Real DetX_Th_Cyklotron.xml channels 553..614 (101.5..112.5 keV). A spurious
    // 3-ROI split [103.0,105.5]/[105.4,107.4]/[107.2,111.2] makes both the
    // joint and the bounded shared-width group fits fail; previously all three
    // ROIs (including the real Th K-beta2 line at 108.8 keV) came back unfitted.
    let y_vals: Vec<f64> = vec![
        1281.0_f64, 1295.0_f64, 1282.0_f64, 1270.0_f64, 1275.0_f64, 1320.0_f64, 1274.0_f64,
        1337.0_f64, 1291.0_f64, 1311.0_f64, 1289.0_f64, 1341.0_f64, 1413.0_f64, 1393.0_f64,
        1498.0_f64, 1661.0_f64, 1782.0_f64, 1979.0_f64, 2005.0_f64, 2301.0_f64, 2356.0_f64,
        2518.0_f64, 2434.0_f64, 2419.0_f64, 2306.0_f64, 2064.0_f64, 1871.0_f64, 1733.0_f64,
        1573.0_f64, 1466.0_f64, 1353.0_f64, 1390.0_f64, 1374.0_f64, 1389.0_f64, 1488.0_f64,
        1422.0_f64, 1465.0_f64, 1673.0_f64, 1611.0_f64, 1660.0_f64, 1641.0_f64, 1634.0_f64,
        1581.0_f64, 1547.0_f64, 1462.0_f64, 1404.0_f64, 1343.0_f64, 1382.0_f64, 1323.0_f64,
        1275.0_f64, 1275.0_f64, 1184.0_f64, 1228.0_f64, 1198.0_f64, 1212.0_f64, 1196.0_f64,
        1228.0_f64, 1226.0_f64, 1218.0_f64, 1210.0_f64, 1250.0_f64,
    ];
    let dx = 0.182_981_f64;
    let x_vals: Vec<f64> = (0..y_vals.len())
        .map(|idx| {
            f64::from(u32::try_from(idx).unwrap_or(u32::MAX)).mul_add(dx, 101.510_836_f64)
        })
        .collect();
    let detx = spectrum_from("detx", x_vals, y_vals, 2638.82_f64);
    let results = fit_group(
        detx,
        &[
            (103.0_f64, 105.5_f64),
            (105.4_f64, 107.4_f64),
            (107.2_f64, 111.2_f64),
        ],
    );

    let kb2 = results
        .get(2)
        .and_then(|item| item.1.as_ref())
        .expect("real 108.8 keV line must still be fitted");
    assert!((kb2.mu() - 108.85_f64).abs() < 0.3_f64, "mu = {}", kb2.mu());
    for (bound, fit) in &results {
        if let Some(fit_val) = fit {
            assert!(
                fit_val.sigma() >= 0.6_f64 * dx,
                "{bound:?}: sub-bin sigma {}",
                fit_val.sigma()
            );
            assert!(fit_val.mu() >= bound.0 - 1.0_f64 && fit_val.mu() <= bound.1 + 1.0_f64);
            assert!(fit_val.peak_area.is_finite() && fit_val.peak_area_err.is_finite());
        }
    }

    // Three narrow HPGe peaks (sigma = 3 ch) spaced 4 ch (unresolvable) and 17 ch.
    let x3: Vec<f64> = (0_u32..120).map(f64::from).collect();
    let y3: Vec<f64> = x3
        .iter()
        .map(|&ch| {
            let gauss =
                |mu: f64, amp: f64| amp * (-0.5_f64 * ((ch - mu) / 3.0_f64).powi(2)).exp();
            40.0_f64
                + gauss(50.0_f64, 900.0_f64)
                + gauss(54.0_f64, 600.0_f64)
                + gauss(71.0_f64, 700.0_f64)
        })
        .collect();
    let hp = spectrum_from("hpge3", x3, y3, 600.0_f64);
    let results3 = fit_group(
        hp,
        &[
            (40.0_f64, 52.5_f64),
            (52.0_f64, 61.5_f64),
            (61.0_f64, 82.0_f64),
        ],
    );
    assert!(
        results3.iter().filter(|(_, fit)| fit.is_some()).count() >= 2,
        "group must not be dropped wholesale: {results3:?}"
    );
    let resolved = results3
        .get(2)
        .and_then(|item| item.1.as_ref())
        .expect("resolvable 71-ch peak must be fitted");
    assert!(
        (resolved.mu() - 71.0_f64).abs() < 1.0_f64,
        "mu = {}",
        resolved.mu()
    );
    for (bound, fit) in &results3 {
        if let Some(fit_val) = fit {
            assert!(
                fit_val.sigma() >= 0.6_f64 && fit_val.sigma() < 10.0_f64,
                "{bound:?}: sigma {}",
                fit_val.sigma()
            );
        }
    }
}

#[test]
fn roi_manager_crud_and_paste() {
    let mut mgr = RoiManager::default();
    let mut spectra = HashMap::new();
    spectra.insert("s1".to_owned(), make_gaussian_spectrum("s1"));

    mgr.set_cps(true);
    assert!(mgr.spectrum_is_cps());
    mgr.set_bkg_sub(true);
    assert!(mgr.spectrum_is_bkg_sub());

    let mut spec = NewRoi::new(40.0_f64, 60.0_f64);
    spec.alias = Some("Peak50".into());
    let tag0 = mgr.add_roi(spec);
    assert!(mgr.get_roi(&tag0).is_some());
    assert_eq!(mgr.registry().len(), 1);

    mgr.select_roi(&tag0);
    assert_eq!(mgr.selected_roi(), Some(tag0.as_str()));
    assert_eq!(mgr.get_roi_color(&tag0), mgr.get_roi_color(&tag0));
    mgr.clear_selection();
    assert!(mgr.selected_roi().is_none());

    // Copy selected ROI width and paste centered at mouse X without width blowup
    mgr.select_roi(&tag0);
    let pasted1 = mgr.paste_roi_at(200.0_f64, None, 20.0_f64).unwrap();
    assert_eq!(mgr.selected_roi(), Some(pasted1.as_str()));
    assert_eq!(
        mgr.get_roi(&pasted1).unwrap().roi_bound,
        (190.0_f64, 210.0_f64)
    );
    // Repeated copy-paste preserves exact width (20.0)
    let pasted2 = mgr.paste_roi_at(3.0_f64, None, 20.0_f64).unwrap();
    assert_eq!(
        mgr.get_roi(&pasted2).unwrap().roi_bound,
        (0.0_f64, 20.0_f64)
    );

    // Overlapping ROI forms a group
    let tag1 = mgr.add_roi(NewRoi::new(45.0_f64, 65.0_f64));
    assert_ne!(mgr.groupings().len(), 0);

    mgr.update_roi_bounds(&mut spectra, &tag0, (41.0_f64, 59.0_f64), false);
    mgr.set_roi_bound_raw(&tag0, (59.0_f64, 41.0_f64));
    assert_eq!(mgr.get_roi(&tag0).unwrap().roi_bound, (41.0_f64, 59.0_f64));
    assert!(mgr.get_roi(&tag1).is_some());
}

#[test]
fn roi_manager_edge_branches_and_disjoint_groups() {
    let mut mgr = RoiManager::new();
    let mut spectra = HashMap::new();

    // Missing ROI / spectrum early-return paths
    assert_eq!(mgr.get_roi_color("missing"), Color::TRANSPARENT);
    mgr.remove_roi(&mut spectra, "missing", true, false);
    mgr.update_roi_settings(&mut spectra, "missing", RoiSettingsPatch::default(), false);
    mgr.set_roi_emission(&mut spectra, "missing", None, false);
    mgr.set_roi_bound_raw("missing", (1.0_f64, 2.0_f64));
    mgr.on_roi_change(&mut spectra, "missing", false, false);
    mgr.refit_roi(&mut spectra, None, None, false);

    // Non-Gaussian color and disjoint group splitting
    let mut none_spec = NewRoi::new(10.0_f64, 20.0_f64);
    none_spec.fit_type = FitType::None;
    let t_none = mgr.add_roi(none_spec);
    assert_ne!(mgr.get_roi_color(&t_none), Color::TRANSPARENT);

    let t_far = mgr.add_roi(NewRoi::new(70.0_f64, 80.0_f64));
    let groups = mgr.calculate_roi_groups();
    assert_eq!(groups.len(), 2);

    // Spectrum with live_time = 0.0 exercises real_time fallback in effective_live_time
    let mut spec_rt = make_gaussian_spectrum("s_rt");
    if let Some(fg) = spec_rt.foreground.as_mut() {
        fg.live_time = 0.0_f64;
    }
    spectra.insert("s_rt".to_owned(), spec_rt);

    // Flat-zero spectrum exercises non-converged / error fit path
    let mut s_flat = Spectrum::new(100, "s_flat".to_owned());
    s_flat.set_foreground(
        SpectrumData {
            y_axis: Array1::zeros(100),
            channels: 100,
            total_counts: 0,
            live_time: 10.0_f64,
            real_time: None,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    spectra.insert("s_flat".to_owned(), s_flat);

    // update_roi(None, None) & refit_roi(Some, Some)
    mgr.update_roi(&mut spectra, None, None, false);
    mgr.refit_roi(&mut spectra, Some("s_rt"), Some(&t_far), false);
    mgr.on_roi_change(&mut spectra, &t_far, false, false);
}

#[test]
fn roi_manager_settings_fitting_and_events() {
    let mut mgr = RoiManager::default();
    let mut spectra = HashMap::from([("s1".to_owned(), make_gaussian_spectrum("s1"))]);
    let tag0 = mgr.add_roi(NewRoi::new(41.0_f64, 59.0_f64));
    let tag1 = mgr.add_roi(NewRoi::new(45.0_f64, 65.0_f64));

    mgr.update_roi_settings(
        &mut spectra,
        &tag0,
        RoiSettingsPatch {
            alias: Some("Renamed".into()),
            fit_type: Some(FitType::None),
            bkg_type: Some(BkgType::None),
            bkg_est_channels: Some(2),
            merge: Some(false),
            movable: Some(false),
            weighting: Some(RoiWeighting::PoissonSigma),
        },
        false,
    );
    mgr.set_roi_emission(&mut spectra, &tag0, Some(Emission::annihilation()), false);
    assert!(mgr.set_owner_spectrum(&tag0, Some("s1".into())));
    assert!(!mgr.set_owner_spectrum("missing", None));
    mgr.rename_owner_spectrum("s1", "s2");
    assert_eq!(
        mgr.get_roi(&tag0).unwrap().owner_spectrum.as_deref(),
        Some("s2")
    );

    // Re-enable Gaussian fit with bkg_sub=false, then also test bkg_sub=true with background
    mgr.set_bkg_sub(false);
    mgr.update_roi_settings(
        &mut spectra,
        &tag0,
        RoiSettingsPatch {
            fit_type: Some(FitType::Gaussian),
            bkg_type: Some(BkgType::Linear),
            ..Default::default()
        },
        true,
    );
    mgr.update_roi(&mut spectra, Some("s1"), Some(&tag1), false);
    let bg = SpectrumData {
        y_axis: Array1::from_elem(100, 5.0_f64),
        channels: 100,
        total_counts: 500,
        live_time: 10.0_f64,
        real_time: Some(10.0_f64),
        avg_dose_rate: None,
        avg_cps: None,
        start_date: None,
        end_date: None,
        spectrum_name: None,
        instrument: None,
    };
    spectra.get_mut("s1").unwrap().set_background(bg, None);
    mgr.set_bkg_sub(true);
    mgr.refit_roi(&mut spectra, None, None, false);

    assert_ne!(mgr.get_data_from_roi(&spectra, &tag1).len(), 0);
    assert!(mgr.get_data_from_spectrum(&spectra, "s1").is_some());

    mgr.remove_roi(&mut spectra, &tag0, true, false);
    mgr.clear_all(&mut spectra, false);
    assert!(mgr.registry().is_empty());

    let roi = Roi {
        tag: "imported".into(),
        alias: "imported".into(),
        spectrum: String::new(),
        roi_bound: (1.0_f64, 2.0_f64),
        region_bound: (0.0_f64, 3.0_f64),
        fit_type: FitType::None,
        bkg_type: BkgType::None,
        bkg_est_channels: 1,
        fit: None,
        roi_counts: 0.0_f64,
        live_time: 1.0_f64,
        emission: None,
        meta: Map::new(),
        merge: false,
        movable: true,
        weighting: RoiWeighting::Unweighted,
        owner_spectrum: None,
    };
    mgr.load_rois(&[roi]);
    assert_eq!(mgr.registry().len(), 1);
    assert_ne!(mgr.drain_events().len(), 0);
}

#[test]
fn async_fitting_commits_fit_and_skips_hidden_spectra() {
    let x_vals: Vec<f64> = (0_u32..200_u32).map(f64::from).collect();
    let y_vals: Vec<f64> = x_vals
        .iter()
        .map(|&x_val| {
            let z_score = (x_val - 100.0_f64) / 6.0_f64;
            500.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 15.0_f64)
        })
        .collect();
    let visible_spec = spectrum_from("vis", x_vals.clone(), y_vals.clone(), 10.0_f64);
    let mut hidden_spec = spectrum_from("hid", x_vals, y_vals, 10.0_f64);
    hidden_spec.show_in_plot = false;

    let mut spectra = HashMap::from([
        ("vis".to_owned(), visible_spec),
        ("hid".to_owned(), hidden_spec),
    ]);

    let mut mgr = RoiManager::new();
    mgr.enable_async_fitting();

    let mut roi = NewRoi::new(75.0_f64, 125.0_f64);
    roi.fit_type = FitType::Gaussian;
    roi.bkg_type = BkgType::Linear;
    let tags = mgr.add_and_fit_rois([roi], &mut spectra, true);
    let tag = tags.first().expect("tag created");

    // Unfitted entry is committed immediately on visible spectrum; hidden spectrum is skipped.
    assert!(
        spectra
            .get("vis")
            .is_some_and(|spec| spec.rois.contains_key(tag))
    );
    assert!(
        spectra
            .get("hid")
            .is_some_and(|spec| !spec.rois.contains_key(tag))
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        mgr.poll_background_fits(&mut spectra, true);
        if spectra
            .get("vis")
            .and_then(|spec| spec.rois.get(tag))
            .is_some_and(|entry| entry.fit.is_some())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let fitted = spectra
        .get("vis")
        .and_then(|spec| spec.rois.get(tag))
        .and_then(|entry| entry.fit.as_ref())
        .expect("async worker should commit converged fit");
    assert!((fitted.mu() - 100.0_f64).abs() < 1.0_f64);
    assert!(!mgr.has_pending_async_fits());
}
