mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]
        #[test]
        fn prop_gaussian_fitter_recovers_synthetic_peak_and_anchors_flank_continuum(
            amp in 200.0_f64..5000.0_f64,
            mu in 40.0_f64..60.0_f64,
            sigma in 1.5_f64..3.5_f64,
            bkg_c0 in 20.0_f64..200.0_f64,
            bkg_slope in -0.5_f64..0.5_f64,
        ) {
            let x_vals: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
            let y_vals: Vec<f64> = x_vals
                .iter()
                .map(|&xi| {
                    let bkg = bkg_slope.mul_add(xi - 50.0_f64, bkg_c0).max(1.0_f64);
                    let gauss = amp * (-0.5_f64 * ((xi - mu) / sigma).powi(2)).exp();
                    bkg + gauss
                })
                .collect();

            let out = fit_roi_peaks(&req(
                &x_vals,
                &y_vals,
                1.0_f64,
                None,
                &[(20.0_f64, 80.0_f64)],
                PeakFitOptions {
                    fit_type: FitType::Gaussian,
                    weighting: RoiWeighting::Unweighted,
                    bkg_type: BkgType::Linear,
                    bkg_est_channels: 3,
                    continuum_mode: ContinuumMode::FlankLocked,
                    tolerance: 1e-6_f64,
                    ..PeakFitOptions::default()
                },
            ))
            .unwrap();
            let fit = out.fits.first().unwrap();
            prop_assert!(
                fit.mu().is_finite() && fit.sigma().is_finite() && fit.amplitude().is_finite()
            );
            prop_assert!((fit.mu() - mu).abs() < 0.25_f64, "mu={}, got {}", mu, fit.mu());
            prop_assert!(
                (fit.sigma() - sigma).abs() < 0.25_f64,
                "sigma={}, got {}",
                sigma,
                fit.sigma()
            );
        }
    }
}

use rslmfit::Component as _;
use rslmfit::models::{Bortel, CrystalBall, ErfcStep, Hypermet, Voigt};

use super::*;
use crate::fitting::fit_result::ContinuumShape;

fn hpge_k40_roi_fixture() -> ([f64; 72], Vec<f64>, Vec<f64>, usize) {
    let roi_y: [f64; 72] = [
        26.0_f64, 20.0_f64, 22.0_f64, 24.0_f64, 18.0_f64, 20.0_f64, 11.0_f64, 25.0_f64,
        22.0_f64, 24.0_f64, 24.0_f64, 30.0_f64, 28.0_f64, 27.0_f64, 29.0_f64, 32.0_f64,
        46.0_f64, 48.0_f64, 57.0_f64, 63.0_f64, 71.0_f64, 92.0_f64, 100.0_f64, 114.0_f64,
        150.0_f64, 181.0_f64, 221.0_f64, 256.0_f64, 309.0_f64, 364.0_f64, 431.0_f64, 530.0_f64,
        535.0_f64, 556.0_f64, 623.0_f64, 629.0_f64, 615.0_f64, 525.0_f64, 517.0_f64, 445.0_f64,
        355.0_f64, 308.0_f64, 246.0_f64, 187.0_f64, 125.0_f64, 87.0_f64, 70.0_f64, 51.0_f64,
        28.0_f64, 23.0_f64, 14.0_f64, 14.0_f64, 15.0_f64, 16.0_f64, 14.0_f64, 15.0_f64,
        10.0_f64, 19.0_f64, 18.0_f64, 14.0_f64, 12.0_f64, 12.0_f64, 15.0_f64, 13.0_f64,
        16.0_f64, 20.0_f64, 14.0_f64, 20.0_f64, 19.0_f64, 20.0_f64, 10.0_f64, 22.0_f64,
    ];
    let x0 = 1_454.642_480_963_514_8_f64;
    let dx = 0.183_126_874_284_602_f64;
    let pad = 4_usize;
    let total_len = roi_y.len().saturating_add(2_usize.saturating_mul(pad));
    let x_vals: Vec<f64> = (0..total_len)
        .map(|idx| (usize_to_f64(idx) - usize_to_f64(pad)).mul_add(dx, x0))
        .collect();
    let fg: Vec<f64> = (0..total_len)
        .map(|idx| {
            let roi_idx = idx.saturating_sub(pad).min(roi_y.len().saturating_sub(1));
            roi_y.get(roi_idx).copied().unwrap_or(0.0_f64)
        })
        .collect();
    (roi_y, x_vals, fg, pad)
}

fn req<'req>(
    x_axis: &'req [f64],
    fg_counts: &'req [f64],
    fg_live_time: f64,
    bg: Option<(&'req [f64], f64)>,
    bounds: &'req [(f64, f64)],
    options: PeakFitOptions,
) -> RoiFitRequest<'req> {
    RoiFitRequest {
        bg,
        bounds,
        fg_counts,
        fg_live_time,
        options,
        x_axis,
    }
}

