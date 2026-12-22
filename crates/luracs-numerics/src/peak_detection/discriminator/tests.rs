use super::super::multiscale::CandidateRegion;
use super::super::peak_search::{PeakFinderConfig, PeakFinderError, find_peaks_with_config};
use super::super::signal_utils::{estimate_linear_baseline, f64_to_usize_saturating, usize_to_f64};
use super::{discriminate_candidates, peak_discriminator};

fn add_gaussian(buf: &mut [f64], mu_ch: f64, amp: f64, sig_ch: f64) {
    let center = f64_to_usize_saturating(mu_ch.round());
    let span = f64_to_usize_saturating((6.0_f64 * sig_ch).ceil());
    let lo = center.saturating_sub(span);
    let hi = center.saturating_add(span).min(buf.len().saturating_sub(1));
    for (idx, slot) in buf
        .iter_mut()
        .enumerate()
        .take(hi.saturating_add(1))
        .skip(lo)
    {
        let z_val = (usize_to_f64(idx) - mu_ch) / sig_ch;
        *slot = amp.mul_add((-0.5_f64 * z_val * z_val).exp(), *slot);
    }
}

fn build_16k_hpge_test_spectrum() -> (Vec<f64>, Vec<f64>, usize, f64, f64) {
    let n_hpge = 0x4000_usize; // 16,384 channels
    let x_kev: Vec<f64> = (0..n_hpge)
        .map(|idx| usize_to_f64(idx).mul_add(0.2_f64, 5.0_f64))
        .collect();
    let sig_hpge = |idx: usize| {
        9.0_f64
            .mul_add(usize_to_f64(idx) / usize_to_f64(n_hpge), 4.84_f64)
            .sqrt()
    };

    let mut y_hpge = vec![10.0_f64; n_hpge];
    if let Some(lld) = y_hpge.get_mut(..20) {
        lld.fill(0.0_f64);
    }
    for &(mu_ch, amp) in &[
        (1_500.35_f64, 450.0_f64),
        (5_000.35_f64, 420.0_f64),
        (10_500.35_f64, 380.0_f64),
        (14_500.35_f64, 350.0_f64),
    ] {
        add_gaussian(
            &mut y_hpge,
            mu_ch,
            amp,
            sig_hpge(f64_to_usize_saturating(mu_ch.round())),
        );
    }
    // Marginal bump near ch 7500 (σ ≈ 2.99 ch): ΔC ≈ 23.5 (> 20.25 base, < ~27.4 look-elsewhere)
    let bump_ch = 7_500_usize;
    let bump_mu = 7_500.35_f64;
    let s_bump = sig_hpge(bump_ch);
    add_gaussian(&mut y_hpge, bump_mu, 11.4_f64, s_bump);
    for yi in &mut y_hpge {
        *yi = yi.round();
    }
    (x_kev, y_hpge, bump_ch, bump_mu, s_bump)
}

#[test]
fn compton_edge_step_null_rejects_pure_step_and_preserves_peak_on_step() {
    let len = 256_usize;
    let x_axis: Vec<f64> = (0..len).map(usize_to_f64).collect();

    // Approximate erfc-shaped downward Compton edge at ch 90 (step = 400 -> 40, sigma = 4.0)
    // plus a real photopeak sitting on a downward step at ch 180 (step = 200 -> 40, peak = 350).
    let erfc_half = |z_val: f64| -> f64 {
        0.5_f64 * super::super::cash_solver::erfc_approx(z_val * std::f64::consts::FRAC_1_SQRT_2)
    };

    let counts: Vec<f64> = x_axis
        .iter()
        .map(|&xi| {
            let edge_step = 360.0_f64 * erfc_half((xi - 90.0_f64) / 4.0_f64);
            let peak_step = 160.0_f64 * erfc_half((xi - 180.0_f64) / 4.0_f64);
            let real_peak = 350.0_f64 * (-0.5_f64 * ((xi - 180.0_f64) / 4.0_f64).powi(2)).exp();
            (40.0_f64 + edge_step + peak_step + real_peak).round()
        })
        .collect();

    let cands = [
        // Candidate placed directly on the pure Compton-edge knee
        CandidateRegion {
            centre: 86,
            left: 72,
            right: 108,
            sigma_est: Some(4.0_f64),
            sigma_pred: Some(4.0_f64),
        },
        // Candidate on the genuine photopeak sitting atop a step
        CandidateRegion {
            centre: 180,
            left: 162,
            right: 198,
            sigma_est: Some(4.0_f64),
            sigma_pred: Some(4.0_f64),
        },
    ];

    let (accepted, _, _) =
        discriminate_candidates(&counts, &x_axis, &cands, &PeakFinderConfig::default());
    assert!(
        accepted
            .iter()
            .all(|&(_, centre, _)| centre.abs_diff(86) > 10),
        "pure Compton edge near ch 86..90 must be rejected by H0_step, got {accepted:?}"
    );
    assert!(
        accepted
            .iter()
            .any(|&(_, centre, _)| centre.abs_diff(180) <= 2),
        "genuine photopeak on a downward step at ch 180 must be preserved, got {accepted:?}"
    );
}

