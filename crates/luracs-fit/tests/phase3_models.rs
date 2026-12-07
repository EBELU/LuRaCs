//! Phase 3 model catalog & profile-likelihood CI verification:
//! - Exact analytical vs central finite-difference Jacobians for every model
//! - Overflow-free `Bortel` evaluation down to `tau = 1e-6`
//! - Joint HPGe `Bortel + ErfcStep + Linear` ROI fit with tied step center/sigma
//! - `LogPolynomial` efficiency & `ResolutionCurve` FWHM calibration fits
//! - 1D `profile_confidence_interval` on OLS and `Objective::PoissonCash`

#![allow(clippy::cargo_common_metadata, clippy::multiple_crate_versions)]
#![allow(clippy::suboptimal_flops)]

use luracs_fit::models::{
    BiExponential, Bortel, Chebyshev, Constant, ErfcStep, Exponential, Gaussian, Linear,
    LogPolynomial, LogisticStep, Lorentzian, Polynomial, PowerLaw, PseudoVoigt, Quadratic,
    ResolutionCurve, SplitGaussian, Voigt,
};
use luracs_fit::{Component, EvalScratch, Jet2, Model, Objective, ProfileOptions, Tie};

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
    assert_component_jacobian(Voigt::new("vg_"), &x, &[350.0, 74.0, 2.2, 1.4]);
    assert_component_jacobian(SplitGaussian::new("sg_"), &x, &[120.0, 74.3, 2.1, 3.7]);
    assert_component_jacobian(ErfcStep::new("es_"), &x, &[15.0, 74.0, 2.5]);
    assert_component_jacobian(LogisticStep::new("ls_"), &x, &[15.0, 74.0, 2.5]);
    assert_component_jacobian(Constant::new("c_"), &x, &[12.5]);
    assert_component_jacobian(Linear::new("ln_").with_pivot(74.0), &x, &[-0.15, 18.0]);
    assert_component_jacobian(Quadratic::new("q_").with_pivot(74.0), &x, &[10.0, -0.2, 0.01]);
    assert_component_jacobian(
        Polynomial::new("p_", 3).with_pivot(74.0),
        &x,
        &[10.0, -0.2, 0.01, -1e-4],
    );
    assert_component_jacobian(
        Chebyshev::new("ch_", 4).with_window(50.0, 98.0),
        &x,
        &[12.0, -2.5, 0.8, -0.3, 0.1],
    );
    assert_component_jacobian(Exponential::new("e_"), &x, &[50.0, 0.02]);
    assert_component_jacobian(BiExponential::new("be_"), &x, &[80.0, 0.06, 25.0, 0.012]);
    assert_component_jacobian(PowerLaw::new("pw_"), &x, &[100.0, -0.5]);
    assert_component_jacobian(
        LogPolynomial::new("lp_", 3).with_pivot(70.0),
        &x,
        &[-2.0, 0.4, -0.1, 0.005],
    );
    assert_component_jacobian(ResolutionCurve::new("r_"), &x, &[0.8, 0.002, 1e-6]);

    // Verify LogisticStep Jet2 stays finite even at extreme |x - mu| / width > 1000
    let mut jets_out = vec![Jet2::constant(0.0); 2];
    assert!(LogisticStep::new("ls_").eval_jet2_into(
        &[0.0, 1000.0],
        &[
            Jet2::new(10.0, 1.0, 0.0),
            Jet2::new(10.0, 0.5, 0.0),
            Jet2::new(0.5, 0.1, 0.0),
        ],
        &mut jets_out
    ));
    assert!(jets_out.iter().all(|j| j.val.is_finite() && j.d1.is_finite() && j.d2.is_finite()));

    // Verify Voigt Jet2 directional 2nd derivative matches central diff of exact 1st derivative
    let vg = Voigt::new("vg_");
    let p0 = [300.0_f64, 74.0, 2.2, 1.4];
    let vel = [1.0_f64, 0.3, -0.15, 0.2];
    let jets_in: Vec<Jet2> = p0
        .iter()
        .zip(vel.iter())
        .map(|(&p, &v)| Jet2::new(p, v, 0.0))
        .collect();
    let mut vg_jets = vec![Jet2::constant(0.0); x.len()];
    assert!(vg.eval_jet2_into(&x, &jets_in, &mut vg_jets));
    let h = 1e-5;
    let jets_p: Vec<Jet2> = p0
        .iter()
        .zip(vel.iter())
        .map(|(&p, &v)| Jet2::new(p + h * v, v, 0.0))
        .collect();
    let jets_m: Vec<Jet2> = p0
        .iter()
        .zip(vel.iter())
        .map(|(&p, &v)| Jet2::new(p - h * v, v, 0.0))
        .collect();
    let mut jp = vec![Jet2::constant(0.0); x.len()];
    let mut jm = vec![Jet2::constant(0.0); x.len()];
    vg.eval_jet2_into(&x, &jets_p, &mut jp);
    vg.eval_jet2_into(&x, &jets_m, &mut jm);
    for i in 0..x.len() {
        let fd_d2 = (jp[i].d1 - jm[i].d1) / (2.0 * h);
        assert!(
            (vg_jets[i].d2 - fd_d2).abs() < 1e-6 * fd_d2.abs().max(1.0),
            "Voigt Jet2 d2 mismatch at {i}: exact={}, fd={fd_d2}",
            vg_jets[i].d2
        );
    }

    // Verify arbitrary degree > 7 Polynomial works and out-of-bounds try_coeff returns None
    let p10 = Polynomial::new("hi_", 10);
    assert_eq!(p10.degree(), 10);
    assert!(p10.try_coeff(10).is_some());
    assert!(p10.try_coeff(11).is_none());
}