#[test]
fn bortel_exact_fwhm_and_shifted_mode() {
    let x_vals: Vec<f64> = (0_i32..120_i32)
        .map(|idx| 600.0_f64 + f64::from(idx))
        .collect();
    let mut y_vals = vec![0.0_f64; x_vals.len()];
    Bortel::new("b_").eval_into(
        &x_vals,
        &[8_000.0_f64, 662.0_f64, 2.5_f64, 4.0_f64],
        &mut y_vals,
    );
    for yi in &mut y_vals {
        *yi += 15.0_f64;
    }
    let out = fit_roi_peaks(&req(
        &x_vals,
        &y_vals,
        1.0_f64,
        None,
        &[(625.0_f64, 685.0_f64)],
        PeakFitOptions {
            fit_type: FitType::SkewedGaussian,
            bkg_type: BkgType::Linear,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    let fit = out.fits.first().unwrap();
    assert!(fit.quality.iterations.unwrap_or(0) > 0);
    assert_ne!(out.cost_history.len(), 0);
    assert!(fit.quality.derived_fwhm.is_some());
    assert!(fit.quality.derived_mode.is_some());
    let gauss_core_fwhm = 2.354_820_045_030_949_3_f64 * fit.sigma();
    assert!(
        fit.fwhm() > gauss_core_fwhm * 1.15_f64,
        "Bortel FWHM {} should exceed Gaussian core {}",
        fit.fwhm(),
        gauss_core_fwhm
    );
    assert!(fit.mode() < fit.mu());
}

#[test]
fn cancellable_fit_returns_cancelled() {
    let x_vals: Vec<f64> = (0_i32..120_i32)
        .map(|idx| 600.0_f64 + f64::from(idx))
        .collect();
    let y_vals: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            500.0_f64.mul_add(
                (-0.5_f64 * ((xi - 661.7_f64) / 2.2_f64).powi(2)).exp(),
                10.0_f64,
            )
        })
        .collect();
    let flag = Arc::new(AtomicBool::new(true));
    let err = fit_roi_peaks_cancellable(
        &req(
            &x_vals,
            &y_vals,
            1.0_f64,
            None,
            &[(640.0_f64, 680.0_f64)],
            PeakFitOptions::default(),
        ),
        Some(flag),
    )
    .unwrap_err();
    assert!(matches!(err, FitError::Cancelled));
}

#[test]
fn finite_bin_integration_eliminates_sheppard_inflation() {
    // Coarse 1.0 keV bins with narrow true sigma = 0.85 keV
    let x_coarse: Vec<f64> = (640_i32..=684_i32).map(f64::from).collect();
    let true_sig = 0.85_f64;
    let true_amp = 1_000.0_f64;
    let y_binned: Vec<f64> = x_coarse
        .iter()
        .map(|&xc| {
            let z_hi = (xc + 0.5_f64 - 661.7_f64) / (std::f64::consts::SQRT_2 * true_sig);
            let z_lo = (xc - 0.5_f64 - 661.7_f64) / (std::f64::consts::SQRT_2 * true_sig);
            let bin_avg = true_amp
                * 0.5_f64
                * std::f64::consts::TAU.sqrt()
                * true_sig
                * (rslmfit::special::erf(z_hi) - rslmfit::special::erf(z_lo));
            bin_avg + 15.0_f64
        })
        .collect();

    let point_fit = fit_roi_peaks(&req(
        &x_coarse,
        &y_binned,
        1.0_f64,
        None,
        &[(645.0_f64, 678.0_f64)],
        PeakFitOptions {
            integrate_bins: false,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    let int_fit = fit_roi_peaks(&req(
        &x_coarse,
        &y_binned,
        1.0_f64,
        None,
        &[(645.0_f64, 678.0_f64)],
        PeakFitOptions {
            integrate_bins: true,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();

    let err_point = (point_fit.fits.first().unwrap().sigma() - true_sig).abs();
    let err_int = (int_fit.fits.first().unwrap().sigma() - true_sig).abs();
    assert!(
        err_int < 1e-4_f64 && err_int < 0.02_f64 * err_point,
        "integrate_bins should eliminate Sheppard width inflation: int_err={err_int}, point_err={err_point}"
    );
}

#[test]
fn high_continuum_peak_with_poisson_weights_and_negative_net_wings() {
    let x_vals: Vec<f64> = (0_i32..60_i32).map(f64::from).collect();
    let offsets = [
        -55.0_f64, 48.0_f64, -62.0_f64, 58.0_f64, -45.0_f64, 51.0_f64,
    ];
    let fg: Vec<f64> = x_vals
        .iter()
        .enumerate()
        .map(|(idx, &xi)| {
            let bkg = (-2.5_f64).mul_add(xi, 5_000.0_f64);
            let z_score = (xi - 30.0_f64) / 3.0_f64;
            let sig = 300.0_f64 * (-0.5_f64 * z_score * z_score).exp();
            let jitter = if (15..=45).contains(&idx) {
                offsets.get(idx % offsets.len()).copied().unwrap_or(0.0_f64)
            } else {
                0.0_f64
            };
            (bkg + sig + jitter).max(1.0_f64)
        })
        .collect();

    let out = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        60.0_f64,
        None,
        &[(12.0_f64, 48.0_f64)],
        PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            scale_covar_chi2: false,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 4,
            ..PeakFitOptions::default()
        },
    ))
    .expect("Poisson-weighted fit with negative y_net wing bins should succeed");

    let fit = out.fits.first().unwrap();
    assert!((fit.mu() - 30.0_f64).abs() < 0.6_f64, "mu={}", fit.mu());
    assert!(
        (fit.amplitude() - 300.0_f64).abs() < 45.0_f64,
        "a={}",
        fit.amplitude()
    );
    assert!(
        (fit.sigma() - 3.0_f64).abs() < 0.6_f64,
        "sigma={}",
        fit.sigma()
    );
    assert!(
        fit.a_err() > 5.0_f64 && fit.a_err() < 100.0_f64,
        "a_err={}",
        fit.a_err()
    );
}

#[test]
fn hpge_k40_flank_locked_linear_continuum_anchors_edges() {
    let (roi_y, x_vals, fg, pad) = hpge_k40_roi_fixture();
    let x_roi = x_vals
        .get(pad..pad.saturating_add(roi_y.len()))
        .unwrap_or(&[]);

    let out_flank = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        100.0_f64,
        None,
        &[(1_454.53_f64, 1_467.76_f64)],
        PeakFitOptions {
            fit_type: FitType::Gaussian,
            weighting: RoiWeighting::Unweighted,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 1,
            continuum_mode: ContinuumMode::FlankLocked,
            tolerance: 1e-6_f64,
            ..PeakFitOptions::default()
        },
    ))
    .expect("flank-locked linear fit should succeed");
    let cont_flank = out_flank.fits.first().unwrap().eval_continuum(x_roi);
    let cont_first = cont_flank.first().copied().unwrap();
    let cont_last = cont_flank.last().copied().unwrap();
    let roi_first = roi_y.first().copied().unwrap();
    let roi_last = roi_y.last().copied().unwrap();
    assert!(
        (cont_first - roi_first).abs() < 1e-6_f64 && (cont_last - roi_last).abs() < 1e-6_f64,
        "flank-locked continuum should anchor to ROI edge channels: got ({cont_first:.2}, {cont_last:.2}), expected ({roi_first:.2}, {roi_last:.2})"
    );
}

#[test]
fn hpge_k40_joint_linear_continuum_not_trapped_above_right_flank() {
    // Real HPGe K-40 ROI (DetX_Th_Cyklotron, 1454.53..1467.76 keV):
    // left baseline ~22 counts, right baseline ~15 counts, peak ~629 counts with low-energy tail.
    let (roi_y, x_vals, fg, pad) = hpge_k40_roi_fixture();
    let out_joint = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        100.0_f64,
        None,
        &[(1_454.53_f64, 1_467.76_f64)],
        PeakFitOptions {
            fit_type: FitType::Gaussian,
            weighting: RoiWeighting::Unweighted,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 1,
            continuum_mode: ContinuumMode::Joint,
            tolerance: 1e-6_f64,
            ..PeakFitOptions::default()
        },
    ))
    .expect("joint linear fit should succeed");
    let fit_joint = out_joint.fits.first().unwrap();
    let x_roi = x_vals
        .get(pad..pad.saturating_add(roi_y.len()))
        .unwrap_or(&[]);
    let cont_joint = fit_joint.eval_continuum(x_roi);
    let peak_joint = fit_joint.eval_peak(x_roi);
    let x_mid = region_midpoint(x_roi);
    let res_sum: f64 = roi_y
        .iter()
        .zip(peak_joint.iter().zip(cont_joint.iter()))
        .map(|(&y_val, (&pk_val, &cnt_val))| y_val - (pk_val + cnt_val))
        .sum();
    let moment_sum: f64 = x_roi
        .iter()
        .zip(roi_y.iter())
        .zip(peak_joint.iter().zip(cont_joint.iter()))
        .map(|((&xi, &y_val), (&pk_val, &cnt_val))| (xi - x_mid) * (y_val - (pk_val + cnt_val)))
        .sum();
    let cont_first = cont_joint.first().copied().unwrap();
    let cont_last = cont_joint.last().copied().unwrap();
    assert!(
        res_sum.abs() < 1e-1_f64,
        "joint unweighted fit violated sum(r)=0: res_sum={res_sum:.3}, cont_lo={cont_first:.2}, cont_hi={cont_last:.2}"
    );
    assert!(
        moment_sum.abs() < 1.0_f64,
        "joint unweighted fit violated sum((x-x_mid)*r)=0: moment_sum={moment_sum:.3}, cont_lo={cont_first:.2}, cont_hi={cont_last:.2}"
    );
    assert!(
        cont_last < cont_first,
        "expected downward-sloping continuum on Compton-stepped peak, got lo={cont_first:.2}, hi={cont_last:.2}"
    );
}

