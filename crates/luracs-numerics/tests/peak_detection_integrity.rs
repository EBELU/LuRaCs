//! Data-provenance and epistemic-integrity tests for `luracs_numerics::peak_detection`.
//!
//! Verifies that detections originate causally from raw spectrum counts rather than
//! noise hallucinations, SNIP/smoothing artifacts, hardcoded channel-count priors, or
//! overly aggressive sub-Sparrow splitting.

#![expect(
    clippy::suboptimal_flops,
    reason = "synthetic spectrum generators prioritize readability over fused multiply-add"
)]

use luracs_numerics::{PeakFinderConfig, find_peaks_with_config};

/// Deterministic `SplitMix64` PRNG so Monte Carlo integrity checks are 100% reproducible.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    const fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn uniform(&mut self) -> f64 {
        // Open interval (0, 1) to keep ln() finite.
        ((self.next_u64() >> 11) as f64 + 0.5) * (1.0 / (1u64 << 53) as f64)
    }

    fn standard_normal(&mut self) -> f64 {
        let u1 = self.uniform();
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    fn poisson(&mut self, lambda: f64) -> f64 {
        if lambda <= 0.0 {
            return 0.0;
        }
        if lambda < 30.0 {
            let l = (-lambda).exp();
            let mut k = 0u64;
            let mut p = 1.0_f64;
            loop {
                k += 1;
                p *= self.uniform();
                if p <= l {
                    return (k - 1) as f64;
                }
            }
        } else {
            // Normal approximation with continuity correction (accurate for lambda >= 30).
            self.standard_normal()
                .mul_add(lambda.sqrt(), lambda)
                .round()
                .max(0.0)
        }
    }
}

/// Abramowitz & Stegun 7.1.26 `erfc` approximation for synthetic Compton-edge tests.
fn erfc_approx(x: f64) -> f64 {
    let ax = x.abs();
    let t = 1.0 / (0.327_591_1_f64.mul_add(ax, 1.0));
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let r = poly * (-ax * ax).exp();
    if x >= 0.0 { r } else { 2.0 - r }
}

// ---------------------------------------------------------------------------
// 1. Monte Carlo Null-Spectrum False-Positive Rate Audit
// ---------------------------------------------------------------------------

