//! Data-provenance and epistemic-integrity tests for `luracs_numerics::peak_detection`.
//!
//! Verifies that detections originate causally from raw spectrum counts rather than
//! noise hallucinations, SNIP/smoothing artifacts, hardcoded channel-count priors, or
//! overly aggressive sub-Sparrow splitting.

use luracs_numerics::{PeakFinderConfig, find_peaks_with_config};

/// Deterministic `SplitMix64` PRNG so Monte Carlo integrity checks are 100% reproducible.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    const fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15_u64);
        let mut state = self.0;
        state = (state ^ (state >> 30_u32)).wrapping_mul(0xBF58_476D_1CE4_E5B9_u64);
        state = (state ^ (state >> 27_u32)).wrapping_mul(0x94D0_49BB_1331_11EB_u64);
        state ^ (state >> 31_u32)
    }

    fn poisson(&mut self, lambda: f64) -> f64 {
        if lambda <= 0.0_f64 {
            return 0.0_f64;
        }
        if lambda < 30.0_f64 {
            let threshold = (-lambda).exp();
            let mut count = 0_u32;
            let mut prod = 1.0_f64;
            loop {
                count = count.saturating_add(1);
                prod *= self.uniform();
                if prod <= threshold {
                    return f64::from(count.saturating_sub(1));
                }
            }
        }
        // Normal approximation with continuity correction (accurate for lambda >= 30).
        self.standard_normal()
            .mul_add(lambda.sqrt(), lambda)
            .round()
            .max(0.0_f64)
    }

    fn standard_normal(&mut self) -> f64 {
        let u1_val = self.uniform();
        let u2_val = self.uniform();
        (-2.0_f64 * u1_val.ln()).sqrt() * (std::f64::consts::TAU * u2_val).cos()
    }

    fn uniform(&mut self) -> f64 {
        // Open interval (0, 1) to keep ln() finite without 64-bit integer precision loss.
        let top53 = self.next_u64() >> 11_u32;
        let hi_bits = u32::try_from(top53 >> 21_u32).unwrap_or(0);
        let lo_bits = u32::try_from(top53 & 0x001F_FFFF_u64).unwrap_or(0);
        let mantissa_f = f64::from(hi_bits).mul_add(2_097_152.0_f64, f64::from(lo_bits));
        (mantissa_f + 0.5_f64) * (1.0_f64 / 9_007_199_254_740_992.0_f64)
    }
}

/// Abramowitz & Stegun 7.1.26 `erfc` approximation for synthetic Compton-edge tests.
fn erfc_approx(x_val: f64) -> f64 {
    let abs_x = x_val.abs();
    let t_val = 1.0_f64 / 0.327_591_1_f64.mul_add(abs_x, 1.0_f64);
    let poly = 1.061_405_429_f64.mul_add(t_val, -1.453_152_027_f64);
    let poly = poly.mul_add(t_val, 1.421_413_741_f64);
    let poly = poly.mul_add(t_val, -0.284_496_736_f64);
    let poly = t_val * poly.mul_add(t_val, 0.254_829_592_f64);
    let res = poly * (-abs_x * abs_x).exp();
    if x_val >= 0.0_f64 { res } else { 2.0_f64 - res }
}

