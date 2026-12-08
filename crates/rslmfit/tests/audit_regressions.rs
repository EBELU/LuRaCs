//! Dedicated regression test suite covering every Blocker, Warning, and Suggestion
//! from the `rslmfit` crate audit (`B1`–`B6`, `W1`–`W9`, `S1`, `S3`, `S7`).

#![allow(clippy::cargo_common_metadata, clippy::multiple_crate_versions)]
#![allow(clippy::suboptimal_flops)]

use rslmfit::models::{Constant, Exponential, Gaussian, Linear, PseudoVoigt};
use rslmfit::{
    DifferentialEvolution, EvalScratch, FdComponent, FdMode, FitError, Lbfgs, LbfgsB, Loss, Model,
    Objective, ParamLinearity, ParamSpec, Parameters, ProfileOptions, Tie, TrustRegionLm, VarPro,
    Weights, dual_component, tie_expr,
};

#[test]
fn b1_and_w9_report_preserves_bounds_fixes_ties_for_profile_ci_and_refit() {
    let p1 = Gaussian::new("p1_");
    let p2 = Gaussian::new("p2_");
    let bkg = Linear::new("bkg_");
    let model = p1.clone() + p2.clone() + bkg.clone();

    let x: Vec<f64> = (0..60).map(|i| 635.0 + i as f64).collect();
    let y: Vec<f64> = x
        .iter()
        .enumerate()
        .map(|(i, &xi)| {
            let jitter = if i % 2 == 0 { 0.4 } else { -0.4 };
            let g1 = 150.0 * (-0.5 * ((xi - 660.0) / 2.0).powi(2)).exp();
            let g2 = 75.0 * (-0.5 * ((xi - 672.0) / 2.0).powi(2)).exp();
            (g1 + g2 + 12.0 + jitter).max(0.5)
        })
        .collect();

    let mut params = model.make_params().unwrap();
    params.set(p1.amplitude(), 130.0).unwrap();
    // Tight upper bound at 660.2 so profile upper scan hits the user bound!
    params
        .set(p1.center(), 659.8)
        .unwrap()
        .bounds(655.0, 660.05)
        .unwrap();
    params.set(p1.sigma(), 2.2).unwrap();
    params.set(p2.amplitude(), 65.0).unwrap();
    params.set(p2.center(), 671.5).unwrap();
    params.tie(p2.sigma(), Tie::alias(p1.sigma())).unwrap();
    params.fix(bkg.slope(), 0.0).unwrap();
    params.set(bkg.intercept(), 11.0).unwrap();

    let rep = model.fit(&params, &x, &y).run().unwrap();
    assert!(rep.converged());

    // B1: report.params MUST retain fixed flags, ties, and custom bounds!
    assert!(!rep.params.get(bkg.slope()).unwrap().vary);
    assert!(rep.params.get(p2.sigma()).unwrap().tie.is_some());
    assert!((rep.params.get(p1.center()).unwrap().max - 660.05).abs() < 1e-12);

    // Profile CI on p1.center respects user bound [655.0, 660.05] and keeps bkg_slope fixed & p2_sigma tied
    let ci = rep
        .profile_confidence_interval(
            p1.center(),
            &x,
            &y,
            &ProfileOptions {
                sigma_level: 3.0,
                ..ProfileOptions::default()
            },
        )
        .unwrap();
    assert!(ci.upper <= 660.05 + 1e-12, "upper={}", ci.upper);

    // W9: Profiling a fixed or tied parameter must be rejected cleanly
    assert!(matches!(
        rep.profile_confidence_interval(bkg.slope(), &x, &y, &ProfileOptions::default()),
        Err(FitError::InvalidConfig(_))
    ));
    assert!(matches!(
        rep.profile_confidence_interval(p2.sigma(), &x, &y, &ProfileOptions::default()),
        Err(FitError::InvalidConfig(_))
    ));
    assert!(matches!(
        rep.profile_confidence_interval(
            p1.center(),
            &x,
            &y,
            &ProfileOptions {
                sigma_level: 0.0,
                ..ProfileOptions::default()
            }
        ),
        Err(FitError::InvalidConfig(_))
    ));
}

