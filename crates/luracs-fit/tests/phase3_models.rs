//! Phase 3 model catalog & profile-likelihood CI verification:
//! - Exact analytical vs central finite-difference Jacobians for every model
//! - Overflow-free `Bortel` evaluation down to `tau = 1e-6`
//! - Joint HPGe `Bortel + ErfcStep + Linear` ROI fit with tied step center/sigma
//! - `LogPolynomial` efficiency & `ResolutionCurve` FWHM calibration fits
//! - 1D `profile_confidence_interval` on OLS and `Objective::PoissonCash`

#![allow(clippy::cargo_common_metadata, clippy::multiple_crate_versions)]
#![allow(clippy::suboptimal_flops)]

use luracs_fit::models::{
    Bortel, Constant, ErfcStep, Exponential, Gaussian, Linear, LogPolynomial, LogisticStep,
    Lorentzian, Polynomial, PowerLaw, PseudoVoigt, Quadratic, ResolutionCurve,
};
use luracs_fit::{Component, EvalScratch, Model, Objective, ProfileOptions, Tie};

fn assert_component_jacobian<C: Component<f64>>(comp: C, x: &[f64], params: &[f64]) {
    let m = x.len();
    let k = params.len();
    let mut vals = vec![0.0; m];
    let mut jac = vec![0.0; m * k];
    assert!(
        comp.eval_and_jacobian_into(x, params, &mut vals, &mut jac),
        "{} must implement analytical Jacobian",
        comp.kind_name()
    );

    let mut vp = vec![0.0; m];
    let mut vm = vec![0.0; m];
    let mut work = params.to_vec();
    let eps = 1e-7;
    for j in 0..k {
        let p0 = params[j];
        let h = eps * p0.abs().max(1e-3);
        work[j] = p0 + h;
        comp.eval_into(x, &work, &mut vp);
        work[j] = p0 - h;
        comp.eval_into(x, &work, &mut vm);
        work[j] = p0;
        for i in 0..m {
            let fd = (vp[i] - vm[i]) / (2.0 * h);
            let exact = jac[j * m + i];
            assert!(
                (fd - exact).abs() < 1e-5 * exact.abs().max(1.0),
                "{} Jacobian mismatch at param={j}, i={i}: fd={fd}, exact={exact}",
                comp.kind_name()
            );
        }
    }
}

#[test]
fn all_phase3_models_have_exact_analytical_jacobians() {
    let x: Vec<f64> = (0..25).map(|i| 50.0 + i as f64 * 2.0).collect();

    // Bortel across normal tail and near-Gaussian overflow-stress regime (tau = 1e-5)
    assert_component_jacobian(Bortel::new("b_"), &x, &[250.0, 74.0, 2.5, 1.8]);
    let mut tiny_tau_out = vec![0.0; x.len()];
    Bortel::new("b_").eval_into(&x, &[250.0, 74.0, 2.5, 1e-5], &mut tiny_tau_out);
    assert!(tiny_tau_out.iter().all(|v| v.is_finite() && *v >= 0.0));

    assert_component_jacobian(Lorentzian::new("l_"), &x, &[120.0, 74.0, 3.0]);
    assert_component_jacobian(PseudoVoigt::new("v_"), &x, &[120.0, 74.0, 3.0, 0.4]);
    assert_component_jacobian(ErfcStep::new("es_"), &x, &[15.0, 74.0, 2.5]);
    assert_component_jacobian(LogisticStep::new("ls_"), &x, &[15.0, 74.0, 2.5]);
    assert_component_jacobian(Constant::new("c_"), &x, &[12.5]);
    assert_component_jacobian(Quadratic::new("q_").with_pivot(74.0), &x, &[10.0, -0.2, 0.01]);
    assert_component_jacobian(
        Polynomial::new("p_", 3).with_pivot(74.0),
        &x,
        &[10.0, -0.2, 0.01, -1e-4],
    );
    assert_component_jacobian(Exponential::new("e_"), &x, &[50.0, 0.02]);
    assert_component_jacobian(PowerLaw::new("pw_"), &x, &[100.0, -0.5]);
    assert_component_jacobian(
        LogPolynomial::new("lp_", 3),
        &x,
        &[-2.0, 0.4, -0.1, 0.005],
    );
    assert_component_jacobian(ResolutionCurve::new("r_"), &x, &[0.8, 0.002, 1e-6]);
}