#[test]
fn null_spectra_false_positive_rate_is_controlled() {
    let cfg = PeakFinderConfig::default(); // sensitivity_sigma = 4.0
    let mut rng = Rng::new(0xA11D_A7A0_0001);

    // 1a. Flat Poisson noise across channel counts (1k, 4k, 16k) and count levels (5, 500, 50k).
    let mut flat_trials = 0usize;
    let mut flat_fps = 0usize;
    for &(n, mean) in &[
        (1024usize, 5.0_f64),
        (1024, 500.0),
        (1024, 50_000.0),
        (4096, 5.0),
        (4096, 500.0),
        (4096, 50_000.0),
        (16384, 50.0),
        (16384, 500.0),
    ] {
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let reps = if n >= 16384 { 3 } else { 5 };
        for _ in 0..reps {
            let y: Vec<f64> = (0..n).map(|_| rng.poisson(mean)).collect();
            let res = find_peaks_with_config(&y, &x, &cfg).unwrap();
            flat_trials += 1;
            flat_fps += res.peaks.len();
        }
    }

    // 1b. Steep exponential Compton continua with Poisson noise (stresses SNIP & concave rescue).
    let mut exp_trials = 0usize;
    let mut exp_fps = 0usize;
    for &(n, amp, decay) in &[
        (1024usize, 10_000.0_f64, 180.0_f64),
        (1024, 50_000.0, 90.0),
        (4096, 20_000.0, 600.0),
    ] {
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();
        for _ in 0..5 {
            let y: Vec<f64> = (0..n)
                .map(|i| {
                    let mu = amp * (-(i as f64) / decay).exp() + 20.0;
                    rng.poisson(mu)
                })
                .collect();
            let res = find_peaks_with_config(&y, &x, &cfg).unwrap();
            exp_trials += 1;
            exp_fps += res.peaks.len();
        }
    }

    // 1c. Pure downward Compton edges (erfc steps) with Poisson noise.
    let mut edge_trials = 0usize;
    let mut edge_fps = 0usize;
    for &(n, step_h, floor_c, edge_pos, edge_sig) in &[
        (1024usize, 400.0_f64, 40.0_f64, 400.0_f64, 6.0_f64),
        (1024, 2000.0, 100.0, 500.0, 12.0),
        (2048, 800.0, 50.0, 900.0, 4.0),
    ] {
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();
        for _ in 0..5 {
            let y: Vec<f64> = (0..n)
                .map(|i| {
                    let mu = floor_c
                        + 0.5
                            * step_h
                            * erfc_approx((i as f64 - edge_pos) / (2.0_f64.sqrt() * edge_sig));
                    rng.poisson(mu)
                })
                .collect();
            let res = find_peaks_with_config(&y, &x, &cfg).unwrap();
            edge_trials += 1;
            edge_fps += res.peaks.len();
        }
    }

    // 1d. Pure LLD turn-on ramps with Poisson noise.
    let mut lld_trials = 0usize;
    let mut lld_fps = 0usize;
    for &(n, i_lld, ramp_w, plateau) in &[
        (1024usize, 20usize, 8.0_f64, 600.0_f64),
        (2048, 40, 15.0, 1200.0),
    ] {
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();
        for _ in 0..5 {
            let y: Vec<f64> = (0..n)
                .map(|i| {
                    if i < i_lld {
                        0.0
                    } else {
                        let t = (i - i_lld) as f64;
                        let rise = 1.0 - (-t / ramp_w).exp();
                        let decay = (-t / (0.35 * n as f64)).exp();
                        rng.poisson((plateau * rise * decay).max(2.0))
                    }
                })
                .collect();
            let res = find_peaks_with_config(&y, &x, &cfg).unwrap();
            lld_trials += 1;
            lld_fps += res.peaks.len();
        }
    }

    // 1e. Pure zero-mean Skellam background-subtracted noise (explicit variance & MAD fallback).
    let mut skellam_trials = 0usize;
    let mut skellam_fps = 0usize;
    let n_sk = 1024usize;
    let x_sk: Vec<f64> = (0..n_sk).map(|i| i as f64).collect();
    for use_explicit_var in [true, false] {
        for _ in 0..5 {
            let fg: Vec<f64> = (0..n_sk).map(|_| rng.poisson(200.0)).collect();
            let bg: Vec<f64> = (0..n_sk).map(|_| rng.poisson(200.0)).collect();
            let y_net: Vec<f64> = fg.iter().zip(bg.iter()).map(|(&f, &b)| f - b).collect();
            let var: Vec<f64> = fg
                .iter()
                .zip(bg.iter())
                .map(|(&f, &b)| (f + b).max(1.0))
                .collect();
            let cfg_sk = PeakFinderConfig {
                variance: use_explicit_var.then_some(var.as_slice()),
                ..cfg
            };
            let res = find_peaks_with_config(&y_net, &x_sk, &cfg_sk).unwrap();
            skellam_trials += 1;
            skellam_fps += res.peaks.len();
        }
    }

    let total_trials = flat_trials + exp_trials + edge_trials + lld_trials + skellam_trials;
    let total_fps = flat_fps + exp_fps + edge_fps + lld_fps + skellam_fps;
    println!(
        "[integrity:null-fpr] flat={flat_fps}/{flat_trials} | exp={exp_fps}/{exp_trials} | \
         compton_edge={edge_fps}/{edge_trials} | lld_ramp={lld_fps}/{lld_trials} | \
         skellam={skellam_fps}/{skellam_trials} | total={total_fps}/{total_trials}"
    );

    // At sensitivity_sigma = 4.0 with look-elsewhere correction, false positives on pure
    // null spectra should be rare (allow at most 2 across all 76 spectra ≈ 2.6% per spectrum).
    assert!(
        total_fps <= 2,
        "excessive false positives on pure null spectra: {total_fps} across {total_trials} trials \
         (flat={flat_fps}, exp={exp_fps}, edge={edge_fps}, lld={lld_fps}, skellam={skellam_fps})"
    );
}

