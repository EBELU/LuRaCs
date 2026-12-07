//! Integration tests for `statrs`-backed statistical inference on `FitReport`:
//! goodness-of-fit chi-square p-values, per-parameter Student-t / Normal p-values,
//! small-sample Student-t vs Normal confidence intervals & bands, and nested-model F-tests.

#![allow(clippy::cargo_common_metadata, clippy::multiple_crate_versions)]
#![allow(clippy::suboptimal_flops)]

use luracs_fit::models::{Constant, Exponential, Gaussian, Linear, Quadratic};
use luracs_fit::{Model, Objective, ProfileOptions, Weights};

#[test]
fn report_p_values_and_small_sample_student_t_vs_normal_intervals() {
    // Small sample: N = 5 points, p = 2 parameters -> dof = 3
    let lin = Linear::new("l_");
    let model = Model::from(lin.clone());
    let x = [0.0_f64, 1.0, 2.0, 3.0, 4.0];
    // True y = 2.0 * x + 1.0 with zero-mean orthogonal-ish residuals so RSS > 0
    let y = [1.1_f64, 2.85, 5.05, 7.15, 8.85];

    let mut params = model.make_params().unwrap();
    model.guess(&x, &y, &mut params);

    // 1. Unweighted OLS (`scale_covar = true`):
    // - goodness-of-fit chi-square p_value is None (unknown noise variance)
    // - 95% confidence_interval uses Student-t(dof = 3): t_{0.975, 3} = 3.182446305283708
    let rep_ols = model.fit(&params, &x, &y).run().unwrap();
    assert_eq!(rep_ols.dof, 3);
    assert_eq!(rep_ols.p_value, None);

    let se_slope = rep_ols.stderr(lin.slope()).unwrap();
    let slope_val = rep_ols.value(lin.slope()).unwrap();
    let (lo_95, hi_95) = rep_ols.confidence_interval(lin.slope(), 0.95).unwrap();
    let (t_lo_95, t_hi_95) = rep_ols.student_t_interval(lin.slope(), 0.95).unwrap();
    let t_crit_df3 = 3.182_446_305_283_708;
    assert!((lo_95 - t_lo_95).abs() < 1e-12 && (hi_95 - t_hi_95).abs() < 1e-12);
    assert!(
        ((0.5 * (hi_95 - lo_95)) - t_crit_df3 * se_slope).abs() < 1e-10,
        "expected Student-t(3) half-width {}, got {}",
        t_crit_df3 * se_slope,
        0.5 * (hi_95 - lo_95)
    );

    // Parameter two-sided p-value against H0: slope = 0 is tiny, while against H0: slope = slope_val is 1.0
    let p_slope_zero = rep_ols.param_p_value(lin.slope()).unwrap().unwrap();
    assert!(p_slope_zero < 1e-3, "p_slope_zero={p_slope_zero}");
    let p_slope_self = rep_ols
        .param_p_value_against(lin.slope(), slope_val)
        .unwrap()
        .unwrap();
    assert!((p_slope_self - 1.0).abs() < 1e-12);

    // Pointwise 95% confidence band matches eval_uncertainty_band at t_{0.975, 3}
    let (band_lo, band_hi) = rep_ols.eval_confidence_band(&x, 0.95).unwrap();
    let (ref_lo, ref_hi) = rep_ols.eval_uncertainty_band(&x, t_crit_df3).unwrap();
    for i in 0..x.len() {
        assert!((band_lo[i] - ref_lo[i]).abs() < 1e-10);
        assert!((band_hi[i] - ref_hi[i]).abs() < 1e-10);
    }

    // 2. Known-sigma WLS (`Weights::Sigma`, `scale_covar = false`):
    // Choose sigma_i so chisq == 3.0 == dof -> P(ChiSq(3) >= 3.0) = 0.3916251762710877
    let sigma_unit = (rep_ols.rss / 3.0).sqrt();
    let sigmas = vec![sigma_unit; x.len()];
    let rep_wls = model
        .fit(&params, &x, &y)
        .weights(Weights::Sigma(sigmas))
        .run()
        .unwrap();
    assert!((rep_wls.chisq - 3.0).abs() < 1e-10);
    let gof_p = rep_wls.p_value.expect("WLS with known sigma has GOF p_value");
    assert!(
        (gof_p - 0.391_625_176_271_087_7).abs() < 1e-11,
        "gof_p={gof_p}"
    );

    // Known-variance confidence_interval uses Normal z_{0.975} = 1.959963984540054,
    // while explicit student_t_interval still uses Student-t(3)
    let se_wls = rep_wls.stderr(lin.slope()).unwrap();
    let (z_lo, z_hi) = rep_wls.confidence_interval(lin.slope(), 0.95).unwrap();
    let z_crit = 1.959_963_984_540_054;
    assert!(((0.5 * (z_hi - z_lo)) - z_crit * se_wls).abs() < 1e-10);
    let (st_lo, st_hi) = rep_wls.student_t_interval(lin.slope(), 0.95).unwrap();
    assert!(((0.5 * (st_hi - st_lo)) - t_crit_df3 * se_wls).abs() < 1e-10);

    // 3. PoissonCash also populates exact asymptotic deviance chi-square p_value
    let rep_cash = model
        .fit(&params, &x, &y)
        .objective(Objective::PoissonCash)
        .run()
        .unwrap();
    assert!(rep_cash.p_value.is_some_and(|p| (0.0..=1.0).contains(&p)));
}