#[test]
fn hypermet_photopeak_fit_excludes_compton_step() {
    let x_vals: Vec<f64> = (0_i32..180_i32)
        .map(|idx| f64::from(idx).mul_add(0.6_f64, 610.0_f64))
        .collect();
    let mut y_vals = vec![0.0_f64; x_vals.len()];
    let true_area = 2_400.0_f64;
    Hypermet::new("hm_").eval_into(
        &x_vals,
        &[true_area, 661.7_f64, 1.8_f64, 0.18_f64, 2.6_f64, 14.0_f64],
        &mut y_vals,
    );
    for yi in &mut y_vals {
        *yi += 25.0_f64;
    }
    let out = fit_roi_peaks(&req(
        &x_vals,
        &y_vals,
        1.0_f64,
        None,
        &[(630.0_f64, 695.0_f64)],
        PeakFitOptions {
            fit_type: FitType::Hypermet,
            bkg_type: BkgType::Linear,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    let fit = out.fits.first().unwrap();
    assert!((fit.mu() - 661.7_f64).abs() < 0.05_f64);
    assert!((fit.sigma() - 1.8_f64).abs() < 0.05_f64);
    assert!(
        (fit.amplitude() - true_area).abs() < 0.03_f64 * true_area,
        "got peak={:?}, continuum={:?}",
        fit.peak,
        fit.continuum
    );
    assert!(fit.quality.derived_fwhm.is_some());
    assert_ne!(out.cost_history.len(), 0);
}

#[test]
fn narrow_hpge_peak_and_mev_axis_sigma_guess() {
    let x_ch: Vec<f64> = (0_i32..40_i32).map(f64::from).collect();
    let sigma_ch = 0.9_f64;
    let fg_ch: Vec<f64> = x_ch
        .iter()
        .map(|&xi| {
            let z_score = (xi - 20.0_f64) / sigma_ch;
            800.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 15.0_f64)
        })
        .collect();
    let opts = PeakFitOptions {
        weighting: RoiWeighting::PoissonSigma,
        scale_covar_chi2: false,
        bkg_type: BkgType::Linear,
        bkg_est_channels: 3,
        ..PeakFitOptions::default()
    };
    let out_ch = fit_roi_peaks(&req(
        &x_ch,
        &fg_ch,
        100.0_f64,
        None,
        &[(15.0_f64, 25.0_f64)],
        opts,
    ))
    .expect("narrow HPGe peak should converge");
    let fit_ch = out_ch.fits.first().unwrap();
    assert!((fit_ch.mu() - 20.0_f64).abs() < 0.05_f64);
    assert!((fit_ch.sigma() - sigma_ch).abs() < 0.05_f64);

    let dx_mev = 1.8e-4_f64;
    let x_mev: Vec<f64> = (0_i32..40_i32)
        .map(|idx| f64::from(idx).mul_add(dx_mev, 0.5_f64))
        .collect();
    let mu_mev = x_mev.get(20).copied().unwrap();
    let x_lo = x_mev.get(15).copied().unwrap();
    let x_hi = x_mev.get(25).copied().unwrap();
    let sigma_mev = sigma_ch * dx_mev;
    let out_mev = fit_roi_peaks(&req(&x_mev, &fg_ch, 100.0_f64, None, &[(x_lo, x_hi)], opts))
        .expect("MeV-calibrated narrow HPGe peak should converge");
    let fit_mev = out_mev.fits.first().unwrap();
    assert!((fit_mev.mu() - mu_mev).abs() < 0.05_f64 * dx_mev);
    assert!((fit_mev.sigma() - sigma_mev).abs() < 0.05_f64 * sigma_mev);
}

#[test]
fn poisson_cash_with_background_uses_pg_stat() {
    let x_vals: Vec<f64> = (620_i32..=700_i32).map(f64::from).collect();
    // Background measured for 2x live time (scale = 0.5), with some flank bins
    // slightly exceeding foreground so naive subtraction produces negative bins.
    let bg: Vec<f64> = x_vals
        .iter()
        .enumerate()
        .map(|(idx, _)| if idx % 5 == 0 { 16.0_f64 } else { 10.0_f64 })
        .collect();
    let fg: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            let z_score = (xi - 661.7_f64) / 2.1_f64;
            let source = 80.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 2.0_f64);
            source + 5.0_f64
        })
        .collect();

    let out = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        100.0_f64,
        Some((&bg, 200.0_f64)),
        &[(648.0_f64, 676.0_f64)],
        PeakFitOptions {
            fit_type: FitType::Gaussian,
            weighting: RoiWeighting::PoissonCash,
            scale_covar_chi2: false,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 4,
            continuum_mode: ContinuumMode::Joint,
            ..PeakFitOptions::default()
        },
    ))
    .expect("PG-stat ROI fit with background spectrum should converge");

    assert!(out.converged);
    assert_eq!(out.fits.len(), 1);
    let fit = out.fits.first().unwrap();
    assert!((fit.mu() - 661.7_f64).abs() < 0.15_f64, "mu={}", fit.mu());
    assert!(
        (fit.sigma() - 2.1_f64).abs() < 0.15_f64,
        "sigma={}",
        fit.sigma()
    );
    assert!(fit.mu_err().is_finite() && fit.mu_err() > 0.0_f64);
    assert!(fit.quality.reduced_chisq.is_some());
    assert!(fit.quality.durbin_watson.is_some());
    assert!(fit.quality.runs_p_value.is_some());
}