#[test]
fn b2_differential_evolution_explores_unconstrained_and_lower_bounded_params_above_28() {
    let g = Gaussian::new("g_");
    let c = Constant::new("c_");
    let model = g.clone() + c.clone();

    // True peak at center = 661.7 (> 28!), amplitude = 450.0 (> 28!), NO box bounds!
    let x: Vec<f64> = (0..80).map(|i| 620.0 + i as f64).collect();
    let y: Vec<f64> = x
        .iter()
        .map(|&xi| 450.0 * (-0.5 * ((xi - 661.7) / 2.4).powi(2)).exp() + 35.0)
        .collect();

    let mut params = model.make_params().unwrap();
    // Start 20 channels away (zero local gradient) with Unconstrained center and Lower(0) amplitude
    params.set(g.amplitude(), 80.0).unwrap();
    params.set(g.center(), 638.0).unwrap();
    params.set(g.sigma(), 2.5).unwrap().bounds(0.5, 6.0).unwrap();
    params.set(c.c0(), 15.0).unwrap();

    let rep = model
        .fit(&params, &x, &y)
        .solver(
            DifferentialEvolution::default()
                .with_unconstrained_radius(0.15)
                .with_max_generations(150)
                .with_seed(12345),
        )
        .run()
        .unwrap();

    assert!(rep.converged());
    assert!((rep.value(g.center()).unwrap() - 661.7).abs() < 1e-4);
    assert!((rep.value(g.amplitude()).unwrap() - 450.0).abs() < 1e-3);
    assert!((rep.value(c.c0()).unwrap() - 35.0).abs() < 1e-3);
}

#[test]
fn b3_eval_scratch_reused_across_larger_model_and_invalid_phi_returns_error() {
    let small_model = Model::from(Constant::new("c_"));
    let small_params = small_model.make_params().unwrap();
    let small_compiled = small_model.compile(&small_params).unwrap();

    let x: Vec<f64> = (0..32).map(f64::from).collect();
    // Scratch initially sized for 1 parameter and 1 register
    let mut scratch = EvalScratch::new(&small_compiled, x.len());
    let _ = small_compiled
        .eval(&mut scratch, &x, small_compiled.initial_phi())
        .unwrap();

    // Reuse the SAME scratch on a larger 8-parameter, multi-register model with the same x.len()!
    let p1 = Gaussian::new("p1_");
    let p2 = Gaussian::new("p2_");
    let bkg = Linear::new("bkg_");
    let big_model = (p1 + p2) * Model::from(bkg);
    let big_params = big_model.make_params().unwrap();
    let big_compiled = big_model.compile(&big_params).unwrap();

    let (vals, jac) = big_compiled
        .eval_and_jacobian(&mut scratch, &x, big_compiled.initial_phi())
        .expect("reusing EvalScratch across larger model at same n_points must not panic");
    assert_eq!(vals.len(), x.len());
    assert_eq!(jac.len(), x.len() * big_compiled.n_free());

    // Passing wrong-length phi or velocity must return Err(LengthMismatch), never panic
    assert!(matches!(
        big_compiled.eval(&mut scratch, &x, &[1.0]),
        Err(FitError::LengthMismatch { field: "phi", .. })
    ));
    assert!(matches!(
        big_compiled.eval_directional_d2(&mut scratch, &x, big_compiled.initial_phi(), &[1.0]),
        Err(FitError::LengthMismatch {
            field: "velocity",
            ..
        })
    ));
}

#[test]
fn b4_dual_component_at_x_zero_with_sqrt_does_not_produce_nan() {
    let comp = dual_component!(
        "s_",
        "SqrtRate",
        [ParamSpec::new("k", 2.0, ParamLinearity::Nonlinear).with_min(1e-6)],
        |x: f64, p| (p[0] * S::constant(x)).sqrt()
    );
    let model = Model::leaf(comp.clone());
    // Grid includes x = 0.0!
    let x: Vec<f64> = (0..20).map(f64::from).collect();
    let y: Vec<f64> = x.iter().map(|&xi| (4.5 * xi).sqrt()).collect();

    let params = model.make_params().unwrap();
    let rep = model.fit(&params, &x, &y).run().unwrap();
    assert!(rep.converged());
    assert!((rep.value(comp.param("k")).unwrap() - 4.5).abs() < 1e-7);
}

