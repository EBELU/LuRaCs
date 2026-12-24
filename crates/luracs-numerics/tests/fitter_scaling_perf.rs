//! Scaling benchmark for `fit_roi_peaks` across multiplet sizes, channel
//! resolutions, and peak-shape models.
//!
//! Run directly:
//! ```bash
//! cargo test --profile profiling -p luracs-numerics --test fitter_scaling_perf -- --ignored --nocapture
//! ```

#![expect(
    clippy::print_stderr,
    clippy::use_debug,
    reason = "benchmark test prints scaling latency table to stderr"
)]

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use luracs_numerics::{
        BkgType, ContinuumMode, FitType, PeakFitOptions, RoiFitRequest, RoiWeighting, fit_roi_peaks,
    };

    fn synth_multiplet_spectrum(
        channels: usize,
        x_max: f64,
        centers: &[f64],
        sigma: f64,
    ) -> (Vec<f64>, Vec<f64>) {
        let denom = f64::from(u32::try_from(channels.saturating_sub(1)).unwrap_or(1));
        let x_axis: Vec<f64> = (0..channels)
            .map(|idx| f64::from(u32::try_from(idx).unwrap_or(0)) * x_max / denom)
            .collect();
        let fg_counts: Vec<f64> = x_axis
            .iter()
            .map(|&x_val| {
                let bkg = 0.01_f64.mul_add(-x_val, 80.0_f64).max(10.0_f64);
                let peaks: f64 = centers
                    .iter()
                    .enumerate()
                    .map(|(idx, &mu)| {
                        let amp = f64::from(u32::try_from(idx % 3).unwrap_or(0))
                            .mul_add(250.0_f64, 600.0_f64);
                        let z_score = (x_val - mu) / sigma;
                        amp * (-0.5_f64 * z_score * z_score).exp()
                    })
                    .sum();
                bkg + peaks
            })
            .collect();
        (x_axis, fg_counts)
    }

    fn overlapping_bounds(peak_count: usize, start_kev: f64, spacing: f64) -> (Vec<f64>, Vec<(f64, f64)>) {
        let mut centers = Vec::with_capacity(peak_count);
        let mut bounds = Vec::with_capacity(peak_count);
        let half_width = spacing * 0.72_f64;
        for idx in 0..peak_count {
            let center = f64::from(u32::try_from(idx).unwrap_or(0)).mul_add(spacing, start_kev);
            centers.push(center);
            bounds.push((center - half_width, center + half_width));
        }
        (centers, bounds)
    }

    #[test]
    #[ignore = "profiling/scaling benchmark; run with --ignored --nocapture"]
    fn fitter_multiplet_and_channel_scaling_perf() {
        eprintln!("\n=== Gaussian multiplet scaling (channels x peak_count) ===");
        let x_max = 3_000.0_f64;
        let sigma = 8.0_f64;
        let spacing = 30.0_f64;

        #[expect(
            clippy::decimal_literal_representation,
            reason = "detector channel counts (1024, 4096, 16384) are conventionally written in decimal"
        )]
        for &channels in &[1_024_usize, 4_096_usize, 16_384_usize] {
            for &peak_count in &[1_usize, 3_usize, 6_usize, 10_usize] {
                let (centers, bounds) = overlapping_bounds(peak_count, 500.0_f64, spacing);
                let (x_axis, fg_counts) = synth_multiplet_spectrum(channels, x_max, &centers, sigma);
                let options = PeakFitOptions {
                    fit_type: FitType::Gaussian,
                    weighting: RoiWeighting::default(),
                    scale_covar_chi2: true,
                    bkg_type: BkgType::Linear,
                    bkg_est_channels: 5,
                    continuum_mode: ContinuumMode::FlankLocked,
                    max_iter: 200,
                    tolerance: 1e-8_f64,
                    sigma_prior: None,
                    integrate_bins: false,
                };
                let req = RoiFitRequest {
                    x_axis: &x_axis,
                    fg_counts: &fg_counts,
                    fg_live_time: 100.0_f64,
                    bg: None,
                    bounds: &bounds,
                    options,
                };
                let start = Instant::now();
                let outcome = fit_roi_peaks(&req);
                let elapsed = start.elapsed();
                let converged = outcome.as_ref().is_ok_and(|res| res.converged);
                eprintln!(
                    "channels={channels:>5} peaks={peak_count:>2} converged={converged:<5} elapsed={elapsed:.2?}"
                );
                assert!(outcome.is_ok(), "fit failed for channels={channels} peaks={peak_count}");
            }
        }

        eprintln!("\n=== Peak-shape model comparison (4096 ch, 3-peak multiplet) ===");
        let (centers, bounds) = overlapping_bounds(3, 600.0_f64, spacing);
        let (x_axis, fg_counts) = synth_multiplet_spectrum(4_096, x_max, &centers, sigma);
        for &fit_type in &[
            FitType::Gaussian,
            FitType::Voigt,
            FitType::CrystalBall,
            FitType::Hypermet,
        ] {
            let continuum_mode = if fit_type == FitType::Hypermet {
                ContinuumMode::Joint
            } else {
                ContinuumMode::FlankLocked
            };
            let options = PeakFitOptions {
                fit_type,
                weighting: RoiWeighting::default(),
                scale_covar_chi2: true,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 5,
                continuum_mode,
                max_iter: 200,
                tolerance: 1e-8_f64,
                sigma_prior: None,
                integrate_bins: false,
            };
            let req = RoiFitRequest {
                x_axis: &x_axis,
                fg_counts: &fg_counts,
                fg_live_time: 100.0_f64,
                bg: None,
                bounds: &bounds,
                options,
            };
            let start = Instant::now();
            let outcome = fit_roi_peaks(&req);
            let elapsed = start.elapsed();
            let converged = outcome.as_ref().is_ok_and(|res| res.converged);
            eprintln!("model={fit_type:<12?} converged={converged:<5} elapsed={elapsed:.2?}");
        }
    }
}