#[test]
fn prepare_fit_data_and_cps_mode_poisson_weights() {
    let fg = [120.0_f64, 250.0_f64, 100.0_f64];
    let bg = [40.0_f64, 60.0_f64, 40.0_f64];
    let (y_cnt, u_cnt) = prepare_fit_data(&fg, 10.0_f64, Some(&bg), Some(20.0_f64));
    assert!((y_cnt.first().copied().unwrap() - 100.0_f64).abs() < 1e-12_f64);
    assert!((y_cnt.get(1).copied().unwrap() - 220.0_f64).abs() < 1e-12_f64);
    assert!((u_cnt.first().copied().unwrap() - 130.0_f64.sqrt()).abs() < 1e-12_f64);

    let x_vals: Vec<f64> = (0_i32..50_i32).map(f64::from).collect();
    let fg_cps: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            let z_score = (xi - 25.0_f64) / 2.5_f64;
            0.50_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 0.02_f64)
        })
        .collect();
    let out_cps = fit_roi_peaks(&req(
        &x_vals,
        &fg_cps,
        1.0_f64,
        None,
        &[(15.0_f64, 35.0_f64)],
        PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            scale_covar_chi2: true,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            ..PeakFitOptions::default()
        },
    ))
    .expect("CPS-scaled Poisson-weighted fit should succeed");
    let fit_cps = out_cps.fits.first().unwrap();
    assert!((fit_cps.mu() - 25.0_f64).abs() < 0.1_f64);
    assert!((fit_cps.amplitude() - 0.50_f64).abs() < 0.02_f64);
    assert!((fit_cps.sigma() - 2.5_f64).abs() < 0.1_f64);
}