// ---------------------------------------------------------------------------
// 2. Counterfactual Peak-Ablation Causality Test
// ---------------------------------------------------------------------------

#[test]
fn counterfactual_ablation_removes_only_ablated_peak() {
    let n = 2048usize;
    let x: Vec<f64> = (0..n).map(|i| 0.5 * i as f64).collect();
    let mut rng = Rng::new(0xC001_CA05_0002);

    // 6 well-separated peaks on a realistic exponential + flat continuum.
    let planted: &[(f64, f64, f64)] = &[
        (200.0, 2.2, 600.0),
        (450.0, 2.6, 350.0),
        (780.0, 3.0, 800.0),
        (1100.0, 3.4, 250.0),
        (1450.0, 3.8, 500.0),
        (1780.0, 4.2, 420.0),
    ];

    let cont = |i: usize| 400.0 * (-(i as f64) / 350.0).exp() + 25.0;
    let y_base: Vec<f64> = (0..n)
        .map(|i| {
            let mut mu = cont(i);
            for &(c, s, a) in planted {
                let d = (i as f64 - c) / s;
                mu += a * (-0.5 * d * d).exp();
            }
            rng.poisson(mu)
        })
        .collect();

    let cfg = PeakFinderConfig::default();
    let baseline = find_peaks_with_config(&y_base, &x, &cfg).unwrap();
    assert_eq!(
        baseline.peaks.len(),
        planted.len(),
        "baseline should detect all {} planted peaks, got {:?}",
        planted.len(),
        baseline.peaks
    );

    for (idx, &(l, c, r)) in baseline.peaks.iter().enumerate() {
        let mut y_ablated = y_base.clone();
        // Replace ONLY [l..=r] with linear chord between edge means + Poisson noise.
        let y_l = (y_base[l] + y_base[l.saturating_sub(1)]) * 0.5;
        let y_r = (y_base[r] + y_base[(r + 1).min(n - 1)]) * 0.5;
        let span = (r - l).max(1) as f64;
        for (k, slot) in y_ablated[l..=r].iter_mut().enumerate() {
            let t = k as f64 / span;
            let mu = t.mul_add(y_r - y_l, y_l).max(1.0);
            *slot = rng.poisson(mu);
        }

        let after = find_peaks_with_config(&y_ablated, &x, &cfg).unwrap();
        let ablated_still_present = after.peaks.iter().any(|&(_, ac, _)| ac.abs_diff(c) <= 10);
        assert!(
            !ablated_still_present,
            "peak #{idx} at ch {c} remained after raw counts in [{l}..={r}] were ablated: {:?}",
            after.peaks
        );

        // All other non-ablated peaks must remain intact.
        for (other_idx, &(_, oc, _)) in baseline.peaks.iter().enumerate() {
            if other_idx == idx {
                continue;
            }
            let preserved = after.peaks.iter().any(|&(_, ac, _)| ac.abs_diff(oc) <= 4);
            assert!(
                preserved,
                "ablating peak #{idx} (ch {c}) unexpectedly removed peak #{other_idx} (ch {oc})"
            );
        }
    }
    println!(
        "[integrity:ablation] all {}/{} peaks passed causal ablation & non-interference",
        baseline.peaks.len(),
        baseline.peaks.len()
    );
}

// ---------------------------------------------------------------------------
// 3. Zero-Anchor / Wrong-Channel-Count Prior Stress Test
// ---------------------------------------------------------------------------

