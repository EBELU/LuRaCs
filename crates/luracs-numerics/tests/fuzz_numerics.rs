//! Randomized fuzz and regression tests for numerical algorithms in `luracs-numerics`.
//!
//! Fast regression tests run by default with `cargo test -p luracs-numerics`.
//! Run the long 8,000-case randomized stress fuzzer with:
//! `RUST_BACKTRACE=1 cargo test -p luracs-numerics --release --test fuzz_numerics -- --ignored`.

use luracs_numerics::{
    BkgType, ContinuumMode, FitType, PeakFitOptions, RoiFitRequest, RoiWeighting, fit_roi_peaks,
    polyfit_weighted, savgol_coeffs,
};
use rayon::prelude::*;

struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_f64(&mut self) -> f64 {
        let top53 = self.next_u64() >> 11_u32;
        let hi = u32::try_from(top53 >> 21_u32).unwrap_or(0);
        let lo = u32::try_from(top53 & 0x001F_FFFF).unwrap_or(0);
        let scaled = f64::from(hi).mul_add(2_097_152.0_f64, f64::from(lo));
        scaled * (1.0_f64 / 9_007_199_254_740_992.0_f64)
    }

    const fn next_u64(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state << 13_u32;
        state ^= state >> 7_u32;
        state ^= state << 17_u32;
        self.0 = state;
        state
    }

    fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        (hi - lo).mul_add(self.next_f64(), lo)
    }

    fn range_usize(&mut self, lo: usize, hi: usize) -> usize {
        if hi <= lo {
            return lo;
        }
        let span = hi.saturating_sub(lo);
        let divisor = u64::try_from(span).unwrap_or(1).max(1);
        let rem = self.next_u64().checked_rem(divisor).unwrap_or(0);
        let raw = usize::try_from(rem).unwrap_or(0);
        lo.saturating_add(raw)
    }
}

fn generate_spectrum(rng: &mut Rng, n_ch: usize) -> (Vec<f64>, Vec<f64>, Option<Vec<f64>>) {
    let slope = rng.range_f64(0.15_f64, 3.5_f64);
    let offset = rng.range_f64(-10.0_f64, 20.0_f64);
    let x_axis: Vec<f64> = (0..n_ch)
        .map(|idx| f64::from(u32::try_from(idx).unwrap_or(u32::MAX)).mul_add(slope, offset))
        .collect();

    let mode = rng.range_usize(0, 7);
    let n_true_peaks = rng.range_usize(0, 6);
    let mut peaks = Vec::with_capacity(n_true_peaks);
    let x_lo = x_axis.first().copied().unwrap_or(0.0_f64);
    let x_hi = x_axis.last().copied().unwrap_or(1.0_f64);
    for _ in 0..n_true_peaks {
        let mu = rng.range_f64(
            0.05_f64.mul_add(x_hi - x_lo, x_lo),
            (-0.05_f64).mul_add(x_hi - x_lo, x_hi),
        );
        let sigma = rng.range_f64(slope * 0.5_f64, slope * 25.0_f64);
        let amp = 10.0_f64.powf(rng.range_f64(0.5_f64, 5.5_f64));
        peaks.push((amp, mu, sigma));
    }

    let bkg_base = match mode {
        0 => 0.0_f64,
        1 => rng.range_f64(0.1_f64, 5.0_f64),
        2 => rng.range_f64(10.0_f64, 500.0_f64),
        3 => rng.range_f64(1_000.0_f64, 50_000.0_f64),
        4 => rng.range_f64(1e-6_f64, 1e-2_f64),
        5 => rng.range_f64(1e6_f64, 1e9_f64),
        _ => rng.range_f64(0.0_f64, 50.0_f64),
    };
    let bkg_decay = rng.range_f64(0.0005_f64, 0.01_f64);

    let mut fg = vec![0.0_f64; n_ch];
    for (dst, &x_val) in fg.iter_mut().zip(x_axis.iter()) {
        let mut val = bkg_base * (-(x_val - x_lo).max(0.0_f64) * bkg_decay).exp();
        for &(amp, mu, sigma) in &peaks {
            let z_score = (x_val - mu) / sigma;
            if z_score.abs() < 12.0_f64 {
                val = amp.mul_add((-0.5_f64 * z_score * z_score).exp(), val);
            }
        }
        if mode <= 1 {
            val = if rng.next_f64() < 0.7_f64 {
                val.floor()
            } else {
                (val + rng.range_f64(-val.sqrt(), val.sqrt()))
                    .max(0.0_f64)
                    .round()
            };
        } else {
            let noise = (rng.next_f64() - 0.5_f64) * 2.0_f64 * val.abs().sqrt();
            val = (val + noise).max(0.0_f64);
        }
        *dst = val;
    }

    let bg = rng.next_u64().is_multiple_of(4).then(|| {
        fg.iter()
            .map(|&val| (val * rng.range_f64(0.1_f64, 1.3_f64)).max(0.0_f64))
            .collect()
    });

    (x_axis, fg, bg)
}