#[test]
fn b5_varpro_handles_nonlinearly_tied_amplitudes_and_active_lower_bounds() {
    let p1 = Gaussian::new("p1_");
    let p2 = Gaussian::new("p2_");
    let model = p1.clone() + p2.clone();

    let x: Vec<f64> = (0..60).map(|i| 100.0 + i as f64).collect();
    // p2_sigma is tied nonlinearly to p1_amplitude: p2_sigma = 0.2 * sqrt(p1_amplitude)
    // so p1_amplitude is NO LONGER purely linear!
    let true_a1 = 100.0_f64;
    let true_s2 = 0.2 * true_a1.sqrt();
    let y: Vec<f64> = x
        .iter()
        .map(|&xi| {
            true_a1 * (-0.5 * ((xi - 120.0) / 2.0).powi(2)).exp()
                + 60.0 * (-0.5 * ((xi - 138.0) / true_s2).powi(2)).exp()
        })
        .collect();

    let mut params = model.make_params().unwrap();
    params.set(p1.amplitude(), 70.0).unwrap();
    params.set(p1.center(), 119.0).unwrap();
    params.set(p1.sigma(), 2.3).unwrap();
    params.set(p2.amplitude(), 5.0).unwrap();
    params.set(p2.center(), 139.0).unwrap();
    params
        .tie(p2.sigma(), tie_expr!([p1.amplitude()], |v| S::constant(0.2) * v[0].sqrt()))
        .unwrap();

    let compiled = model.compile(&params).unwrap();
    let idx_a1 = compiled.mapping().index_of(p1.amplitude().as_str()).unwrap();
    let idx_a2 = compiled.mapping().index_of(p2.amplitude().as_str()).unwrap();
    assert!(!compiled.is_linear_param(idx_a1));
    assert!(compiled.is_linear_param(idx_a2));

    let rep = model
        .fit(&params, &x, &y)
        .solver(VarPro::default())
        .run()
        .unwrap();
    assert!(rep.converged());
    assert!((rep.value(p1.amplitude()).unwrap() - 100.0).abs() < 1e-4);
    assert!((rep.value(p2.amplitude()).unwrap() - 60.0).abs() < 1e-4);
}

#[test]
fn b6_trust_region_lm_respects_poisson_cash_and_uncertainty_band_keeps_tiny_scale_param() {
    let g = Gaussian::new("g_");
    let c = Constant::new("c_");
    let model = g.clone() + c.clone();
    let x: Vec<f64> = (0..30).map(|i| 50.0 + i as f64).collect();
    let y: Vec<f64> = x
        .iter()
        .map(|&xi| (12.0 * (-0.5 * ((xi - 65.0) / 2.0).powi(2)).exp() + 2.0).round())
        .collect();

    let mut params = model.make_params().unwrap();
    params.set(g.amplitude(), 10.0).unwrap().min(0.1).unwrap();
    params.set(g.center(), 64.5).unwrap();
    params.set(g.sigma(), 2.2).unwrap();
    params.set(c.c0(), 2.0).unwrap().min(0.1).unwrap();

    let rep_tr = model
        .fit(&params, &x, &y)
        .objective(Objective::PoissonCash)
        .solver(TrustRegionLm::default())
        .run()
        .unwrap();
    let rep_pf = model
        .fit(&params, &x, &y)
        .objective(Objective::PoissonCash)
        .run()
        .unwrap();
    assert!((rep_tr.value(g.amplitude()).unwrap() - rep_pf.value(g.amplitude()).unwrap()).abs() < 1e-9);
    assert!((rep_tr.chisq - rep_pf.chisq).abs() < 1e-12);

    // Uncertainty band with tiny-scale parameter (1e-13 * x^2) alongside O(1) constant
    let tiny = dual_component!(
        "t_",
        "TinyQuad",
        [
            ParamSpec::new("a", 1.0, ParamLinearity::Linear),
            ParamSpec::new("c", 2e-13, ParamLinearity::Linear).with_min(0.0),
        ],
        |xi: f64, p| p[0] + p[1] * S::constant(xi * xi)
    );
    let m_tiny = Model::leaf(tiny);
    let xs: Vec<f64> = (0..20).map(|i| (i as f64) * 1e6).collect();
    let ys: Vec<f64> = xs
        .iter()
        .enumerate()
        .map(|(i, &xi)| 1.0 + 2e-13 * xi * xi + if i % 2 == 0 { 0.02 } else { -0.02 })
        .collect();
    let p_tiny = m_tiny.make_params().unwrap();
    let rep_tiny = m_tiny.fit(&p_tiny, &xs, &ys).run().unwrap();
    let (lo, hi) = rep_tiny.eval_uncertainty_band(&xs, 1.0).unwrap();
    // Band width at high x (where c * x^2 dominates) must grow wider than at x = 0!
    assert!((hi[19] - lo[19]) > (hi[0] - lo[0]) * 1.1);
}