#[test]
fn nested_model_f_test_distinguishes_true_signal_from_overparameterization() {
    let x: Vec<f64> = (0..25).map(|i| i as f64).collect();
    // True Gaussian peak on constant baseline with small deterministic noise
    let y: Vec<f64> = x
        .iter()
        .enumerate()
        .map(|(i, &xi)| {
            let noise = ((i * 7 + 3) % 11) as f64 * 0.1 - 0.5;
            50.0 * (-0.5 * ((xi - 12.0) / 2.0).powi(2)).exp() + 10.0 + noise
        })
        .collect();

    // Restricted: Constant-only model (p = 1, dof = 24)
    let c = Constant::new("c_");
    let m_const = Model::from(c.clone());
    let mut p_const = m_const.make_params().unwrap();
    m_const.guess(&x, &y, &mut p_const);
    let rep_const = m_const.fit(&p_const, &x, &y).run().unwrap();

    // Full: Gaussian + Constant (p = 4, dof = 21)
    let g = Gaussian::new("g_");
    let m_peak = g.clone() + c.clone();
    let mut p_peak = m_peak.make_params().unwrap();
    p_peak.set(g.amplitude(), 45.0).unwrap().min(0.0).unwrap();
    p_peak.set(g.center(), 11.8).unwrap();
    p_peak.set(g.sigma(), 2.2).unwrap().min(0.2).unwrap();
    p_peak.set(c.c0(), 10.0).unwrap();
    let rep_peak = m_peak.fit(&p_peak, &x, &y).run().unwrap();

    let ft_signal = rep_peak.f_test(&rep_const).unwrap();
    assert_eq!(ft_signal.df_num, 3);
    assert_eq!(ft_signal.df_den, 21);
    assert!(ft_signal.f_stat > 500.0);
    assert!(ft_signal.p_value < 1e-15);

    // Compare Linear vs Quadratic on purely linear + orthogonal noise where c2 == 0
    let x_lin = [-2.0_f64, -1.0, 0.0, 1.0, 2.0, 3.0];
    let y_lin = [1.05_f64, 2.90, 5.10, 6.95, 9.00, 11.00];
    let m_lin = Model::from(Linear::new("l_"));
    let mut p_lin = m_lin.make_params().unwrap();
    m_lin.guess(&x_lin, &y_lin, &mut p_lin);
    let rep_lin = m_lin.fit(&p_lin, &x_lin, &y_lin).run().unwrap();

    let m_quad = Model::from(Quadratic::new("q_"));
    let mut p_quad = m_quad.make_params().unwrap();
    m_quad.guess(&x_lin, &y_lin, &mut p_quad);
    let rep_quad = m_quad.fit(&p_quad, &x_lin, &y_lin).run().unwrap();

    let ft_null = rep_quad.f_test(&rep_lin).unwrap();
    assert_eq!(ft_null.df_num, 1);
    assert_eq!(ft_null.df_den, 3);
    assert!(ft_null.p_value > 0.20, "noise quadratic p_value={}", ft_null.p_value);

    // Reversed nesting (restricted has fewer or equal dof) returns InvalidConfig
    assert!(rep_lin.f_test(&rep_quad).is_err());
}

