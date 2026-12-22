use super::*;

#[test]
fn li_ma_matches_published_reference_and_sign() {
    // Li & Ma (1983) classic benchmark: N_on = 100, N_off = 50, alpha = 1.0 -> S ≈ 4.119
    let sig = li_ma_significance(
        &[100.0_f64, 50.0_f64, 20.0_f64],
        &[50.0_f64, 50.0_f64, 50.0_f64],
        1.0_f64,
    );
    let s0 = sig.first().copied().unwrap();
    let s1 = sig.get(1).copied().unwrap();
    let s2 = sig.get(2).copied().unwrap();
    assert!((s0 - 4.119_f64).abs() < 0.01_f64, "got {s0}");
    assert!(s1.abs() < 1e-12_f64);
    assert!(s2 < -3.0_f64);
}

#[test]
fn poisson_z_and_fg_bg_ratio_handle_edge_cases() {
    let pz = poisson_z_score(
        &[110.0_f64, 0.0_f64, f64::NAN],
        &[100.0_f64, 0.0_f64, 10.0_f64],
    );
    assert!((pz.first().copied().unwrap() - 1.0_f64).abs() < 1e-12_f64);
    assert_eq!(pz.get(1).copied().unwrap(), 0.0_f64);
    assert_eq!(pz.get(2).copied().unwrap(), 0.0_f64);

    let ratio = fg_bg_ratio(
        &[20.0_f64, 0.0_f64, 5.0_f64],
        &[10.0_f64, 0.0_f64, 0.0_f64],
        0.5_f64,
    );
    assert!((ratio.first().copied().unwrap() - 2.0_f64).abs() < 1e-12_f64);
    assert!((ratio.get(1).copied().unwrap() - 1.0_f64).abs() < 1e-12_f64);
    assert!((ratio.get(2).copied().unwrap() - 10.0_f64).abs() < 1e-12_f64);
}

#[test]
fn currie_lc_and_uncertainty_band_behave_monotonically() {
    let bg = vec![100.0_f64, 400.0_f64, 0.0_f64];
    let lc = currie_critical_limit(&bg, 1.0_f64, 1.0_f64);
    // 100 + 1.64485 * sqrt(200) ≈ 123.26
    let lc0 = lc.first().copied().unwrap();
    let lc1 = lc.get(1).copied().unwrap();
    assert!((lc0 - 123.26_f64).abs() < 0.1_f64, "got {lc0}");
    assert!(lc1 > 400.0_f64);

    let (lo, hi) = background_uncertainty_band(&bg, 1.0_f64, 2.0_f64);
    assert!((lo.first().copied().unwrap() - 80.0_f64).abs() < 1e-9_f64);
    assert!((hi.first().copied().unwrap() - 120.0_f64).abs() < 1e-9_f64);
    assert_eq!(lo.get(2).copied().unwrap(), 0.0_f64);
}

#[test]
fn mariscotti_cancels_linear_continuum_and_highlights_peak() {
    let n = 128_i32;
    let mut spec = Vec::with_capacity(128);
    for idx in 0_i32..n {
        let x_val = f64::from(idx);
        let cont = 0.8_f64.mul_add(-x_val, 200.0_f64);
        let peak = 300.0_f64 * (-0.5_f64 * ((x_val - 64.0_f64) / 3.0_f64).powi(2)).exp();
        spec.push(cont + peak);
    }
    let z_scores = mariscotti_significance(&spec, 2, 2);
    // Pure linear region far from peak should be ~0
    let z20 = z_scores.get(20).copied().unwrap();
    let z64 = z_scores.get(64).copied().unwrap();
    assert!(
        z20.abs() < 1e-6_f64,
        "linear region should cancel, got {z20}"
    );
    // Peak center should have strong positive significance
    assert!(z64 > 8.0_f64, "expected strong peak Z, got {z64}");
}

#[test]
fn anchor_scale_and_gain_drift_alignment_recover_injected_drift() {
    let x: Vec<f64> = (0_i32..512_i32)
        .map(|idx| f64::from(idx) * 4.0_f64)
        .collect(); // 0..2044 keV
    let make_spec = |gain: f64, off: f64| -> Vec<f64> {
        x.iter()
            .map(|&energy| {
                let e_eff = (energy - off) / gain;
                let cont = 50.0_f64 * (-e_eff / 1000.0_f64).exp();
                let p1 = 400.0_f64 * (-0.5_f64 * ((e_eff - 511.0_f64) / 14.0_f64).powi(2)).exp();
                let p2 = 600.0_f64 * (-0.5_f64 * ((e_eff - 1461.0_f64) / 22.0_f64).powi(2)).exp();
                cont + p1 + p2
            })
            .collect()
    };
    let bg = make_spec(1.0_f64, 0.0_f64);
    // Foreground drifted by +2.5% gain and +6 keV offset
    let fg = make_spec(1.025_f64, 6.0_f64);

    let aligned = align_background_gain(&x, &fg, &bg);
    assert!(
        (aligned.gain_factor - 1.025_f64).abs() < 0.005_f64,
        "expected gain ~1.025, got {}",
        aligned.gain_factor
    );
    assert!(
        (aligned.offset - 6.0_f64).abs() < 4.0_f64,
        "expected offset ~6.0, got {}",
        aligned.offset
    );
    assert!(
        aligned.correlation > 0.95_f64,
        "corr = {}",
        aligned.correlation
    );

    let scale = compute_anchor_scale(&x, &fg, &aligned.aligned_bg, 1380.0_f64, 1540.0_f64).unwrap();
    assert!((scale - 1.0_f64).abs() < 0.1_f64, "scale = {scale}");
}

#[test]
fn standard_and_robust_z_scores_normalize_and_highlight_peaks() {
    let mut spec = vec![
        10.0_f64, 11.0_f64, 9.0_f64, 10.0_f64, 12.0_f64, 8.0_f64, 10.0_f64, 11.0_f64, 9.0_f64,
        10.0_f64,
    ];
    if let Some(slot) = spec.get_mut(5) {
        *slot = 200.0_f64; // strong photopeak
    }

    let zs = standard_z_score(&spec);
    let mean: f64 = zs.iter().sum::<f64>() / 10.0_f64;
    assert!(mean.abs() < 1e-10_f64);
    assert!(zs.get(5).copied().unwrap() > 2.5_f64);

    let zr = robust_z_score(&spec);
    let zr0 = zr.first().copied().unwrap();
    let zr5 = zr.get(5).copied().unwrap();
    assert!(
        zr5 > 50.0_f64,
        "robust Z-score should strongly highlight peak: {zr5}"
    );
    assert!(zr0.abs() < 1.0_f64);

    // Constant spectrum yields all zeros cleanly
    assert_eq!(standard_z_score(&[5.0_f64; 6]), vec![0.0_f64; 6]);
    assert_eq!(robust_z_score(&[5.0_f64; 6]), vec![0.0_f64; 6]);
}