#[test]
fn rejects_empty_bounds_and_zero_spectrum() {
    let x_vals: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
    let fg: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            let delta = xi - 50.0_f64;
            200.0_f64.mul_add(
                (-0.5_f64 * delta * delta / 9.0_f64).exp(),
                0.1_f64.mul_add(xi, 10.0_f64),
            )
        })
        .collect();

    assert!(matches!(
        fit_roi_peaks(&req(
            &x_vals,
            &fg,
            10.0_f64,
            None,
            &[],
            PeakFitOptions {
                bkg_type: BkgType::None,
                bkg_est_channels: 0,
                ..PeakFitOptions::default()
            },
        )),
        Err(FitError::EmptyBounds)
    ));

    let zeros = vec![0.0_f64; 100];
    assert!(matches!(
        fit_roi_peaks(&req(
            &x_vals,
            &zeros,
            10.0_f64,
            None,
            &[(40.0_f64, 60.0_f64), (200.0_f64, 210.0_f64)],
            PeakFitOptions {
                bkg_type: BkgType::None,
                bkg_est_channels: 0,
                ..PeakFitOptions::default()
            },
        )),
        Err(FitError::InvalidInitialParams)
    ));

    let tiny_res = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        10.0_f64,
        None,
        &[(0.0_f64, 3.0_f64)],
        PeakFitOptions {
            bkg_est_channels: 10,
            ..PeakFitOptions::default()
        },
    ));
    drop(tiny_res);
}

#[test]
fn sigma_map_prior_regularizes_peak_width() {
    let x_vals: Vec<f64> = (630_i32..=690_i32).map(f64::from).collect();
    let fg: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            let z_score = (xi - 661.7_f64) / 2.6_f64;
            60.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 5.0_f64)
        })
        .collect();

    let out_unregularized = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        10.0_f64,
        None,
        &[(650.0_f64, 674.0_f64)],
        PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();

    let out_prior = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        10.0_f64,
        None,
        &[(650.0_f64, 674.0_f64)],
        PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            sigma_prior: Some((2.0_f64, 0.15_f64)),
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();

    // Tight Gaussian MAP prior centered at 2.0 pulls fitted sigma toward 2.0.
    let fit_prior = out_prior.fits.first().unwrap();
    let fit_unreg = out_unregularized.fits.first().unwrap();
    assert!(fit_prior.sigma() < fit_unreg.sigma() - 0.1_f64);
    assert!(fit_prior.quality.durbin_watson.is_some());
}

#[test]
fn single_bin_spike_never_yields_sub_bin_width() {
    let dx = 0.182_981_f64;
    let roi_y = [
        1_311.0_f64,
        1_289.0_f64,
        1_341.0_f64,
        1_413.0_f64,
        1_393.0_f64,
        1_498.0_f64,
        1_661.0_f64,
        1_782.0_f64,
        1_979.0_f64,
        2_005.0_f64,
        2_301.0_f64,
        2_356.0_f64,
        2_518.0_f64,
    ];
    let pad = 8_usize;
    let total_len = roi_y.len().saturating_add(2_usize.saturating_mul(pad));
    let x_vals: Vec<f64> = (0..total_len)
        .map(|idx| (usize_to_f64(idx) - usize_to_f64(pad)).mul_add(dx, 103.157_664_f64))
        .collect();
    let fg: Vec<f64> = (0..total_len)
        .map(|idx| {
            let roi_idx = idx.saturating_sub(pad).min(roi_y.len().saturating_sub(1));
            roi_y.get(roi_idx).copied().unwrap_or(0.0_f64)
        })
        .collect();
    for weighting in [RoiWeighting::Unweighted, RoiWeighting::PoissonSigma] {
        let res = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            2_638.8_f64,
            None,
            &[(103.0_f64, 105.5_f64)],
            PeakFitOptions {
                weighting,
                scale_covar_chi2: true,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 3,
                ..PeakFitOptions::default()
            },
        ));
        if let Ok(out) = res {
            for fit in &out.fits {
                assert!(
                    fit.sigma() >= 0.6_f64 * dx,
                    "weighting={weighting:?}: accepted sub-bin width collapse: sigma = {:.4} ({:.2} ch)",
                    fit.sigma(),
                    fit.sigma() / dx
                );
            }
        }
    }
}