#[test]
fn zero_anchor_prior_stress_on_mismatched_channel_counts() {
    let cfg = PeakFinderConfig::default();

    // Case A: 4096-ch broad scintillator (sigma = 10 ch) with ONE weak peak (~5.5σ),
    // below the Pass-1 anchor threshold (6.5σ). `prior_base_sigma_ch(4096)` guesses 1.8 ch!
    let n_a = 4096usize;
    let x_a: Vec<f64> = (0..n_a).map(|i| i as f64).collect();
    let bkg_a = 100.0_f64;
    let sig_a = 10.0_f64;
    let cen_a = 1500.0_f64;
    // Matched-filter SNR for Gaussian of amp A on flat bkg B is ≈ A * (pi^(1/4) * sqrt(sigma) / sqrt(2B))
    // Actually for Mexican hat, SNR ≈ 0.56 * A * sqrt(sigma / B). Choose A so SNR ≈ 5.5 (below 6.5).
    let amp_a = 32.0_f64;
    let y_a: Vec<f64> = (0..n_a)
        .map(|i| {
            let d = (i as f64 - cen_a) / sig_a;
            bkg_a + amp_a * (-0.5 * d * d).exp()
        })
        .collect();
    let res_a = find_peaks_with_config(&y_a, &x_a, &cfg).unwrap();
    let recovered_a = res_a
        .peaks
        .iter()
        .any(|&(_, c, _)| (c as f64 - cen_a).abs() <= 15.0);

    // Case B: 1024-ch narrow HPGe (sigma = 1.4 ch) with ONE weak peak (~5.5σ),
    // below the Pass-1 anchor threshold (6.5σ). `prior_base_sigma_ch(1024)` guesses 5.5 ch!
    let n_b = 1024usize;
    let x_b: Vec<f64> = (0..n_b).map(|i| i as f64).collect();
    let bkg_b = 40.0_f64;
    let sig_b = 1.4_f64;
    let cen_b = 500.0_f64;
    let amp_b = 45.0_f64;
    let y_b: Vec<f64> = (0..n_b)
        .map(|i| {
            let d = (i as f64 - cen_b) / sig_b;
            bkg_b + amp_b * (-0.5 * d * d).exp()
        })
        .collect();
    let res_b = find_peaks_with_config(&y_b, &x_b, &cfg).unwrap();
    let recovered_b = res_b
        .peaks
        .iter()
        .any(|&(_, c, _)| (c as f64 - cen_b).abs() <= 4.0);

    println!(
        "[integrity:0-anchor-prior] 4096ch-broad-scint(ch=1500): recovered={recovered_a} peaks={:?} res_kind={:?} | \
         1024ch-narrow-hpge(ch=500): recovered={recovered_b} peaks={:?} res_kind={:?}",
        res_a.peaks,
        res_a.resolution.map(|r| r.kind()),
        res_b.peaks,
        res_b.resolution.map(|r| r.kind()),
    );

    // Case C (extreme low-channel mismatch probe): 4096-ch broad scintillator (sigma = 10 ch)
    // at ch = 300 where `prior_sigma_ch(300, 1.8) = 2.2 ch` (4.5x too narrow for sigma=10!).
    // Test both `amp = 32` (Stage-1 1-anchor, Stage-2 Prior) and `amp = 20` (true Stage-1 + Stage-2 0-anchor,
    // Pass-1 matched-filter SNR ≈ 5.0 < 6.5, Cash ΔC ≈ 45 > dc_min).
    let cen_c = 300.0_f64;
    for amp_probe in [32.0_f64, 19.5_f64] {
        let y_c: Vec<f64> = (0..n_a)
            .map(|i| {
                let d = (i as f64 - cen_c) / sig_a;
                bkg_a + amp_probe * (-0.5 * d * d).exp()
            })
            .collect();
        let res_c = find_peaks_with_config(&y_c, &x_a, &cfg).unwrap();
        let recovered_c = res_c
            .peaks
            .iter()
            .any(|&(_, c, _)| (c as f64 - cen_c).abs() <= 15.0);
        let (_, neg_snr_c) = res_c.diagnostics.traces();
        println!(
            "[integrity:0-anchor-prior-probe] 4096ch-broad-scint(ch=300, amp={amp_probe}): \
             recovered={recovered_c} snr_at_300={:.2} peaks={:?} res_kind={:?} log={}",
            -neg_snr_c[300],
            res_c.peaks,
            res_c.resolution.map(|r| r.kind()),
            res_c.log_info.replace('\n', " | "),
        );
        assert!(
            recovered_c,
            "4096-ch broad scintillator weak peak at ch=300 (amp={amp_probe}, sigma={sig_a} ch) \
             was blinded by 0-anchor prior! peaks={:?}, res={:?}",
            res_c.peaks, res_c.resolution
        );
    }

    assert!(
        recovered_a,
        "4096-ch broad scintillator weak peak (sigma={sig_a} ch) was blinded by 0-anchor prior! \
         peaks={:?}, res={:?}",
        res_a.peaks, res_a.resolution
    );
    assert!(
        recovered_b,
        "1024-ch narrow HPGe weak peak (sigma={sig_b} ch) was blinded by 0-anchor prior! \
         peaks={:?}, res={:?}",
        res_b.peaks, res_b.resolution
    );
}