#[test]
fn joint_bortel_plus_erfc_step_plus_linear_recovers_hpge_photopeak() {
    let pk = Bortel::new("p1_");
    let st = ErfcStep::new("s1_");
    let bkg = Linear::new("bkg_");
    let model = pk.clone() + st.clone() + bkg.clone();

    let x: Vec<f64> = (0..80).map(|i| 630.0 + i as f64 * 0.8).collect();
    let mut true_params = model.make_params().unwrap();
    true_params.set(pk.area(), 4500.0).unwrap();
    true_params.set(pk.center(), 661.7).unwrap();
    true_params.set(pk.sigma(), 1.4).unwrap();
    true_params.set(pk.tau(), 1.1).unwrap();
    true_params.set(st.step(), 35.0).unwrap();
    true_params.tie(st.center(), Tie::alias(pk.center())).unwrap();
    true_params.tie(st.sigma(), Tie::alias(pk.sigma())).unwrap();
    true_params.set(bkg.slope(), -0.04).unwrap();
    true_params.set(bkg.intercept(), 50.0).unwrap();

    let y = model.eval(&true_params, &x).unwrap();

    let mut init = model.make_params().unwrap();
    init.set(pk.area(), 3200.0).unwrap();
    init.set(pk.center(), 660.5).unwrap();
    init.set(pk.sigma(), 2.0).unwrap();
    init.set(pk.tau(), 0.6).unwrap();
    init.set(st.step(), 15.0).unwrap();
    init.tie(st.center(), Tie::alias(pk.center())).unwrap();
    init.tie(st.sigma(), Tie::alias(pk.sigma())).unwrap();
    init.set(bkg.slope(), 0.0).unwrap();
    init.set(bkg.intercept(), 25.0).unwrap();

    let report = model.fit(&init, &x, &y).run().unwrap();
    assert!(report.converged());
    assert!((report.value(pk.area()).unwrap() - 4500.0).abs() < 1e-2);
    assert!((report.value(pk.center()).unwrap() - 661.7).abs() < 1e-4);
    assert!((report.value(pk.sigma()).unwrap() - 1.4).abs() < 1e-4);
    assert!((report.value(pk.tau()).unwrap() - 1.1).abs() < 1e-4);
    assert!((report.value(st.step()).unwrap() - 35.0).abs() < 1e-3);
    // Verify derived centroid = mu - tau
    let centroid = report.derived(pk.centroid()).unwrap();
    assert!((centroid.value - (661.7 - 1.1)).abs() < 1e-4);
}

