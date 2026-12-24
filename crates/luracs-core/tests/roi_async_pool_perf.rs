//! Throughput benchmark for `RoiManager`'s background `AsyncRoiFitWorker`:
//! submits 17 visible 4096-channel spectra x 6 ROI groups (102 fits total) and
//! measures wall-clock catch-up time until all fits converge and drain.
//!
//! Run directly:
//! ```bash
//! cargo test --profile profiling -p luracs-core --test roi_async_pool_perf -- --ignored --nocapture
//! ```

#![expect(
    clippy::print_stderr,
    clippy::use_debug,
    reason = "benchmark test prints async pool catch-up latency to stderr"
)]

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use luracs_core::{NewRoi, RoiManager};
    use luracs_domain::{Spectrum, SpectrumData};
    use luracs_numerics::{BkgType, FitType};
    use ndarray::Array1;

    fn make_synthetic_spectrum(name: &str, channels: usize, seed_shift: f64) -> Spectrum {
        let denom = f64::from(u32::try_from(channels.saturating_sub(1)).unwrap_or(1));
        let x_axis: Vec<f64> = (0..channels)
            .map(|idx| f64::from(u32::try_from(idx).unwrap_or(0)) * 2_000.0_f64 / denom)
            .collect();
        let centers = [
            250.0_f64 + seed_shift,
            345.0_f64 + seed_shift,
            365.0_f64 + seed_shift,
            661.7_f64 + seed_shift,
            1_173.2_f64 + seed_shift,
            1_205.0_f64 + seed_shift,
            1_332.5_f64 + seed_shift,
            1_460.8_f64 + seed_shift,
        ];
        let y_vals: Vec<f64> = x_axis
            .iter()
            .map(|&x_val| {
                let bkg = 0.005_f64.mul_add(-x_val, 40.0_f64).max(8.0_f64);
                let peaks: f64 = centers
                    .iter()
                    .map(|&mu| {
                        let z_score = (x_val - mu) / 8.0_f64;
                        800.0_f64 * (-0.5_f64 * z_score * z_score).exp()
                    })
                    .sum();
                bkg + peaks
            })
            .collect();
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "synthetic non-negative spectrum sum fits cleanly in u64"
        )]
        let total_counts = y_vals.iter().sum::<f64>().max(0.0_f64) as u64;
        let mut spec = Spectrum::new(channels, name);
        spec.x_axis = Array1::from_vec(x_axis);
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(y_vals),
                channels,
                live_time: 100.0_f64,
                real_time: Some(100.0_f64),
                total_counts,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: Some(name.to_owned()),
                instrument: None,
            },
            None,
        );
        spec
    }

    #[test]
    #[ignore = "async ROI worker pool throughput benchmark; run with --ignored --nocapture"]
    fn roi_async_pool_17_spectra_catchup_perf() {
        let mut spectra = HashMap::new();
        for idx in 0_u32..17_u32 {
            let name = format!("det_{idx:02}");
            let shift = f64::from(idx) * 0.4_f64;
            spectra.insert(name.clone(), make_synthetic_spectrum(&name, 4_096, shift));
        }

        let roi_bounds = [
            (220.0_f64, 280.0_f64),
            (315.0_f64, 360.0_f64),
            (345.0_f64, 395.0_f64),
            (630.0_f64, 695.0_f64),
            (1_140.0_f64, 1_195.0_f64),
            (1_180.0_f64, 1_235.0_f64),
            (1_300.0_f64, 1_365.0_f64),
            (1_430.0_f64, 1_495.0_f64),
        ];

        let mut mgr = RoiManager::new();
        mgr.enable_async_fitting();

        let new_rois: Vec<NewRoi> = roi_bounds
            .iter()
            .map(|&(lo, hi)| {
                let mut roi = NewRoi::new(lo, hi);
                roi.fit_type = FitType::Gaussian;
                roi.bkg_type = BkgType::Linear;
                roi
            })
            .collect();

        let t_submit = Instant::now();
        let tags = mgr.add_and_fit_rois(new_rois, &mut spectra, true);
        let submit_elapsed = t_submit.elapsed();

        let deadline = Instant::now() + Duration::from_secs(30);
        while mgr.has_pending_async_fits() && Instant::now() < deadline {
            mgr.poll_background_fits(&mut spectra, true);
            std::thread::sleep(Duration::from_millis(1));
        }
        mgr.poll_background_fits(&mut spectra, true);
        let total_elapsed = t_submit.elapsed();

        let fitted_count: usize = spectra
            .values()
            .flat_map(|spec| spec.rois.values())
            .filter(|roi| roi.fit.is_some())
            .count();

        eprintln!(
            "[roi_async_pool_perf] spectra={} groups={} rois={} fitted={} submit={submit_elapsed:.2?} total_catchup={total_elapsed:.2?}",
            spectra.len(),
            mgr.groupings().len(),
            tags.len(),
            fitted_count
        );
        assert!(!mgr.has_pending_async_fits());
        assert_eq!(fitted_count, spectra.len() * tags.len());
    }
}