#[test]
fn profile_ci_with_confidence_matches_exact_small_sample_f_and_joint_chi_square() {
    // On a strictly linear model (N = 5, p = 2, dof = 3), 1D profile CI with
    // `.with_confidence(0.95)` uses F_{1, 3}(0.95) == t_{0.975, 3}^2, so its bounds
    // must match `student_t_interval(..., 0.95)`!
    let lin = Linear::new("l_");
    let model = Model::from(lin.clone());
    let x = [0.0_f64, 1.0, 2.0, 3.0, 4.0];
    let y = [1.1_f64, 2.85, 5.05, 7.15, 8.85];

    let mut params = model.make_params().unwrap();
    model.guess(&x, &y, &mut params);
    let rep_ols = model.fit(&params, &x, &y).run().unwrap();

    let (t_lo, t_hi) = rep_ols.student_t_interval(lin.slope(), 0.95).unwrap();
    let prof_95 = rep_ols
        .profile_confidence_interval(
            lin.slope(),
            &x,
            &y,
            &ProfileOptions::default().with_confidence(0.95),
        )
        .unwrap();
    assert!((prof_95.confidence - 0.95).abs() < 1e-12);
    assert!(
        (prof_95.lower - t_lo).abs() < 1e-3 && (prof_95.upper - t_hi).abs() < 1e-3,
        "profile [{}, {}] vs exact Student-t [{t_lo}, {t_hi}]",
        prof_95.lower,
        prof_95.upper
    );

    // Joint 2-parameter simultaneous projection (`joint_params = 2`) under known sigma
    // uses ChiSquared(2).inverse_cdf(0.95) = 5.991464547107979 (> 3.8414588)
    let sigmas = vec![0.2; x.len()];
    let rep_wls = model
        .fit(&params, &x, &y)
        .weights(Weights::Sigma(sigmas.clone()))
        .run()
        .unwrap();
    let prof_1p = rep_wls
        .profile_confidence_interval(
            lin.slope(),
            &x,
            &y,
            &ProfileOptions::default()
                .with_weights(Weights::Sigma(sigmas.clone()))
                .with_confidence(0.95),
        )
        .unwrap();
    let prof_2p = rep_wls
        .profile_confidence_interval(
            lin.slope(),
            &x,
            &y,
            &ProfileOptions::default()
                .with_weights(Weights::Sigma(sigmas))
                .with_confidence(0.95)
                .with_joint_params(2),
        )
        .unwrap();
    assert!((prof_1p.critical_delta - 3.841_458_820_694_124).abs() < 1e-9);
    assert!((prof_2p.critical_delta - 5.991_464_547_107_979).abs() < 1e-9);
    assert!(prof_2p.lower < prof_1p.lower && prof_2p.upper > prof_1p.upper);
}

