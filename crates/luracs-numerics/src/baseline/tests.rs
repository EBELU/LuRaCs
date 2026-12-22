use std::str::FromStr as _;

use super::config::count_to_f64;
use super::{
    ArplsVarianceStabilization, ContinuumBaselineConfig, ContinuumError, ContinuumMethod,
    estimate_adaptive_snip_with_fwhm, estimate_continuum_baseline, estimate_hybrid_baseline,
    subtract_continuum_baseline,
};

#[test]
fn snip_and_arpls_ignore_photopeaks_and_recover_smooth_compton_continuum() {
    let n = 512_usize;
    let n_f = count_to_f64(n);
    let true_bg: Vec<f64> = (0..n)
        .map(|idx| {
            let frac = count_to_f64(idx) / n_f;
            220.0_f64.mul_add((-2.4_f64 * frac).exp(), 18.0_f64)
        })
        .collect();
    let spectrum: Vec<f64> = (0..n)
        .zip(true_bg.iter().copied())
        .map(|(idx, bg_val)| {
            let x_val = count_to_f64(idx);
            let p1 = 1_800.0_f64 * (-0.5_f64 * ((x_val - 140.0_f64) / 3.2_f64).powi(2)).exp();
            let p2 = 950.0_f64 * (-0.5_f64 * ((x_val - 310.0_f64) / 4.5_f64).powi(2)).exp();
            let p3 = 600.0_f64 * (-0.5_f64 * ((x_val - 324.0_f64) / 4.5_f64).powi(2)).exp();
            // Deterministic pseudo-Poisson jitter (+/- ~0.35 * sqrt(bg)) so negative-residual
            // noise estimation in arPLS sees realistic continuum fluctuations.
            let jitter = 0.35_f64 * bg_val.sqrt() * (x_val * 1.7_f64).sin();
            (bg_val + jitter + p1 + p2 + p3).max(0.0_f64)
        })
        .collect();

    let cfg = ContinuumBaselineConfig::default();
    for method in [ContinuumMethod::Snip, ContinuumMethod::Arpls] {
        let est = estimate_continuum_baseline(&spectrum, method, &cfg).unwrap();
        assert_eq!(est.len(), n);
        assert!(est.iter().all(|&val| val.is_finite() && val >= 0.0_f64));

        // Under the strong peak at ch 140, the continuum must stay near true_bg[140] (~132),
        // not get pulled up toward peak apex (~1932).
        let est140 = est.get(140).copied().unwrap();
        let true140 = true_bg.get(140).copied().unwrap();
        let err_under_peak = (est140 - true140).abs();
        assert!(
            err_under_peak < 25.0_f64,
            "{method} pulled toward peak at ch 140: est={est140}, true={true140}"
        );

        // In peak-free continuum regions (ch 60 and ch 430), baseline tracks true_bg closely.
        let est60 = est.get(60).copied().unwrap();
        let true60 = true_bg.get(60).copied().unwrap();
        assert!(
            (est60 - true60).abs() < 15.0_f64,
            "{method} mismatch at ch 60: est={est60}, true={true60}"
        );
        let est430 = est.get(430).copied().unwrap();
        let true430 = true_bg.get(430).copied().unwrap();
        assert!(
            (est430 - true430).abs() < 8.0_f64,
            "{method} mismatch at ch 430: est={est430}, true={true430}"
        );

        let net = subtract_continuum_baseline(&spectrum, method, &cfg).unwrap();
        assert!(net.get(140).copied().unwrap() > 1_750.0_f64);
        assert!(net.get(430).copied().unwrap() < 12.0_f64);
    }

    // Verify exact Counts <-> CPS scale-equivariance of variance-stabilized arPLS.
    let live_time = 120.0_f64;
    let cps_spec: Vec<f64> = spectrum.iter().map(|&cnt| cnt / live_time).collect();
    let est_counts = estimate_continuum_baseline(&spectrum, ContinuumMethod::Arpls, &cfg).unwrap();
    let est_cps = estimate_continuum_baseline(&cps_spec, ContinuumMethod::Arpls, &cfg).unwrap();
    for (bc, br) in est_counts.iter().zip(est_cps.iter()) {
        assert!((bc / live_time - br).abs() < 1e-10_f64);
    }
}