#[test]
fn discriminator_rejects_flat_and_duplicate_candidates() {
    let x_axis: Vec<f64> = (0..100_usize)
        .map(|idx| usize_to_f64(idx).mul_add(2.0_f64, 50.0_f64))
        .collect();
    let mut counts = vec![100.0_f64; 100];
    for (idx, yi) in counts.iter_mut().enumerate() {
        let delta = usize_to_f64(idx) - 50.0_f64;
        *yi = 500.0_f64.mul_add((-0.5_f64 * delta * delta / 9.0_f64).exp(), *yi);
    }

    // Two overlapping windows around the same peak + one flat window.
    let candidates = [(35, 50, 65), (38, 50, 62), (5, 15, 25)];
    let (accepted, log) = peak_discriminator(&counts, &x_axis, &candidates).unwrap();
    assert_eq!(accepted.len(), 1);
    assert!(log.contains("Duplicate: 1"));
}

#[test]
fn extrapolated_multiplet_corridor_rescues_high_energy_doublet() {
    let len = 1024_usize;
    let dx = 2.5_f64;
    let x_axis: Vec<f64> = (0..len)
        .map(|idx| usize_to_f64(idx).mul_add(dx, 10.0_f64))
        .collect();
    let mut counts = vec![25.0_f64; len];

    let add_peak = |buf: &mut [f64], mu_ch: f64, sig_ch: f64, amp: f64| {
        for (idx, slot) in buf.iter_mut().enumerate() {
            let z_val = (usize_to_f64(idx) - mu_ch) / sig_ch;
            *slot = amp.mul_add((-0.5_f64 * z_val * z_val).exp(), *slot);
        }
    };

    // Two clean low-energy anchors establish a TwoAnchor calibration on t in [0.05, 0.16],
    // extrapolating sigma_exp ~ 2.95 ch near ch 890 while true quadratic broadening gives 6.1 ch (~2.07x).
    add_peak(&mut counts, 52.0_f64, 1.6_f64, 1400.0_f64);
    add_peak(&mut counts, 160.0_f64, 1.85_f64, 1200.0_f64);
    // Resolved Rayleigh doublet far in the high-energy extrapolation zone (ch 884 & 903, sep ~ 3.1 sigma).
    add_peak(&mut counts, 884.0_f64, 6.1_f64, 1100.0_f64);
    add_peak(&mut counts, 903.0_f64, 6.1_f64, 950.0_f64);
    for val in &mut counts {
        *val = val.round();
    }

    let regions = [
        CandidateRegion {
            centre: 52,
            left: 40,
            right: 64,
            sigma_est: Some(1.6_f64),
            sigma_pred: None,
        },
        CandidateRegion {
            centre: 160,
            left: 146,
            right: 174,
            sigma_est: Some(1.85_f64),
            sigma_pred: None,
        },
        CandidateRegion {
            centre: 884,
            left: 855,
            right: 935,
            sigma_est: Some(12.0_f64),
            sigma_pred: None,
        },
    ];
    let (accepted, log, res_opt) =
        discriminate_candidates(&counts, &x_axis, &regions, &PeakFinderConfig::default());
    let high_e_centres: Vec<usize> = accepted
        .iter()
        .map(|&(_, centre, _)| centre)
        .filter(|&centre| centre > 800)
        .collect();
    assert_eq!(
        high_e_centres.len(),
        2,
        "expected both extrapolated high-energy doublet components rescued, got {high_e_centres:?} (all={accepted:?}, res={res_opt:?}, log={log})"
    );
}