fn usize_to_f64(val: usize) -> f64 {
    u32::try_from(val).map_or_else(|_| f64::from(u32::MAX), f64::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_compton_edge_fps(rng: &mut Rng, cfg: &PeakFinderConfig<'_>) -> (usize, usize) {
        let mut trials = 0_usize;
        let mut fps = 0_usize;
        let sqrt2 = std::f64::consts::SQRT_2;
        for &(n_ch, step_h, floor_c, edge_pos, edge_sig) in &[
            (1024_usize, 400.0_f64, 40.0_f64, 400.0_f64, 6.0_f64),
            (1024_usize, 2_000.0_f64, 100.0_f64, 500.0_f64, 12.0_f64),
            (2048_usize, 800.0_f64, 50.0_f64, 900.0_f64, 4.0_f64),
        ] {
            let x_vals: Vec<f64> = (0_usize..n_ch).map(usize_to_f64).collect();
            for _ in 0_i32..5_i32 {
                let y_vals: Vec<f64> = (0_usize..n_ch)
                    .map(|idx| {
                        let erfc_val =
                            erfc_approx((usize_to_f64(idx) - edge_pos) / (sqrt2 * edge_sig));
                        let mean = (0.5_f64 * step_h).mul_add(erfc_val, floor_c);
                        rng.poisson(mean)
                    })
                    .collect();
                let res = find_peaks_with_config(&y_vals, &x_vals, cfg)
                    .expect("compton edge null spectrum should evaluate");
                trials = trials.saturating_add(1);
                fps = fps.saturating_add(res.peaks.len());
            }
        }
        (trials, fps)
    }

    fn count_exp_null_fps(rng: &mut Rng, cfg: &PeakFinderConfig<'_>) -> (usize, usize) {
        let mut trials = 0_usize;
        let mut fps = 0_usize;
        for &(n_ch, amp, decay) in &[
            (1024_usize, 10_000.0_f64, 180.0_f64),
            (1024_usize, 50_000.0_f64, 90.0_f64),
            (4096_usize, 20_000.0_f64, 600.0_f64),
        ] {
            let x_vals: Vec<f64> = (0_usize..n_ch).map(usize_to_f64).collect();
            for _ in 0_i32..5_i32 {
                let y_vals: Vec<f64> = (0_usize..n_ch)
                    .map(|idx| {
                        let mean = amp.mul_add((-usize_to_f64(idx) / decay).exp(), 20.0_f64);
                        rng.poisson(mean)
                    })
                    .collect();
                let res = find_peaks_with_config(&y_vals, &x_vals, cfg)
                    .expect("exponential null spectrum should evaluate");
                trials = trials.saturating_add(1);
                fps = fps.saturating_add(res.peaks.len());
            }
        }
        (trials, fps)
    }

    fn count_flat_null_fps(rng: &mut Rng, cfg: &PeakFinderConfig<'_>) -> (usize, usize) {
        let mut trials = 0_usize;
        let mut fps = 0_usize;
        for &(n_ch, mean) in &[
            (1024_usize, 5.0_f64),
            (1024_usize, 500.0_f64),
            (1024_usize, 50_000.0_f64),
            (4096_usize, 5.0_f64),
            (4096_usize, 500.0_f64),
            (4096_usize, 50_000.0_f64),
            (0x4000_usize, 50.0_f64),
            (0x4000_usize, 500.0_f64),
        ] {
            let x_vals: Vec<f64> = (0_usize..n_ch).map(usize_to_f64).collect();
            let reps = if n_ch >= 0x4000_usize { 3_i32 } else { 5_i32 };
            for _ in 0_i32..reps {
                let y_vals: Vec<f64> = std::iter::repeat_with(|| rng.poisson(mean))
                    .take(n_ch)
                    .collect();
                let res = find_peaks_with_config(&y_vals, &x_vals, cfg)
                    .expect("flat null spectrum should evaluate");
                trials = trials.saturating_add(1);
                fps = fps.saturating_add(res.peaks.len());
            }
        }
        (trials, fps)
    }

    fn count_lld_ramp_fps(rng: &mut Rng, cfg: &PeakFinderConfig<'_>) -> (usize, usize) {
        let mut trials = 0_usize;
        let mut fps = 0_usize;
        for &(n_ch, i_lld, ramp_w, plateau) in &[
            (1024_usize, 20_usize, 8.0_f64, 600.0_f64),
            (2048_usize, 40_usize, 15.0_f64, 1_200.0_f64),
        ] {
            let x_vals: Vec<f64> = (0_usize..n_ch).map(usize_to_f64).collect();
            for _ in 0_i32..5_i32 {
                let y_vals: Vec<f64> = (0_usize..n_ch)
                    .map(|idx| {
                        if idx < i_lld {
                            0.0_f64
                        } else {
                            let elapsed = usize_to_f64(idx.saturating_sub(i_lld));
                            let rise = 1.0_f64 - (-elapsed / ramp_w).exp();
                            let decay = (-elapsed / (0.35_f64 * usize_to_f64(n_ch))).exp();
                            rng.poisson((plateau * rise * decay).max(2.0_f64))
                        }
                    })
                    .collect();
                let res = find_peaks_with_config(&y_vals, &x_vals, cfg)
                    .expect("LLD ramp null spectrum should evaluate");
                trials = trials.saturating_add(1);
                fps = fps.saturating_add(res.peaks.len());
            }
        }
        (trials, fps)
    }

    fn count_skellam_fps(rng: &mut Rng, cfg: &PeakFinderConfig<'_>) -> (usize, usize) {
        let mut trials = 0_usize;
        let mut fps = 0_usize;
        let n_sk = 1024_usize;
        let x_sk: Vec<f64> = (0_usize..n_sk).map(usize_to_f64).collect();
        for use_explicit_var in [true, false] {
            for _ in 0_i32..5_i32 {
                let fg_vals: Vec<f64> = std::iter::repeat_with(|| rng.poisson(200.0_f64))
                    .take(n_sk)
                    .collect();
                let bg_vals: Vec<f64> = std::iter::repeat_with(|| rng.poisson(200.0_f64))
                    .take(n_sk)
                    .collect();
                let y_net: Vec<f64> = fg_vals
                    .iter()
                    .zip(bg_vals.iter())
                    .map(|(&fg, &bg)| fg - bg)
                    .collect();
                let var: Vec<f64> = fg_vals
                    .iter()
                    .zip(bg_vals.iter())
                    .map(|(&fg, &bg)| (fg + bg).max(1.0_f64))
                    .collect();
                let cfg_sk = PeakFinderConfig {
                    variance: use_explicit_var.then_some(var.as_slice()),
                    ..*cfg
                };
                let res = find_peaks_with_config(&y_net, &x_sk, &cfg_sk)
                    .expect("Skellam null spectrum should evaluate");
                trials = trials.saturating_add(1);
                fps = fps.saturating_add(res.peaks.len());
            }
        }
        (trials, fps)
    }

    #[test]
    fn counterfactual_ablation_removes_only_ablated_peak() {
        let n_ch = 2048_usize;
        let x_vals: Vec<f64> = (0_usize..n_ch)
            .map(|idx| 0.5_f64 * usize_to_f64(idx))
            .collect();
        let mut rng = Rng::new(0xC001_CA05_0002_u64);

        // 6 well-separated peaks on a realistic exponential + flat continuum.
        let planted: &[(f64, f64, f64)] = &[
            (200.0_f64, 2.2_f64, 600.0_f64),
            (450.0_f64, 2.6_f64, 350.0_f64),
            (780.0_f64, 3.0_f64, 800.0_f64),
            (1100.0_f64, 3.4_f64, 250.0_f64),
            (1450.0_f64, 3.8_f64, 500.0_f64),
            (1780.0_f64, 4.2_f64, 420.0_f64),
        ];

        let cont = |idx: usize| 400.0_f64.mul_add((-usize_to_f64(idx) / 350.0_f64).exp(), 25.0_f64);
        let y_base: Vec<f64> = (0_usize..n_ch)
            .map(|idx| {
                let mut mean = cont(idx);
                for &(cen, sig, amp) in planted {
                    let delta = (usize_to_f64(idx) - cen) / sig;
                    mean = amp.mul_add((-0.5_f64 * delta * delta).exp(), mean);
                }
                rng.poisson(mean)
            })
            .collect();

        let cfg = PeakFinderConfig::default();
        let baseline = find_peaks_with_config(&y_base, &x_vals, &cfg)
            .expect("baseline synthetic spectrum should evaluate");
        assert_eq!(
            baseline.peaks.len(),
            planted.len(),
            "baseline should detect all {} planted peaks, got {:?}",
            planted.len(),
            baseline.peaks
        );

        for (idx, &(left, center, right)) in baseline.peaks.iter().enumerate() {
            let mut y_ablated = y_base.clone();
            // Replace ONLY [left..=right] with linear chord between edge means + Poisson noise.
            let y_left = f64::midpoint(
                y_base.get(left).copied().unwrap_or(0.0_f64),
                y_base
                    .get(left.saturating_sub(1))
                    .copied()
                    .unwrap_or(0.0_f64),
            );
            let y_right = f64::midpoint(
                y_base.get(right).copied().unwrap_or(0.0_f64),
                y_base
                    .get(right.saturating_add(1).min(n_ch.saturating_sub(1)))
                    .copied()
                    .unwrap_or(0.0_f64),
            );
            let span = usize_to_f64(right.saturating_sub(left).max(1));
            let slice = y_ablated
                .get_mut(left..=right)
                .expect("peak ROI bounds should lie inside spectrum");
            for (offset, slot) in slice.iter_mut().enumerate() {
                let frac = usize_to_f64(offset) / span;
                let mean = frac.mul_add(y_right - y_left, y_left).max(1.0_f64);
                *slot = rng.poisson(mean);
            }

            let after = find_peaks_with_config(&y_ablated, &x_vals, &cfg)
                .expect("ablated spectrum should evaluate");
            let ablated_still_present = after
                .peaks
                .iter()
                .any(|&(_, ab_cen, _)| ab_cen.abs_diff(center) <= 10);
            assert!(
                !ablated_still_present,
                "peak #{idx} at ch {center} remained after raw counts in [{left}..={right}] were ablated: {:?}",
                after.peaks
            );

            // All other non-ablated peaks must remain intact.
            for (other_idx, &(_, other_cen, _)) in baseline.peaks.iter().enumerate() {
                if other_idx == idx {
                    continue;
                }
                let preserved = after
                    .peaks
                    .iter()
                    .any(|&(_, ab_cen, _)| ab_cen.abs_diff(other_cen) <= 4);
                assert!(
                    preserved,
                    "ablating peak #{idx} (ch {center}) unexpectedly removed peak #{other_idx} (ch {other_cen})"
                );
            }
        }
    }

    #[test]
    fn null_spectra_false_positive_rate_is_controlled() {
        let cfg = PeakFinderConfig::default(); // sensitivity_sigma = 4.0
        let mut rng = Rng::new(0xA11D_A7A0_0001_u64);

        let (flat_trials, flat_fps) = count_flat_null_fps(&mut rng, &cfg);
        let (exp_trials, exp_fps) = count_exp_null_fps(&mut rng, &cfg);
        let (edge_trials, edge_fps) = count_compton_edge_fps(&mut rng, &cfg);
        let (lld_trials, lld_fps) = count_lld_ramp_fps(&mut rng, &cfg);
        let (skellam_trials, skellam_fps) = count_skellam_fps(&mut rng, &cfg);

        let total_trials = flat_trials
            .saturating_add(exp_trials)
            .saturating_add(edge_trials)
            .saturating_add(lld_trials)
            .saturating_add(skellam_trials);
        let total_fps = flat_fps
            .saturating_add(exp_fps)
            .saturating_add(edge_fps)
            .saturating_add(lld_fps)
            .saturating_add(skellam_fps);

        // At sensitivity_sigma = 4.0 with look-elsewhere correction, false positives on pure
        // null spectra should be rare (allow at most 2 across all 76 spectra ≈ 2.6% per spectrum).
        assert!(
            total_fps <= 2,
            "excessive false positives on pure null spectra: {total_fps} across {total_trials} trials \
             (flat={flat_fps}, exp={exp_fps}, edge={edge_fps}, lld={lld_fps}, skellam={skellam_fps})"
        );
    }

    #[test]
    fn sub_sparrow_split_does_not_hallucinate_doublets_on_true_singlets() {
        let n_ch = 1024_usize;
        // Slightly curved quadratic calibration (realistic scintillator non-linearity).
        let x_vals: Vec<f64> = (0_usize..n_ch)
            .map(|idx| {
                let chan_f = usize_to_f64(idx);
                0.000_12_f64.mul_add(chan_f * chan_f, 2.5_f64 * chan_f)
            })
            .collect();
        let mut rng = Rng::new(0x50B5_9A44_0004_u64);

        // 5 true scintillator singlets following Fano/scintillation resolution,
        // including one high-count peak (100k counts) and one mildly left-tailed peak.
        let centers: &[(usize, f64, bool)] = &[
            (160_usize, 1_200.0_f64, false),
            (320_usize, 2_500.0_f64, false),
            (520_usize, 18_000.0_f64, false), // very high count pure Gaussian
            (700_usize, 3_000.0_f64, true),   // mild 10% left tail (incomplete charge collection)
            (860_usize, 1_500.0_f64, false),
        ];

        let sqrt2 = std::f64::consts::SQRT_2;
        let y_vals: Vec<f64> = (0_usize..n_ch)
            .map(|idx| {
                let chan_f = usize_to_f64(idx);
                let mut mean = 80.0_f64.mul_add((-chan_f / 300.0_f64).exp(), 15.0_f64);
                for &(cen_ch, amp, has_tail) in centers {
                    let cen_f = usize_to_f64(cen_ch);
                    let sig = 1.5_f64.mul_add(1.5_f64, 0.035_f64 * cen_f).sqrt();
                    let delta = (chan_f - cen_f) / sig;
                    mean = amp.mul_add((-0.5_f64 * delta * delta).exp(), mean);
                    if has_tail {
                        // Mild 10% left-flank exponential tail (tau = 1.5 * sig).
                        let tau = 1.5_f64 * sig;
                        let arg = sig / (sqrt2 * tau) + (chan_f - cen_f) / (sqrt2 * sig);
                        let tail = if arg >= 0.0_f64 {
                            0.5_f64
                                * (-0.5_f64 * delta * delta).exp()
                                * erfc_approx(arg)
                                * (arg * arg).exp()
                        } else {
                            let ratio = sig / tau;
                            0.5_f64
                                * (0.5_f64 * ratio)
                                    .mul_add(ratio, (chan_f - cen_f) / tau)
                                    .exp()
                                * erfc_approx(arg)
                        };
                        mean = (0.12_f64 * amp).mul_add(tail, mean);
                    }
                }
                rng.poisson(mean)
            })
            .collect();

        let cfg = PeakFinderConfig {
            split_blends: true,
            ..PeakFinderConfig::default()
        };
        let res = find_peaks_with_config(&y_vals, &x_vals, &cfg)
            .expect("sub-sparrow singlet spectrum should evaluate");

        // Every planted singlet must produce exactly 1 ROI (no hallucinated doublet splits).
        for &(cen_ch, _, _) in centers {
            let count_near = res
                .peaks
                .iter()
                .filter(|&&(_, peak_cen, _)| peak_cen.abs_diff(cen_ch) <= 25)
                .count();
            assert_eq!(
                count_near, 1,
                "true singlet at ch {cen_ch} produced {count_near} ROIs (hallucinated split or miss): {:?}",
                res.peaks
            );
        }
    }

    #[test]
    fn zero_anchor_prior_stress_on_mismatched_channel_counts() {
        let cfg = PeakFinderConfig::default();

        // Case A: 4096-ch broad scintillator (sigma = 10 ch) with ONE weak peak (~5.5σ),
        // below the Pass-1 anchor threshold (6.5σ). `prior_base_sigma_ch(4096)` guesses 1.8 ch!
        let n_a = 4096_usize;
        let x_a: Vec<f64> = (0_usize..n_a).map(usize_to_f64).collect();
        let bkg_a = 100.0_f64;
        let sig_a = 10.0_f64;
        let cen_a = 1_500.0_f64;
        let amp_a = 32.0_f64;
        let y_a: Vec<f64> = (0_usize..n_a)
            .map(|idx| {
                let delta = (usize_to_f64(idx) - cen_a) / sig_a;
                amp_a.mul_add((-0.5_f64 * delta * delta).exp(), bkg_a)
            })
            .collect();
        let res_a = find_peaks_with_config(&y_a, &x_a, &cfg)
            .expect("4096-ch broad scintillator spectrum should evaluate");
        let recovered_a = res_a
            .peaks
            .iter()
            .any(|&(_, cen_ch, _)| (usize_to_f64(cen_ch) - cen_a).abs() <= 15.0_f64);

        // Case B: 1024-ch narrow HPGe (sigma = 1.4 ch) with ONE weak peak (~5.5σ),
        // below the Pass-1 anchor threshold (6.5σ). `prior_base_sigma_ch(1024)` guesses 5.5 ch!
        let n_b = 1024_usize;
        let x_b: Vec<f64> = (0_usize..n_b).map(usize_to_f64).collect();
        let bkg_b = 40.0_f64;
        let sig_b = 1.4_f64;
        let cen_b = 500.0_f64;
        let amp_b = 45.0_f64;
        let y_b: Vec<f64> = (0_usize..n_b)
            .map(|idx| {
                let delta = (usize_to_f64(idx) - cen_b) / sig_b;
                amp_b.mul_add((-0.5_f64 * delta * delta).exp(), bkg_b)
            })
            .collect();
        let res_b = find_peaks_with_config(&y_b, &x_b, &cfg)
            .expect("1024-ch narrow HPGe spectrum should evaluate");
        let recovered_b = res_b
            .peaks
            .iter()
            .any(|&(_, cen_ch, _)| (usize_to_f64(cen_ch) - cen_b).abs() <= 4.0_f64);

        // Case C (extreme low-channel mismatch probe): 4096-ch broad scintillator (sigma = 10 ch)
        // at ch = 300 where `prior_sigma_ch(300, 1.8) = 2.2 ch` (4.5x too narrow for sigma=10!).
        let cen_c = 300.0_f64;
        for amp_probe in [32.0_f64, 19.5_f64] {
            let y_c: Vec<f64> = (0_usize..n_a)
                .map(|idx| {
                    let delta = (usize_to_f64(idx) - cen_c) / sig_a;
                    amp_probe.mul_add((-0.5_f64 * delta * delta).exp(), bkg_a)
                })
                .collect();
            let res_c = find_peaks_with_config(&y_c, &x_a, &cfg)
                .expect("4096-ch low-channel probe spectrum should evaluate");
            let recovered_c = res_c
                .peaks
                .iter()
                .any(|&(_, cen_ch, _)| (usize_to_f64(cen_ch) - cen_c).abs() <= 15.0_f64);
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
}