#[test]
fn poisson_cash_low_count_recovers_peak_and_kaastra_p() {
    let x_vals: Vec<f64> = (0_i32..80_i32)
        .map(|idx| f64::from(idx).mul_add(0.8_f64, 630.0_f64))
        .collect();
    let fg_low: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            let z_score = (xi - 661.7_f64) / 1.8_f64;
            12.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 1.5_f64)
        })
        .collect();
    let out_cash = fit_roi_peaks(&req(
        &x_vals,
        &fg_low,
        10.0_f64,
        None,
        &[(650.0_f64, 674.0_f64)],
        PeakFitOptions {
            fit_type: FitType::Gaussian,
            weighting: RoiWeighting::PoissonCash,
            scale_covar_chi2: false,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 4,
            continuum_mode: ContinuumMode::Joint,
            ..PeakFitOptions::default()
        },
    ))
    .expect("PoissonCash ROI fit should converge");
    let fit_cash = out_cash.fits.first().unwrap();
    assert!((fit_cash.mu() - 661.7_f64).abs() < 0.05_f64);
    let kaastra_p = fit_cash.quality.p_value.expect("Kaastra GoF p_value");
    assert!(
        kaastra_p.is_finite() && (0.0_f64..=1.0_f64).contains(&kaastra_p),
        "expected finite Kaastra p_value in [0, 1], got {kaastra_p}"
    );
}

#[test]
fn skewed_gaussian_stepped_continuum_and_flank_locked() {
    let x_vals: Vec<f64> = (0_i32..80_i32)
        .map(|idx| f64::from(idx).mul_add(0.8_f64, 630.0_f64))
        .collect();
    let mut bortel_y = vec![0.0_f64; x_vals.len()];
    let mut step_y = vec![0.0_f64; x_vals.len()];
    Bortel::new("b_").eval_into(
        &x_vals,
        &[4_000.0_f64, 661.7_f64, 1.5_f64, 1.0_f64],
        &mut bortel_y,
    );
    ErfcStep::new("s_").eval_into(&x_vals, &[30.0_f64, 661.7_f64, 1.5_f64], &mut step_y);
    let fg: Vec<f64> = x_vals
        .iter()
        .zip(bortel_y.iter().zip(step_y.iter()))
        .map(|(&xi, (&b_val, &s_val))| b_val + s_val + (-0.03_f64).mul_add(xi, 40.0_f64))
        .collect();

    let out = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        100.0_f64,
        None,
        &[(642.0_f64, 680.0_f64)],
        PeakFitOptions {
            fit_type: FitType::SkewedGaussian,
            weighting: RoiWeighting::Unweighted,
            scale_covar_chi2: false,
            bkg_type: BkgType::Stepped,
            bkg_est_channels: 4,
            continuum_mode: ContinuumMode::Joint,
            ..PeakFitOptions::default()
        },
    ))
    .expect("SkewedGaussian + Stepped continuum should converge");
    assert_eq!(out.fits.len(), 1);
    let fit = out.fits.first().unwrap();
    assert!((fit.mu() - 661.7_f64).abs() < 0.05_f64, "mu={}", fit.mu());
    assert!(
        (fit.sigma() - 1.5_f64).abs() < 0.05_f64,
        "sigma={}",
        fit.sigma()
    );
    assert!(
        (fit.tau().unwrap() - 1.0_f64).abs() < 0.05_f64,
        "tau={:?}",
        fit.tau()
    );
    assert!(
        matches!(fit.continuum, ContinuumShape::Stepped { step, .. } if (step - 30.0_f64).abs() < 1.0_f64),
        "expected Stepped continuum with step ~ 30, got {:?}",
        fit.continuum
    );

    // FlankLocked mode works for both Gaussian and SkewedGaussian
    for fit_type in [FitType::Gaussian, FitType::SkewedGaussian] {
        let out_flank = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            100.0_f64,
            None,
            &[(642.0_f64, 680.0_f64)],
            PeakFitOptions {
                fit_type,
                weighting: RoiWeighting::Unweighted,
                scale_covar_chi2: false,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 4,
                continuum_mode: ContinuumMode::FlankLocked,
                ..PeakFitOptions::default()
            },
        ))
        .expect("FlankLocked mode should succeed");
        assert_eq!(out_flank.fits.len(), 1);
    }
}

#[test]
fn synthetic_linear_bkg_peak_fit() {
    let x_vals: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
    let fg: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            let delta = xi - 50.0_f64;
            200.0_f64.mul_add(
                (-0.5_f64 * delta * delta / 9.0_f64).exp(),
                0.1_f64.mul_add(xi, 10.0_f64),
            )
        })
        .collect();

    let out = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        10.0_f64,
        None,
        &[(40.0_f64, 60.0_f64)],
        PeakFitOptions {
            weighting: RoiWeighting::Unweighted,
            scale_covar_chi2: true,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    assert_eq!(out.fits.len(), 1);
    let fit = out.fits.first().unwrap();
    assert!((fit.mu() - 50.0_f64).abs() < 0.05_f64);
    assert!((fit.sigma() - 3.0_f64).abs() < 0.05_f64);
    assert!(fit.quality.dof > 0);
}