#[test]
fn linear_baseline_recovers_exact_slope_and_intercept() {
    let x_axis: Vec<f64> = (0..20_usize)
        .map(|idx| usize_to_f64(idx).mul_add(2.0_f64, 100.0_f64))
        .collect();
    let counts: Vec<f64> = x_axis
        .iter()
        .map(|&xi| 1.5_f64.mul_add(xi, 40.0_f64))
        .collect();
    let (slope, intercept) = estimate_linear_baseline(&x_axis, &counts);
    assert!((slope - 1.5_f64).abs() < 1e-10_f64);
    assert!((intercept - 40.0_f64).abs() < 1e-10_f64);
}

#[test]
fn look_elsewhere_neff_suppresses_marginal_16k_hpge_bump_with_scale_invariance() {
    let (x_kev, y_hpge, bump_ch, bump_mu, s_bump) = build_16k_hpge_test_spectrum();
    let cfg_default = PeakFinderConfig::default();
    let res_4 = find_peaks_with_config(&y_hpge, &x_kev, &cfg_default).unwrap();
    assert_eq!(
        res_4.peaks.len(),
        4,
        "expected look-elsewhere N_eff gate to suppress marginal ΔC~23.5 bump at s=4.0, got {:?}",
        res_4.peaks
    );
    assert!(
        res_4
            .peaks
            .iter()
            .all(|&(_, centre, _)| centre.abs_diff(bump_ch) > 25),
        "marginal bump near ch {bump_ch} should be suppressed at s=4.0: {:?}",
        res_4.peaks
    );

    let cfg_low = PeakFinderConfig {
        sensitivity_sigma: 3.2_f64,
        ..PeakFinderConfig::default()
    };
    let res_32 = find_peaks_with_config(&y_hpge, &x_kev, &cfg_low).unwrap();
    assert_eq!(
        res_32.peaks.len(),
        5,
        "expected lowered sensitivity_sigma=3.2 to recover ch {bump_ch} bump, got {:?}",
        res_32.peaks
    );
    assert!(
        res_32
            .peaks
            .iter()
            .any(|&(_, centre, _)| centre.abs_diff(bump_ch) <= 2),
        "expected ch {bump_ch} bump when sensitivity_sigma=3.2, got {:?}",
        res_32.peaks
    );

    let x_ev: Vec<f64> = x_kev.iter().map(|&val| val * 1_000.0_f64).collect();
    let x_mev: Vec<f64> = x_kev.iter().map(|&val| val * 1e-3_f64).collect();
    let x_uncal: Vec<f64> = (0..x_kev.len()).map(usize_to_f64).collect();
    let x_shift: Vec<f64> = x_kev.iter().map(|&val| val - 800.0_f64).collect();
    for x_alt in [&x_ev, &x_mev, &x_uncal, &x_shift] {
        assert_eq!(
            find_peaks_with_config(&y_hpge, x_alt, &cfg_default)
                .unwrap()
                .peaks,
            res_4.peaks,
            "s=4.0 ROI tuples must be invariant across x-axis scale/offset"
        );
        assert_eq!(
            find_peaks_with_config(&y_hpge, x_alt, &cfg_low)
                .unwrap()
                .peaks,
            res_32.peaks,
            "s=3.2 ROI tuples must be invariant across x-axis scale/offset"
        );
    }

    verify_neff_short_and_sparse_regimes(&x_kev, bump_mu, s_bump);
}