#[test]
fn detector_calibration_curves_log_polynomial_and_resolution_curve() {
    // 1. LogPolynomial efficiency curve
    let energies = [59.5, 122.1, 356.0, 511.0, 661.7, 1173.2, 1332.5, 1460.8, 2614.5];
    let eff = LogPolynomial::new("eff_", 3);
    let eff_model = Model::from(eff.clone());
    let mut eff_true = eff_model.make_params().unwrap();
    eff_true.set(eff.coeff(0), -18.0).unwrap();
    eff_true.set(eff.coeff(1), 8.2).unwrap();
    eff_true.set(eff.coeff(2), -1.35).unwrap();
    eff_true.set(eff.coeff(3), 0.065).unwrap();
    let y_eff = eff_model.eval(&eff_true, &energies).unwrap();

    let mut eff_init = eff_model.make_params().unwrap();
    eff_init.set(eff.coeff(0), -15.0).unwrap();
    eff_init.set(eff.coeff(1), 6.0).unwrap();
    eff_init.set(eff.coeff(2), -1.0).unwrap();
    eff_init.set(eff.coeff(3), 0.04).unwrap();
    let rep_eff = eff_model.fit(&eff_init, &energies, &y_eff).run().unwrap();
    assert!(rep_eff.converged());
    assert!(rep_eff.rss < 1e-12, "eff rss = {}", rep_eff.rss);
    assert!((rep_eff.value(eff.coeff(0)).unwrap() - (-18.0)).abs() < 1e-3);
    assert!((rep_eff.value(eff.coeff(1)).unwrap() - 8.2).abs() < 1e-3);

    // 2. ResolutionCurve FWHM(E) = sqrt(a + b*E + c*E^2)
    let res = ResolutionCurve::new("res_");
    let res_model = Model::from(res.clone());
    let y_res: Vec<f64> = energies
        .iter()
        .map(|&e| (0.64 + 0.0022 * e + 1.5e-7 * e * e).sqrt())
        .collect();
    let mut res_init = res_model.make_params().unwrap();
    res_init.set(res.a(), 1.0).unwrap();
    res_init.set(res.b(), 0.001).unwrap();
    res_init.set(res.c(), 1e-7).unwrap();

    let rep_res = res_model.fit(&res_init, &energies, &y_res).run().unwrap();
    assert!(rep_res.converged(), "reason={:?}", rep_res.termination);
    let a = rep_res.value(res.a()).unwrap();
    let b = rep_res.value(res.b()).unwrap();
    let c = rep_res.value(res.c()).unwrap();
    assert!(
        (a - 0.64).abs() < 1e-4,
        "a={a}, b={b}, c={c}, rss={}, iters={}, reason={:?}",
        rep_res.rss,
        rep_res.niter,
        rep_res.termination
    );
    assert!((b - 0.0022).abs() < 1e-6);
}

#[test]
fn profile_confidence_interval_brackets_best_fit_for_ols_and_poisson_cash() {
    let g = Gaussian::new("g_");
    let c = Constant::new("c_");
    let model = g.clone() + c.clone();

    let x: Vec<f64> = (0..35).map(|i| 85.0 + i as f64).collect();
    // Add deterministic slight jitter so RSS > 0 for OLS F-ratio profile
    let y: Vec<f64> = x
        .iter()
        .enumerate()
        .map(|(i, &xi)| {
            let jitter = if i % 2 == 0 { 0.8 } else { -0.8 };
            (40.0 * (-0.5 * ((xi - 102.0) / 2.2).powi(2)).exp() + 5.0 + jitter).max(0.5)
        })
        .collect();

    let mut params = model.make_params().unwrap();
    params.set(g.amplitude(), 35.0).unwrap().min(0.1).unwrap();
    params.set(g.center(), 101.5).unwrap();
    params.set(g.sigma(), 2.5).unwrap().min(0.3).unwrap();
    params.set(c.c0(), 5.0).unwrap().min(0.1).unwrap();

    // 1. Unweighted OLS profile CI agrees closely with Wald 1-sigma interval
    let rep_ols = model.fit(&params, &x, &y).run().unwrap();
    let ci_ols = rep_ols
        .profile_confidence_interval(g.center(), &x, &y, &ProfileOptions::default())
        .unwrap();
    let wald_err = rep_ols.stderr(g.center()).unwrap();
    assert!(ci_ols.lower < ci_ols.best && ci_ols.best < ci_ols.upper);
    let half_width = 0.5 * (ci_ols.upper - ci_ols.lower);
    assert!(
        (half_width - wald_err).abs() / wald_err < 0.15,
        "OLS profile half-width {half_width} vs Wald {wald_err}"
    );

    // 2. PoissonCash profile CI on amplitude
    let rep_cash = model
        .fit(&params, &x, &y)
        .objective(Objective::PoissonCash)
        .run()
        .unwrap();
    let ci_cash = rep_cash
        .profile_confidence_interval(
            g.amplitude(),
            &x,
            &y,
            &ProfileOptions {
                objective: Objective::PoissonCash,
                ..ProfileOptions::default()
            },
        )
        .unwrap();
    assert!(ci_cash.lower < ci_cash.best && ci_cash.best < ci_cash.upper);

    // Quick compile-check on EvalScratch reuse with Phase 3 models
    let compiled = model.compile(&params).unwrap();
    let mut sc = EvalScratch::new(&compiled, x.len());
    assert_eq!(
        compiled.eval(&mut sc, &x, compiled.initial_phi()).unwrap().len(),
        x.len()
    );
}