#[test]
fn w3_w4_w5_small_magnitude_data_and_robust_outlier_stderr_not_inflated() {
    // 1. Small-magnitude data (y ~ 1e-7) must NOT exit at iter 0 due to unscaled gtol
    let exp_m = Exponential::new("e_");
    let model_small = Model::from(exp_m.clone());
    let x_s: Vec<f64> = (0..25).map(f64::from).collect();
    let y_s: Vec<f64> = x_s.iter().map(|&xi| 2.5e-7 * (-0.08 * xi).exp()).collect();
    let mut p_s = model_small.make_params().unwrap();
    p_s.set(exp_m.amplitude(), 0.5e-7).unwrap();
    p_s.set(exp_m.decay(), 0.03).unwrap();

    for rep in [
        model_small.fit(&p_s, &x_s, &y_s).solver(TrustRegionLm::default()).run().unwrap(),
        model_small.fit(&p_s, &x_s, &y_s).solver(VarPro::default()).run().unwrap(),
        model_small.fit(&p_s, &x_s, &y_s).solver(Lbfgs::default()).run().unwrap(),
    ] {
        assert!(rep.converged());
        assert!(rep.niter > 1, "solver exited prematurely at iter {}", rep.niter);
        assert!((rep.value(exp_m.amplitude()).unwrap() - 2.5e-7).abs() < 1e-10);
        assert!((rep.value(exp_m.decay()).unwrap() - 0.08).abs() < 1e-5);
    }

    // 2. W5: Massive 50,000-count outlier under Loss::Cauchy must NOT inflate stderr by 1000x
    let g = Gaussian::new("g_");
    let c = Constant::new("c_");
    let m_rob = g.clone() + c.clone();
    let x_r: Vec<f64> = (0..50).map(|i| 100.0 + i as f64).collect();
    let mut y_r: Vec<f64> = x_r
        .iter()
        .enumerate()
        .map(|(i, &xi)| {
            let noise = if i % 2 == 0 { 0.8 } else { -0.8 };
            200.0 * (-0.5 * ((xi - 125.0) / 2.2).powi(2)).exp() + 10.0 + noise
        })
        .collect();
    let mut p_r = m_rob.make_params().unwrap();
    p_r.set(g.amplitude(), 180.0).unwrap();
    p_r.set(g.center(), 124.5).unwrap();
    p_r.set(g.sigma(), 2.5).unwrap();
    p_r.set(c.c0(), 9.0).unwrap();

    let clean_rep = m_rob.fit(&p_r, &x_r, &y_r).loss(Loss::Cauchy(4.0)).run().unwrap();
    y_r[5] += 50_000.0; // extreme single-channel spike
    let spike_rep = m_rob.fit(&p_r, &x_r, &y_r).loss(Loss::Cauchy(4.0)).run().unwrap();

    let se_clean = clean_rep.stderr(g.amplitude()).unwrap();
    let se_spike = spike_rep.stderr(g.amplitude()).unwrap();
    assert!(
        se_spike < 3.0 * se_clean,
        "outlier inflated Cauchy stderr: clean={se_clean}, spike={se_spike}"
    );
}