#[test]
fn covariance_ellipse_and_2d_profile_contour_grid_have_exact_f_and_chi2_thresholds() {
    // 1. Small-sample OLS linear model (dof = 3):
    // Every point on the 95% 2D covariance contour satisfies
    // d^T Cov_{2x2}^{-1} d == 2 * F_{2, 3}(0.95) = 2 * 9.552094495925785 = 19.10418899185157
    let lin = Linear::new("l_");
    let model = Model::from(lin.clone());
    let x = [0.0_f64, 1.0, 2.0, 3.0, 4.0];
    let y = [1.1_f64, 2.85, 5.05, 7.15, 8.85];
    let mut params = model.make_params().unwrap();
    model.guess(&x, &y, &mut params);
    let rep_ols = model.fit(&params, &x, &y).run().unwrap();

    let contour = rep_ols
        .covariance_contour(lin.slope(), lin.intercept(), 0.95, 32)
        .unwrap();
    assert_eq!(contour.points.len(), 32);
    let expected_crit_sq = 2.0 * 9.552_094_495_925_785;
    assert!(
        (contour.critical_sq - expected_crit_sq).abs() < 1e-9,
        "critical_sq={} vs {}",
        contour.critical_sq,
        expected_crit_sq
    );

    let cov = &rep_ols.covariance;
    let det = cov[(0, 0)] * cov[(1, 1)] - cov[(0, 1)] * cov[(1, 0)];
    for &(px, py) in &contour.points {
        let dx = px - contour.center_x;
        let dy = py - contour.center_y;
        let mahal = (cov[(1, 1)] * dx * dx - 2.0 * cov[(0, 1)] * dx * dy + cov[(0, 0)] * dy * dy) / det;
        assert!(
            (mahal - expected_crit_sq).abs() < 1e-9,
            "mahal={mahal} vs {expected_crit_sq}"
        );
    }

    // 2. Nonlinear 2D profile contour grid on Exponential + Constant (3 free params: A, k, c0):
    // Profiling (A, k) re-optimizes c0 at every node; minimum at best-fit is ~0,
    // and critical_delta under known sigma is ChiSquared(2).inverse_cdf(0.95) = 5.9914645471
    let exp_m = Exponential::new("e_");
    let cst_m = Constant::new("c_");
    let nl_model = exp_m.clone() + cst_m.clone();
    let xn: Vec<f64> = (0..15).map(|i| i as f64 * 0.5).collect();
    let yn: Vec<f64> = xn
        .iter()
        .map(|&xi| 20.0 * (-0.4 * xi).exp() + 3.0)
        .collect();
    let sigmas = vec![0.5; xn.len()];

    let mut p_nl = nl_model.make_params().unwrap();
    p_nl.set(exp_m.amplitude(), 18.0).unwrap().min(0.1).unwrap();
    p_nl.set(exp_m.decay(), 0.35).unwrap().min(1e-4).unwrap();
    p_nl.set(cst_m.c0(), 2.5).unwrap();

    let rep_nl = nl_model
        .fit(&p_nl, &xn, &yn)
        .weights(Weights::Sigma(sigmas.clone()))
        .run()
        .unwrap();
    let a_best = rep_nl.value(exp_m.amplitude()).unwrap();
    let k_best = rep_nl.value(exp_m.decay()).unwrap();
    let grid_a = [a_best - 4.0, a_best, a_best + 4.0];
    let grid_k = [k_best - 0.15, k_best, k_best + 0.15];

    let grid = rep_nl
        .profile_contour_grid(
            exp_m.amplitude(),
            exp_m.decay(),
            &xn,
            &yn,
            &grid_a,
            &grid_k,
            &ProfileOptions::default()
                .with_weights(Weights::Sigma(sigmas))
                .with_confidence(0.95),
        )
        .unwrap();
    assert_eq!(grid.delta_stat.len(), 3);
    assert_eq!(grid.delta_stat[1].len(), 3);
    assert!((grid.critical_delta - 5.991_464_547_107_979).abs() < 1e-9);
    // Center node (best-fit A, k) has ~0 delta statistic, outer corners exceed center
    assert!(grid.delta_stat[1][1] < 1e-8);
    assert!(grid.delta_stat[0][0] > grid.critical_delta);
    assert!(grid.delta_stat[2][2] > grid.critical_delta);
}