fn run_fuzz_seed(seed_idx: usize) {
    let mut rng = Rng::new(
        u64::try_from(seed_idx)
            .unwrap_or(0)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ 0xA5A5_5A5A,
    );
    let n_ch = match rng.range_usize(0, 4) {
        0 => 256,
        1 => 1024,
        2 => 2048,
        _ => 4096,
    };
    let (x_axis, fg, bg) = generate_spectrum(&mut rng, n_ch);
    let x_lo = x_axis.first().copied().unwrap_or(0.0_f64);
    let x_hi = x_axis.last().copied().unwrap_or(1.0_f64);
    let dx = (x_hi - x_lo) / f64::from(u32::try_from(n_ch).unwrap_or(1));

    let n_rois = rng.range_usize(1, 5);
    let anchor = rng.range_f64(20.0_f64.mul_add(dx, x_lo), (-80.0_f64).mul_add(dx, x_hi));
    let mut bounds = Vec::with_capacity(n_rois);
    let mut cursor = anchor;
    for _ in 0..n_rois {
        let width = dx * rng.range_f64(1.0_f64, 60.0_f64);
        let lo = cursor.clamp(x_lo, x_hi - dx);
        let hi = (lo + width).clamp(lo, x_hi);
        bounds.push((lo, hi));
        let step = width * rng.range_f64(-0.2_f64, 1.05_f64);
        cursor = (lo + step).clamp(x_lo, x_hi - dx);
    }

    let fit_type = if seed_idx.is_multiple_of(2) {
        FitType::Gaussian
    } else {
        match rng.range_usize(0, 5) {
            0 => FitType::Gaussian,
            1 => FitType::SkewedGaussian,
            2 => FitType::Voigt,
            3 => FitType::CrystalBall,
            _ => FitType::Hypermet,
        }
    };
    let bkg_type = if seed_idx.is_multiple_of(2) {
        BkgType::Linear
    } else {
        match rng.range_usize(0, 4) {
            0 => BkgType::None,
            1 => BkgType::Linear,
            2 => BkgType::Quadratic,
            _ => BkgType::Stepped,
        }
    };
    let weighting = if seed_idx.is_multiple_of(2) {
        RoiWeighting::Unweighted
    } else {
        match rng.range_usize(0, 3) {
            0 => RoiWeighting::Unweighted,
            1 => RoiWeighting::PoissonSigma,
            _ => RoiWeighting::PoissonCash,
        }
    };
    let continuum_mode = if seed_idx.is_multiple_of(3) {
        ContinuumMode::Joint
    } else {
        ContinuumMode::FlankLocked
    };

    let opts = PeakFitOptions {
        fit_type,
        bkg_type,
        weighting,
        continuum_mode,
        scale_covar_chi2: rng.next_u64().is_multiple_of(2),
        bkg_est_channels: rng.range_usize(0, 8),
        integrate_bins: rng.next_u64().is_multiple_of(4),
        max_iter: 120,
        ..PeakFitOptions::default()
    };

    let bg_ref = bg
        .as_deref()
        .map(|slice| (slice, rng.range_f64(1.0_f64, 100.0_f64)));
    let req = RoiFitRequest {
        x_axis: &x_axis,
        fg_counts: &fg,
        fg_live_time: rng.range_f64(0.5_f64, 100.0_f64),
        bg: bg_ref,
        bounds: &bounds,
        options: opts,
    };

    drop(fit_roi_peaks(&req));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adversarial_non_finite_and_extreme_inputs_never_panic() {
        let y_ok = [1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64];
        for bad_x in [
            [0.0_f64, 1.0_f64, f64::NAN, 3.0_f64],
            [0.0_f64, 1.0_f64, f64::INFINITY, 3.0_f64],
        ] {
            let _ = polyfit_weighted(&bad_x, &y_ok, None, 2, false).unwrap_err();
        }

        let x_small = [0.0_f64, 1.0_f64, 2.0_f64, 3.0_f64];
        for bad_y in [
            [1.0_f64, f64::NAN, 3.0_f64, 4.0_f64],
            [1.0_f64, f64::INFINITY, 3.0_f64, 4.0_f64],
        ] {
            let _ = polyfit_weighted(&x_small, &bad_y, None, 2, false).unwrap_err();
        }

        let x_ok: Vec<f64> = (0_u32..100_u32).map(f64::from).collect();
        let mut fg_nan = vec![50.0_f64; 100];
        if let Some(cell) = fg_nan.get_mut(50) {
            *cell = f64::NAN;
        }
        let mut fg_inf = vec![50.0_f64; 100];
        if let Some(cell) = fg_inf.get_mut(50) {
            *cell = f64::INFINITY;
        }
        let fg_huge = vec![1e160_f64; 100];

        for fg in [&fg_nan, &fg_inf, &fg_huge] {
            drop(fit_roi_peaks(&RoiFitRequest {
                x_axis: &x_ok,
                fg_counts: fg,
                fg_live_time: 10.0_f64,
                bg: None,
                bounds: &[(30.0_f64, 70.0_f64)],
                options: PeakFitOptions::default(),
            }));
        }

        for &(win, poly, deriv) in &[(5_usize, 2_usize, 0_usize), (51, 5, 2), (101, 4, 0)] {
            drop(savgol_coeffs(win, poly, deriv).unwrap());
        }
    }

    #[test]
    #[ignore = "long-running randomized multi-peak spectrum fuzzer (set FUZZ_CASES, default 8000)"]
    fn fuzz_roi_gaussian_multiplet_real_spectra() {
        let total_cases = std::env::var("FUZZ_CASES")
            .ok()
            .and_then(|val| val.parse::<usize>().ok())
            .unwrap_or(8_000);
        (0_usize..total_cases).into_par_iter().for_each(|seed_idx| {
            let res = std::panic::catch_unwind(|| run_fuzz_seed(seed_idx));
            assert!(res.is_ok(), "fuzz seed {seed_idx} panicked");
        });
    }

    #[test]
    #[ignore = "upstream rslmfit 0.4.0 Polynomial::guess SVD overflow reproducer"]
    fn upstream_rslmfit_polyfit_overflow_reproducer() {
        let y_ok = [1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64];
        let x_huge = [1e155_f64, 2e155_f64, 3e155_f64, 4e155_f64];
        let _ = polyfit_weighted(&x_huge, &y_ok, None, 2, false).unwrap_err();
    }

    #[test]
    #[ignore = "upstream rslmfit 0.4.0 SVD NaN reproducers (seeds 1270, 6250, 24435)"]
    fn upstream_rslmfit_svd_nan_seeds_reproducer() {
        for seed_idx in [1270_usize, 6250_usize, 24_435_usize] {
            run_fuzz_seed(seed_idx);
        }
    }
}