#[test]
fn pass2_concave_continuum_rescue_recovers_steep_slope_peak_in_neff_gap() {
    let len = 0x4000_usize; // 16,384 channels
    let x_axis: Vec<f64> = (0..len)
        .map(|idx| usize_to_f64(idx).mul_add(0.2_f64, 5.0_f64))
        .collect();
    let mut counts = vec![20.0_f64; len];
    if let Some(lld) = counts.get_mut(..15) {
        lld.fill(0.0_f64);
    }
    for (idx, slot) in counts.iter_mut().enumerate().skip(15) {
        let dist = usize_to_f64(idx.saturating_sub(15));
        *slot = 12_000.0_f64.mul_add((-dist / 22.0_f64).exp(), *slot);
    }
    for &(mu_ch, amp, sig) in &[
        (55.35_f64, 415.0_f64, 4.0_f64),
        (1_500.35_f64, 500.0_f64, 4.0_f64),
        (6_000.35_f64, 450.0_f64, 4.5_f64),
        (12_000.35_f64, 400.0_f64, 5.0_f64),
    ] {
        add_gaussian(&mut counts, mu_ch, amp, sig);
    }
    for yi in &mut counts {
        *yi = yi.round();
    }

    let cands = [
        CandidateRegion {
            centre: 55,
            left: 42,
            right: 68,
            sigma_est: Some(4.0_f64),
            sigma_pred: Some(4.0_f64),
        },
        CandidateRegion {
            centre: 1_500,
            left: 1_485,
            right: 1_515,
            sigma_est: Some(4.0_f64),
            sigma_pred: Some(4.0_f64),
        },
        CandidateRegion {
            centre: 6_000,
            left: 5_984,
            right: 6_016,
            sigma_est: Some(4.5_f64),
            sigma_pred: Some(4.5_f64),
        },
        CandidateRegion {
            centre: 12_000,
            left: 11_982,
            right: 12_018,
            sigma_est: Some(5.0_f64),
            sigma_pred: Some(5.0_f64),
        },
    ];
    let (accepted, _, _) =
        discriminate_candidates(&counts, &x_axis, &cands, &PeakFinderConfig::default());
    assert!(
        accepted
            .iter()
            .any(|&(_, centre, _)| centre.abs_diff(55) <= 2),
        "expected Pass-2 concave continuum rescue to recover ch 55 peak in [base_dc_min, dc_min) gap, got {accepted:?}"
    );
}

#[test]
fn peak_discriminator_validates_nan_length_and_monotonicity() {
    let x_axis: Vec<f64> = (0..64_usize).map(usize_to_f64).collect();
    let counts = vec![50.0_f64; 64];
    let cands = [(15, 30, 45)];

    let x_short = x_axis.get(..63).ok_or("x_short out of bounds").unwrap();
    assert_eq!(
        peak_discriminator(&counts, x_short, &cands),
        Err(PeakFinderError::LengthMismatch {
            x_len: 63,
            y_len: 64,
        })
    );

    let mut x_nan = x_axis.clone();
    if let Some(slot) = x_nan.get_mut(30) {
        *slot = f64::NAN;
    }
    assert_eq!(
        peak_discriminator(&counts, &x_nan, &cands),
        Err(PeakFinderError::NonFiniteInput {
            field: "spectrum_x",
        })
    );

    let mut y_inf = counts.clone();
    if let Some(slot) = y_inf.get_mut(30) {
        *slot = f64::INFINITY;
    }
    assert_eq!(
        peak_discriminator(&y_inf, &x_axis, &cands),
        Err(PeakFinderError::NonFiniteInput {
            field: "spectrum_y",
        })
    );

    let mut x_dup = x_axis;
    let v29 = x_dup.get(29).copied().expect("x_dup missing index 29");
    if let Some(slot) = x_dup.get_mut(30) {
        *slot = v29;
    }
    assert_eq!(
        peak_discriminator(&counts, &x_dup, &cands),
        Err(PeakFinderError::NonMonotonicX)
    );
}

#[test]
fn refined_deviance_recenters_offset_apex_and_preserves_broad_scintillator_sidebands() {
    let n1 = 1_000_usize;
    let x1: Vec<f64> = (0..n1)
        .map(|idx| usize_to_f64(idx).mul_add(1.5_f64, 10.0_f64))
        .collect();
    let mut y1 = vec![20.0_f64; n1];
    for (idx, val) in [(504, 22.0_f64), (505, 24.0_f64), (506, 22.0_f64)] {
        if let Some(slot) = y1.get_mut(idx) {
            *slot = val;
        }
    }
    for (idx, slot) in y1.iter_mut().enumerate().take(528).skip(508) {
        let z_val = (usize_to_f64(idx) - 518.0_f64) / 1.6_f64;
        *slot = 42.0_f64
            .mul_add((-0.5_f64 * z_val * z_val).exp(), *slot)
            .round();
    }
    let offset_cand = [CandidateRegion {
        centre: 505,
        left: 490,
        right: 535,
        sigma_est: Some(7.0_f64),
        sigma_pred: None,
    }];
    let (accepted, _, _) =
        discriminate_candidates(&y1, &x1, &offset_cand, &PeakFinderConfig::default());
    assert_eq!(
        accepted.len(),
        1,
        "8σ peak at ch 518 with offset apex ch 505 must be accepted, got {accepted:?}"
    );
    assert!(accepted.first().unwrap().1.abs_diff(518) <= 1);

    let n2 = 1_024_usize;
    let x2: Vec<f64> = (0..n2)
        .map(|idx| usize_to_f64(idx).mul_add(3.0_f64, 5.0_f64))
        .collect();
    let mut y2 = vec![20.0_f64; n2];
    if let Some(lld) = y2.get_mut(..8) {
        lld.fill(0.0_f64);
    }
    for &(mu_ch, amp, sig) in &[
        (90.0_f64, 550.0_f64, 6.5_f64),
        (280.0_f64, 480.0_f64, 9.5_f64),
        (540.0_f64, 420.0_f64, 12.5_f64),
        (850.0_f64, 6.6_f64, 15.5_f64),
    ] {
        add_gaussian(&mut y2, mu_ch, amp, sig);
    }
    for yi in &mut y2 {
        *yi = yi.round();
    }
    let res_broad = find_peaks_with_config(&y2, &x2, &PeakFinderConfig::default()).unwrap();
    assert!(
        res_broad
            .peaks
            .iter()
            .any(|&(_, centre, _)| centre.abs_diff(850) <= 3),
        "expected broad σ=15.5 ch peak at ch 850 on N_eff<=60 scintillator to be retained, got {:?}",
        res_broad.peaks
    );
}