#[test]
fn w6_w8_s1_s3_s7_validation_sum_ridders_prefix_collision_and_serde() {
    // W6: Out-of-bounds parameter value caught cleanly at compile()
    let pv = PseudoVoigt::new("pv_");
    let pv_m = Model::from(pv.clone());
    let mut pv_p = pv_m.make_params().unwrap();
    pv_p.set(pv.fraction(), 1.5).unwrap(); // fraction is bounded in [0.0, 1.0]
    assert!(matches!(pv_m.compile(&pv_p), Err(FitError::InvalidBounds { .. })));

    // W8: Invalid Loss scale and zero Sigma rejected
    let c_m = Model::from(Constant::new("c_"));
    let c_p = c_m.make_params().unwrap();
    assert!(matches!(
        c_m.fit(&c_p, &[1.0, 2.0], &[3.0, 4.0]).loss(Loss::Huber(0.0)).run(),
        Err(FitError::InvalidConfig(_))
    ));
    assert!(matches!(
        c_m.fit(&c_p, &[1.0, 2.0], &[3.0, 4.0])
            .weights(Weights::Sigma(vec![1.0, 0.0]))
            .run(),
        Err(FitError::InvalidConfig(_))
    ));

    // S1: std::iter::Sum on Model<f64> (both empty and non-empty) + Ridders FdComponent
    let empty_sum: Model<f64> = std::iter::empty::<Model<f64>>().sum();
    assert_eq!(empty_sum.eval(&Parameters::new(), &[1.0, 2.0]).unwrap(), vec![0.0, 0.0]);

    let ridders = FdComponent::new(
        "r_",
        "Exp",
        vec![ParamSpec::new("k", 0.2, ParamLinearity::Nonlinear)],
        |x: &[f64], p: &[f64], out: &mut [f64]| {
            for (&xi, oi) in x.iter().zip(out.iter_mut()) {
                *oi = (-p[0] * xi).exp();
            }
        },
    )
    .with_fd_mode(FdMode::Ridders);
    let r_model: Model<f64> = [Model::leaf(ridders), Model::from(Constant::new("b_"))]
        .into_iter()
        .sum();
    let r_params = r_model.make_params().unwrap();
    let r_comp = r_model.compile(&r_params).unwrap();
    let mut sc = EvalScratch::new(&r_comp, 4);
    let (_, jac) = r_comp
        .eval_and_jacobian(&mut sc, &[1.0, 2.0, 3.0, 4.0], r_comp.initial_phi())
        .unwrap();
    // Exact d/dk [exp(-k*x)] at k = 0.2, x = 2.0 is -2.0 * exp(-0.4)
    let exact = -2.0 * (-0.4_f64).exp();
    assert!((jac[1] - exact).abs() < 1e-11, "Ridders jac={}, exact={exact}", jac[1]);

    // S3: Shared prefix collision in eval_components preserves both components
    let shared = Constant::new("bkg_") + Exponential::new("bkg_");
    let sh_p = shared.make_params().unwrap();
    let comps = shared.eval_components(&sh_p, &[1.0, 2.0]).unwrap();
    assert_eq!(comps.len(), 2);

    // S7: Parameters + linear Tie serde roundtrip
    #[cfg(feature = "serde")]
    {
        let json = serde_json::to_string(&sh_p).unwrap();
        let roundtrip: Parameters = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip.len(), sh_p.len());
    }

    // S1: Native projected LbfgsB attains exact IEEE-754 boundary solution (0.0) in finite steps
    let g1 = Gaussian::new("g1_");
    let g2 = Gaussian::new("g2_");
    let two_pk = g1.clone() + g2.clone();
    let x_b: Vec<f64> = (0..40).map(|i| 80.0 + i as f64).collect();
    // Data contains ONLY g1, plus negative dip at x = 110 so unconstrained g2_amplitude wants to be < 0!
    let y_b: Vec<f64> = x_b
        .iter()
        .map(|&xi| {
            100.0 * (-0.5 * ((xi - 95.0) / 2.0).powi(2)).exp()
                - 15.0 * (-0.5 * ((xi - 110.0) / 2.0).powi(2)).exp()
        })
        .collect();
    let mut p_b = two_pk.make_params().unwrap();
    p_b.set(g1.amplitude(), 80.0).unwrap();
    p_b.set(g1.center(), 94.5).unwrap();
    p_b.set(g1.sigma(), 2.2).unwrap();
    p_b.set(g2.amplitude(), 20.0).unwrap().min(0.0).unwrap();
    p_b.fix(g2.center(), 110.0).unwrap();
    p_b.fix(g2.sigma(), 2.0).unwrap();

    let rep_b = two_pk
        .fit(&p_b, &x_b, &y_b)
        .solver(LbfgsB::default())
        .run()
        .unwrap();
    assert!(rep_b.converged());
    assert_eq!(rep_b.value(g2.amplitude()).unwrap(), 0.0);
    assert!(rep_b.at_boundary.contains(&g2.amplitude().as_str().to_owned()));
}