#[test]
fn synthetic_zero_bg_and_quadratic_bkg_fits() {
    let x_vals: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
    let fg: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            let delta = xi - 50.0_f64;
            200.0_f64.mul_add(
                (-0.5_f64 * delta * delta / 9.0_f64).exp(),
                0.1_f64.mul_add(xi, 10.0_f64),
            )
        })
        .collect();
    let bg: Vec<f64> = x_vals
        .iter()
        .map(|&xi| 0.05_f64.mul_add(xi, 5.0_f64))
        .collect();
    let pure_fg: Vec<f64> = x_vals
        .iter()
        .map(|&xi| {
            let delta = xi - 50.0_f64;
            200.0_f64 * (-0.5_f64 * delta * delta / 9.0_f64).exp()
        })
        .collect();
    let zero_bg = vec![0.0_f64; 100];

    let out_bg = fit_roi_peaks(&req(
        &x_vals,
        &pure_fg,
        10.0_f64,
        Some((&zero_bg, 10.0_f64)),
        &[(40.0_f64, 60.0_f64)],
        PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            scale_covar_chi2: false,
            bkg_type: BkgType::None,
            bkg_est_channels: 0,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    assert_eq!(out_bg.fits.len(), 1);
    assert!((out_bg.fits.first().unwrap().mu() - 50.0_f64).abs() < 0.05_f64);

    let out_none = fit_roi_peaks(&req(
        &x_vals,
        &pure_fg,
        10.0_f64,
        None,
        &[(40.0_f64, 60.0_f64)],
        PeakFitOptions {
            weighting: RoiWeighting::Unweighted,
            scale_covar_chi2: false,
            bkg_type: BkgType::None,
            bkg_est_channels: 0,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    assert_eq!(out_none.fits.len(), 1);

    let out_quad = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        10.0_f64,
        Some((&bg, 10.0_f64)),
        &[(40.0_f64, 60.0_f64)],
        PeakFitOptions {
            weighting: RoiWeighting::Unweighted,
            scale_covar_chi2: false,
            bkg_type: BkgType::Quadratic,
            bkg_est_channels: 4,
            ..PeakFitOptions::default()
        },
    ));
    drop(out_quad.unwrap());
}

fn add_poisson_jitter(fg: &[f64]) -> Vec<f64> {
    let mut seed: u64 = 0xDEAD_BEEF_CAFE_1234;
    fg.iter()
        .map(|&lam| {
            let mut sum = 0.0_f64;
            for _ in 0_u32..6_u32 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let upper31 = u32::try_from(seed >> 33_u32).unwrap_or(u32::MAX);
                sum += f64::from(upper31) / f64::from(1_u32 << 31_u32);
            }
            let z_score = (sum - 3.0_f64) * std::f64::consts::SQRT_2;
            z_score.mul_add(lam.sqrt(), lam).max(1.0_f64)
        })
        .collect()
}

#[test]
fn unimodal_sub_sparrow_doublet_seeding_and_stability() {
    let x_vals: Vec<f64> = (0_i32..160_i32)
        .map(|idx| f64::from(idx).mul_add(2.5_f64, 900.0_f64))
        .collect();
    let sigma = 27.0_f64;
    let mu1 = 1_085.8_f64;
    let mu2 = 1_112.1_f64;
    let fg: Vec<f64> = x_vals
        .iter()
        .map(|&energy| {
            let bkg = (-0.08_f64).mul_add(energy - 900.0_f64, 65.0_f64);
            let g1 = 95.0_f64 * (-0.5_f64 * ((energy - mu1) / sigma).powi(2)).exp();
            let g2 = 85.0_f64 * (-0.5_f64 * ((energy - mu2) / sigma).powi(2)).exp();
            bkg + g1 + g2
        })
        .collect();

    let mid_idx = searchsorted_left(&x_vals, f64::midpoint(mu1, mu2));
    let lo_idx = searchsorted_left(&x_vals, (-2.5_f64).mul_add(sigma, mu1)).saturating_sub(3);
    let hi_idx = searchsorted_left(&x_vals, 2.5_f64.mul_add(sigma, mu2))
        .saturating_add(3)
        .min(x_vals.len().saturating_sub(1));
    let bounds = [
        (
            x_vals.get(lo_idx).copied().unwrap(),
            x_vals.get(mid_idx.saturating_add(1)).copied().unwrap(),
        ),
        (
            x_vals.get(mid_idx).copied().unwrap(),
            x_vals.get(hi_idx).copied().unwrap(),
        ),
    ];

    let out = fit_roi_peaks(&req(
        &x_vals,
        &fg,
        300.0_f64,
        None,
        &bounds,
        PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            scale_covar_chi2: false,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            ..PeakFitOptions::default()
        },
    ))
    .expect("unimodal sub-Sparrow 2-ROI blend should converge");

    assert!(out.converged);
    assert_eq!(out.fits.len(), 2);
    let mut mus: Vec<f64> = out.fits.iter().map(Fit::mu).collect();
    mus.sort_by(f64::total_cmp);
    let mu0_fit = mus.first().copied().unwrap();
    let mu1_fit = mus.get(1).copied().unwrap();
    assert!((mu0_fit - mu1).abs() < 6.0_f64, "mu0={mu0_fit}");
    assert!((mu1_fit - mu2).abs() < 6.0_f64, "mu1={mu1_fit}");
    for fit in &out.fits {
        assert!(fit.amplitude() > 20.0_f64 && fit.amplitude().is_finite());
        assert!(
            (fit.sigma() - sigma).abs() < 8.0_f64,
            "sigma={}",
            fit.sigma()
        );
        assert!(fit.peak_area_err.is_finite() && fit.peak_area_err > 0.0_f64);
    }

    let fg_noisy = add_poisson_jitter(&fg);
    let out_noisy = fit_roi_peaks(&req(
        &x_vals,
        &fg_noisy,
        300.0_f64,
        None,
        &bounds,
        PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            scale_covar_chi2: true,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            ..PeakFitOptions::default()
        },
    ))
    .expect("noisy sub-Sparrow blend should remain stable");
    assert_eq!(out_noisy.fits.len(), 2);
    let x_lo_bound = x_vals.get(lo_idx).copied().unwrap();
    let x_hi_bound = x_vals.get(hi_idx).copied().unwrap();
    for fit in &out_noisy.fits {
        assert!(fit.amplitude() > 10.0_f64 && fit.amplitude().is_finite());
        assert!(fit.mu() >= x_lo_bound && fit.mu() <= x_hi_bound);
        assert!(fit.sigma() > 12.0_f64 && fit.sigma() < 45.0_f64);
        assert!(fit.peak_area_err.is_finite() && fit.peak_area_err > 0.0_f64);
    }
}