fn verify_neff_short_and_sparse_regimes(x_kev: &[f64], bump_mu: f64, s_bump: f64) {
    let cfg_default = PeakFinderConfig::default();
    let n_scint = 512_usize;
    let x_scint: Vec<f64> = (0..n_scint)
        .map(|idx| usize_to_f64(idx).mul_add(3.0_f64, 10.0_f64))
        .collect();
    let mut y_scint = vec![10.0_f64; n_scint];
    if let Some(lld) = y_scint.get_mut(..8) {
        lld.fill(0.0_f64);
    }
    for &(mu_ch, amp, sig) in &[
        (60.0_f64, 500.0_f64, 4.2_f64),
        (160.0_f64, 460.0_f64, 4.8_f64),
        (360.0_f64, 420.0_f64, 5.6_f64),
        (450.0_f64, 390.0_f64, 6.0_f64),
        (255.0_f64, 8.8_f64, 5.2_f64),
    ] {
        add_gaussian(&mut y_scint, mu_ch, amp, sig);
    }
    for yi in &mut y_scint {
        *yi = yi.round();
    }
    let res_scint = find_peaks_with_config(&y_scint, &x_scint, &cfg_default).unwrap();
    assert_eq!(
        res_scint.peaks.len(),
        5,
        "expected short broad-peak spectrum (N_eff <= 60) to retain ΔC~23-25 peak at s=4.0, got {:?}",
        res_scint.peaks
    );
    assert!(
        res_scint
            .peaks
            .iter()
            .any(|&(_, centre, _)| centre.abs_diff(255) <= 2),
        "expected ch 255 marginal peak to pass on N_eff <= 60 scintillator spectrum: {:?}",
        res_scint.peaks
    );

    let n_hpge = x_kev.len();
    let mut y_single_anchor = vec![10.0_f64; n_hpge];
    if let Some(lld) = y_single_anchor.get_mut(..20) {
        lld.fill(0.0_f64);
    }
    add_gaussian(&mut y_single_anchor, bump_mu, 11.4_f64, s_bump);
    let mut y_zero_anchor = y_single_anchor.clone();
    for yi in &mut y_zero_anchor {
        *yi = yi.round();
    }
    assert_eq!(
        find_peaks_with_config(&y_zero_anchor, x_kev, &cfg_default)
            .unwrap()
            .peaks,
        Vec::new(),
        "zero-anchor 16k prior must also suppress marginal ΔC~23.5 noise bump at s=4.0"
    );

    let s_anchor = 9.0_f64
        .mul_add(10_500.0_f64 / usize_to_f64(n_hpge), 4.84_f64)
        .sqrt();
    add_gaussian(&mut y_single_anchor, 10_500.35_f64, 380.0_f64, s_anchor);
    for yi in &mut y_single_anchor {
        *yi = yi.round();
    }
    let res_1a = find_peaks_with_config(&y_single_anchor, x_kev, &cfg_default).unwrap();
    assert_eq!(
        res_1a.peaks.len(),
        1,
        "single-anchor 16k spectrum must keep only the anchor"
    );
}