#[test]
fn voigt_split_gaussian_chebyshev_biexponential_and_auto_guess_converge() {
    let x: Vec<f64> = (0..90).map(|i| 100.0 + i as f64 * 0.8).collect();

    // 1. Exact Voigt + Chebyshev(3) continuum using .guess()
    let vg = Voigt::new("v_");
    let ch = Chebyshev::new("bkg_", 2).with_window(100.0, 171.2);
    let model = vg.clone() + ch.clone();

    let mut true_p = model.make_params().unwrap();
    true_p.set(vg.area(), 2400.0).unwrap();
    true_p.set(vg.center(), 136.0).unwrap();
    true_p.set(vg.sigma(), 1.8).unwrap();
    true_p.set(vg.gamma(), 1.1).unwrap();
    true_p.set(ch.coeff(0), 25.0).unwrap();
    true_p.set(ch.coeff(1), -4.0).unwrap();
    true_p.set(ch.coeff(2), 1.5).unwrap();
    let y = model.eval(&true_p, &x).unwrap();

    let mut init = model.make_params().unwrap();
    vg.guess(&x, &y, &mut init);
    init.set(ch.coeff(0), 20.0).unwrap();

    let rep = model.fit(&init, &x, &y).run().unwrap();
    assert!(rep.converged());
    assert!((rep.value(vg.area()).unwrap() - 2400.0).abs() < 1e-2);
    assert!((rep.value(vg.center()).unwrap() - 136.0).abs() < 1e-4);
    assert!((rep.value(vg.sigma()).unwrap() - 1.8).abs() < 1e-4);
    assert!((rep.value(vg.gamma()).unwrap() - 1.1).abs() < 1e-4);
    assert!(rep.derived(vg.fwhm()).unwrap().value > 4.0);

    // 2. SplitGaussian + BiExponential
    let sg = SplitGaussian::new("sg_");
    let sg_m = Model::from(sg.clone());
    let mut sg_true = sg_m.make_params().unwrap();
    sg_true.set(sg.amplitude(), 180.0).unwrap();
    sg_true.set(sg.center(), 136.0).unwrap();
    sg_true.set(sg.sigma_left(), 4.2).unwrap();
    sg_true.set(sg.sigma_right(), 1.9).unwrap();
    let y_sg = sg_m.eval(&sg_true, &x).unwrap();
    let mut sg_init = sg_m.make_params().unwrap();
    sg_m.guess(&x, &y_sg, &mut sg_init);
    let rep_sg = sg_m.fit(&sg_init, &x, &y_sg).run().unwrap();
    assert!(rep_sg.converged());
    assert!((rep_sg.value(sg.sigma_left()).unwrap() - 4.2).abs() < 1e-4);
    assert!((rep_sg.value(sg.sigma_right()).unwrap() - 1.9).abs() < 1e-4);
    assert!(rep_sg.derived(sg.area()).is_ok());

    let t: Vec<f64> = (0..60).map(|i| i as f64 * 0.5).collect();
    let be = BiExponential::new("be_");
    let be_m = Model::from(be.clone());
    let mut be_true = be_m.make_params().unwrap();
    be_true.set(be.amplitude_1(), 120.0).unwrap();
    be_true.set(be.decay_1(), 0.45).unwrap();
    be_true.set(be.amplitude_2(), 40.0).unwrap();
    be_true.set(be.decay_2(), 0.05).unwrap();
    let y_be = be_m.eval(&be_true, &t).unwrap();
    let mut be_init = be_m.make_params().unwrap();
    be_m.guess(&t, &y_be, &mut be_init);
    let rep_be = be_m.fit(&be_init, &t, &y_be).run().unwrap();
    assert!(rep_be.converged());
    assert!(rep_be.rss < 1e-16);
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