#[test]
fn voigt_and_crystal_ball_fits() {
    let x_vals: Vec<f64> = (0_i32..120_i32)
        .map(|idx| 600.0_f64 + f64::from(idx))
        .collect();

    let mut voigt_y = vec![0.0_f64; x_vals.len()];
    Voigt::new("v_").eval_into(
        &x_vals,
        &[4_000.0_f64, 661.7_f64, 2.0_f64, 1.5_f64],
        &mut voigt_y,
    );
    for yi in &mut voigt_y {
        *yi += 20.0_f64;
    }
    let out_voigt = fit_roi_peaks(&req(
        &x_vals,
        &voigt_y,
        1.0_f64,
        None,
        &[(625.0_f64, 695.0_f64)],
        PeakFitOptions {
            fit_type: FitType::Voigt,
            bkg_type: BkgType::Linear,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    let fit_voigt = out_voigt.fits.first().unwrap();
    assert!((fit_voigt.mu() - 661.7_f64).abs() < 0.05_f64);
    assert!((fit_voigt.gamma().unwrap() - 1.5_f64).abs() < 0.05_f64);
    assert!(fit_voigt.quality.derived_fwhm.is_some());

    let mut cb_y = vec![0.0_f64; x_vals.len()];
    CrystalBall::new("cb_").eval_into(
        &x_vals,
        &[500.0_f64, 662.0_f64, 2.5_f64, 1.2_f64, 3.0_f64],
        &mut cb_y,
    );
    for yi in &mut cb_y {
        *yi += 10.0_f64;
    }
    let out_cb = fit_roi_peaks(&req(
        &x_vals,
        &cb_y,
        1.0_f64,
        None,
        &[(620.0_f64, 690.0_f64)],
        PeakFitOptions {
            fit_type: FitType::CrystalBall,
            bkg_type: BkgType::Linear,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    let fit_cb = out_cb.fits.first().unwrap();
    assert!((fit_cb.mu() - 662.0_f64).abs() < 0.05_f64);
    assert!((fit_cb.sigma() - 2.5_f64).abs() < 0.05_f64);
    assert!(fit_cb.quality.derived_fwhm.is_some());
}

#[test]
fn wstat_on_off_background_profiled_fit() {
    let x_vals: Vec<f64> = (0_i32..180_i32)
        .map(|idx| f64::from(idx).mul_add(0.6_f64, 610.0_f64))
        .collect();
    // Foreground exposure 100 s, background exposure 500 s (exposure_ratio = 0.2).
    // True background rate creates 10 counts per bin in 500 s (2 counts in 100 s, with 0-count bins).
    let bg_counts: Vec<f64> = (0..x_vals.len())
        .map(|idx| if idx % 7 == 0 { 0.0_f64 } else { 10.0_f64 })
        .collect();
    let fg_counts: Vec<f64> = x_vals
        .iter()
        .zip(bg_counts.iter())
        .map(|(&xi, &bi)| {
            let sig = 35.0_f64 * (-0.5_f64 * ((xi - 661.7_f64) / 2.1_f64).powi(2)).exp();
            0.2_f64.mul_add(bi, sig + 1.5_f64).round()
        })
        .collect();
    let out = fit_roi_peaks(&req(
        &x_vals,
        &fg_counts,
        100.0_f64,
        Some((&bg_counts, 500.0_f64)),
        &[(635.0_f64, 690.0_f64)],
        PeakFitOptions {
            fit_type: FitType::Gaussian,
            weighting: RoiWeighting::PoissonCash,
            bkg_type: BkgType::Linear,
            ..PeakFitOptions::default()
        },
    ))
    .unwrap();
    assert!((out.fits.first().unwrap().mu() - 661.7_f64).abs() < 0.15_f64);
    assert_ne!(out.cost_history.len(), 0);
}