// ---------------------------------------------------------------------------
// 4. Sub-Sparrow Singlet-Integrity Stress Test (No Hallucinated Splits)
// ---------------------------------------------------------------------------

#[test]
fn sub_sparrow_split_does_not_hallucinate_doublets_on_true_singlets() {
    let n = 1024usize;
    // Slightly curved quadratic calibration (realistic scintillator non-linearity).
    let x: Vec<f64> = (0..n)
        .map(|i| {
            let f = i as f64;
            0.000_12_f64.mul_add(f * f, 2.5 * f)
        })
        .collect();
    let mut rng = Rng::new(0x50B5_9A44_0004);

    // 5 true scintillator singlets following Fano/scintillation resolution,
    // including one high-count peak (100k counts) and one mildly left-tailed peak.
    let centers: &[(usize, f64, bool)] = &[
        (160, 1200.0, false),
        (320, 2500.0, false),
        (520, 18_000.0, false), // very high count pure Gaussian
        (700, 3000.0, true),    // mild 10% left tail (incomplete charge collection)
        (860, 1500.0, false),
    ];

    let y: Vec<f64> = (0..n)
        .map(|i| {
            let mut mu = 80.0 * (-(i as f64) / 300.0).exp() + 15.0;
            for &(ci, amp, has_tail) in centers {
                let sig = (1.5_f64.mul_add(1.5, 0.035 * ci as f64)).sqrt();
                let d = (i as f64 - ci as f64) / sig;
                mu += amp * (-0.5 * d * d).exp();
                if has_tail {
                    // Mild 10% left-flank exponential tail (tau = 1.5 * sig).
                    let tau = 1.5 * sig;
                    let arg = sig / (2.0_f64.sqrt() * tau)
                        + (i as f64 - ci as f64) / (2.0_f64.sqrt() * sig);
                    let tail = if arg >= 0.0 {
                        0.5 * (-0.5 * d * d).exp() * erfc_approx(arg) * (arg * arg).exp()
                    } else {
                        0.5 * ((i as f64 - ci as f64) / tau + 0.5 * (sig / tau).powi(2)).exp()
                            * erfc_approx(arg)
                    };
                    mu += 0.12 * amp * tail;
                }
            }
            rng.poisson(mu)
        })
        .collect();

    let cfg = PeakFinderConfig {
        split_blends: true,
        ..PeakFinderConfig::default()
    };
    let res = find_peaks_with_config(&y, &x, &cfg).unwrap();
    println!(
        "[integrity:sub-sparrow-singlets] detected={} (expected={}) peaks={:?}",
        res.peaks.len(),
        centers.len(),
        res.peaks
    );

    // Every planted singlet must produce exactly 1 ROI (no hallucinated doublet splits).
    for &(ci, _, _) in centers {
        let count_near = res
            .peaks
            .iter()
            .filter(|&&(_, c, _)| c.abs_diff(ci) <= 25)
            .count();
        assert_eq!(
            count_near, 1,
            "true singlet at ch {ci} produced {count_near} ROIs (hallucinated split or miss): {:?}",
            res.peaks
        );
    }
}