#[test]
fn continuum_method_parsing_and_error_validation() {
    assert_eq!(
        ContinuumMethod::from_str("snip").unwrap(),
        ContinuumMethod::Snip
    );
    assert_eq!(
        ContinuumMethod::from_str("arPLS").unwrap(),
        ContinuumMethod::Arpls
    );
    assert_eq!(ContinuumMethod::Snip.to_string(), "SNIP");
    assert_eq!(ContinuumMethod::Arpls.to_string(), "arPLS");
    let _unknown_err = ContinuumMethod::from_str("unknown").unwrap_err();

    let cfg = ContinuumBaselineConfig::default();
    assert_eq!(
        estimate_continuum_baseline(&[], ContinuumMethod::Snip, &cfg),
        Err(ContinuumError::EmptySpectrum)
    );
    assert_eq!(
        estimate_continuum_baseline(
            &[1.0_f64, f64::NAN, 2.0_f64],
            ContinuumMethod::Arpls,
            &cfg
        ),
        Err(ContinuumError::NonFiniteInput)
    );
    assert_eq!(
        estimate_continuum_baseline(&[-3.0_f64, 5.0_f64], ContinuumMethod::Snip, &cfg).unwrap(),
        vec![0.0_f64, 5.0_f64]
    );
    let _window_err = estimate_continuum_baseline(
        &[1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64],
        ContinuumMethod::Snip,
        &ContinuumBaselineConfig {
            max_half_window: Some(0),
            ..cfg
        },
    )
    .unwrap_err();
}

#[test]
fn all_continuum_methods_and_hybrid_baseline_run_cleanly_on_synthetic_gamma_spectrum() {
    let n = 512_usize;
    let n_f = count_to_f64(n);
    let bg_room: Vec<f64> = (0..n)
        .map(|idx| 40.0_f64.mul_add((-(count_to_f64(idx) / 250.0_f64)).exp(), 8.0_f64))
        .collect();
    let compton: Vec<f64> = (0..n)
        .map(|idx| 160.0_f64 * (-(count_to_f64(idx) / 180.0_f64)).exp())
        .collect();
    let spectrum: Vec<f64> = (0..n)
        .zip(bg_room.iter().copied().zip(compton.iter().copied()))
        .map(|(idx, (room_val, comp_val))| {
            let x_val = count_to_f64(idx);
            let p1 = 1_500.0_f64 * (-0.5_f64 * ((x_val - 150.0_f64) / 3.5_f64).powi(2)).exp();
            let p2 = 800.0_f64 * (-0.5_f64 * ((x_val - 320.0_f64) / 5.0_f64).powi(2)).exp();
            room_val + comp_val + p1 + p2
        })
        .collect();

    let cfg = ContinuumBaselineConfig::default();
    for method in ContinuumMethod::ALL {
        assert_eq!(ContinuumMethod::from_str(method.as_str()).unwrap(), method);
        let est = estimate_continuum_baseline(&spectrum, method, &cfg).unwrap();
        assert_eq!(est.len(), n);
        assert!(
            est.iter().all(|val| val.is_finite() && *val >= 0.0_f64),
            "{method} produced non-finite or negative value"
        );
        // Must stay well below the strong peak apex (~1600) at ch 150.
        let est150 = est.get(150).copied().unwrap();
        assert!(
            est150 < 450.0_f64,
            "{method} pulled too high under peak at ch 150: {est150}"
        );
    }

    // Hybrid measured + SNIP isolates pure photopeaks above room + Compton continuum.
    let (total_bg, net) =
        estimate_hybrid_baseline(&spectrum, &bg_room, ContinuumMethod::Snip, &cfg).unwrap();
    assert_eq!(total_bg.len(), n);
    let net150 = net.get(150).copied().unwrap();
    let net450 = net.get(450).copied().unwrap();
    assert!(net150 > 1_300.0_f64, "hybrid net peak too low: {net150}");
    assert!(net450 < 20.0_f64, "hybrid tail too high: {net450}");

    // Explicit FWHM-adaptive SNIP API.
    let fwhm_ch: Vec<f64> = (0..n)
        .map(|idx| 6.0_f64.mul_add((count_to_f64(idx) / n_f).sqrt(), 2.0_f64))
        .collect();
    let adaptive = estimate_adaptive_snip_with_fwhm(&spectrum, &fwhm_ch, &cfg).unwrap();
    assert!(adaptive.get(150).copied().unwrap() < 350.0_f64);
}

#[test]
fn continuum_baseline_config_preserves_legacy_arpls_variance_stabilize_json() {
    let json = serde_json::to_string(&ContinuumBaselineConfig::default()).unwrap();
    assert!(
        json.contains("\"arpls_variance_stabilize\":true"),
        "got {json}"
    );

    let legacy_false = r#"{
        "max_half_window": null,
        "snip_decreasing": true,
        "snip_lls_transform": true,
        "adaptive_snip_fwhm_mult": 1.5,
        "arpls_lambda": null,
        "arpls_max_iter": 50,
        "arpls_tol": 1e-6,
        "arpls_variance_stabilize": false,
        "rolling_ball_radius": null,
        "beads_asymmetry": 6.0,
        "clamp_non_negative": true
    }"#;
    let parsed: ContinuumBaselineConfig = serde_json::from_str(legacy_false).unwrap();
    assert_eq!(
        parsed.arpls_variance_stabilization,
        ArplsVarianceStabilization::None
    );
    let roundtrip = serde_json::to_string(&parsed).unwrap();
    assert!(
        roundtrip.contains("\"arpls_variance_stabilize\":false"),
        "got {roundtrip}"
    );
}
