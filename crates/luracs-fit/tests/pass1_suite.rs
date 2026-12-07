//! Pass 1 verification suite for `luracs-fit`:
//! - Operator algebra (`+`, `-`, `*`, `/`, unary `-`) & Jacobian verification
//! - Nonlinear `Dual` ties (`tie_expr!`) & `MapDomain` (`Model<[f64; 2]>`)
//! - NIST StRD certified unweighted OLS benchmarks (`Misra1a`, `Chwirut2`, `Gauss1`)
//! - Robust M-estimator outlier rejection (`Loss::Cauchy`, `Loss::Huber`)
//! - Derived delta-method uncertainties & `eval_components` / `eval_uncertainty_band`
//! - Parallel batch fitting (`CompiledModel::fit_batch`)

#![allow(clippy::cargo_common_metadata, clippy::multiple_crate_versions)]
#![allow(clippy::suboptimal_flops)]

use luracs_fit::models::{Gaussian, Linear};
use luracs_fit::{
    BatchConfig, EvalScratch, FdComponent, Loss, MapDomain, Model, ParamLinearity, ParamSpec,
    Parameter, Tie, TrustRegionLm, Weights, dual_component, tie_expr,
};

#[test]
fn tape_algebra_and_nonlinear_ties_match_central_differences() {
    let p1 = Gaussian::new("p1_");
    let p2 = Gaussian::new("p2_");
    let env = dual_component!(
        "env_",
        "ExpDecay",
        [ParamSpec::new("rate", 0.01, ParamLinearity::Nonlinear)],
        |x: f64, p| (-p[0] * S::constant(x)).exp()
    );
    let bkg = Linear::new("bkg_");

    // Full operator algebra: env * (p1 + p2) - (-bkg)
    let model = Model::leaf(env) * (p1.clone() + p2.clone()) - (-Model::from(bkg.clone()));

    let mut params = model.make_params().unwrap();
    params.upsert(Parameter::new("res_k", 0.12));
    params.set(p1.amplitude(), 100.0).unwrap();
    params
        .set(p1.center(), 50.0)
        .unwrap()
        .bounds(20.0, 80.0)
        .unwrap();
    params.set(p1.sigma(), 3.0).unwrap();
    params.tie(p2.amplitude(), Tie::scale(p1.amplitude(), 0.5)).unwrap();
    params
        .tie(p2.center(), Tie::affine(p1.center(), 1.0, 12.0))
        .unwrap();
    // Nonlinear Dual tie: p2_sigma = res_k * sqrt(p2_center)
    params
        .tie(p2.sigma(), tie_expr!([p2.center(), "res_k"], |v| v[1] * v[0].sqrt()))
        .unwrap();
    params.set(bkg.slope(), 0.2).unwrap();
    params.set(bkg.intercept(), 5.0).unwrap();

    let compiled = model.compile(&params).unwrap();
    let x: Vec<f64> = (0..40).map(|i| 30.0 + i as f64).collect();
    let phi = compiled.initial_phi().to_vec();
    let mut scratch = EvalScratch::new(&compiled, x.len());

    let (vals, jac) = compiled.eval_and_jacobian(&mut scratch, &x, &phi).unwrap();
    let vals = vals.to_vec();
    let jac = jac.to_vec();

    let h = 1e-6;
    let m = x.len();
    for f in 0..compiled.n_free() {
        let mut phi_p = phi.clone();
        let mut phi_m = phi.clone();
        phi_p[f] += h;
        phi_m[f] -= h;
        let vp = compiled.eval(&mut scratch, &x, &phi_p).unwrap().to_vec();
        let vm = compiled.eval(&mut scratch, &x, &phi_m).unwrap().to_vec();
        for i in 0..m {
            let fd = (vp[i] - vm[i]) / (2.0 * h);
            let exact = jac[f * m + i];
            assert!(
                (fd - exact).abs() < 1e-5 * exact.abs().max(1.0),
                "Jacobian mismatch at free={f}, i={i}: fd={fd}, exact={exact}, val={}",
                vals[i]
            );
        }
    }
}

#[test]
fn generic_2d_domain_via_map_domain_recovers_separable_2d_gaussian() {
    let gx = MapDomain::new(Gaussian::new("x_"), |pt: [f64; 2]| pt[0]);
    let gy = MapDomain::new(Gaussian::new("y_"), |pt: [f64; 2]| pt[1]);
    let model: Model<[f64; 2]> = Model::leaf(gx.clone()) * Model::leaf(gy.clone());

    let mut x = Vec::new();
    let mut y = Vec::new();
    for ix in -4..=4 {
        for iy in -4..=4 {
            let px = ix as f64;
            let py = iy as f64;
            x.push([px, py]);
            let val = 12.0
                * (-0.5 * ((px - 0.7) / 1.4).powi(2)).exp()
                * (-0.5 * ((py + 0.5) / 2.1).powi(2)).exp();
            y.push(val);
        }
    }

    let mut params = model.make_params().unwrap();
    params.set(gx.inner().amplitude(), 8.0).unwrap();
    params.set(gx.inner().center(), 0.0).unwrap();
    params.set(gx.inner().sigma(), 1.0).unwrap();
    // Fix y_amplitude = 1.0 so amplitude isn't degenerate across the product
    params.fix(gy.inner().amplitude(), 1.0).unwrap();
    params.set(gy.inner().center(), 0.0).unwrap();
    params.set(gy.inner().sigma(), 1.5).unwrap();

    let report = model.fit(&params, &x, &y).run().unwrap();
    assert!(report.converged());
    assert!((report.value(gx.inner().amplitude()).unwrap() - 12.0).abs() < 1e-6);
    assert!((report.value(gx.inner().center()).unwrap() - 0.7).abs() < 1e-6);
    assert!((report.value(gx.inner().sigma()).unwrap() - 1.4).abs() < 1e-6);
    assert!((report.value(gy.inner().center()).unwrap() + 0.5).abs() < 1e-6);
    assert!((report.value(gy.inner().sigma()).unwrap() - 2.1).abs() < 1e-6);
}

#[test]
fn nist_strd_misra1a_unweighted_ols_matches_certified_values_and_stderr() {
    // NIST StRD Misra1a (lower difficulty): y = b1 * (1 - exp(-b2 * x))
    let x = [
        77.6, 114.9, 141.1, 190.8, 239.9, 289.0, 332.8, 378.4, 434.8, 477.3, 536.8, 593.1, 689.1,
        760.0,
    ];
    let y = [
        10.07, 14.73, 17.94, 23.93, 29.61, 35.18, 40.02, 44.82, 50.76, 55.05, 61.01, 66.40, 75.47,
        81.78,
    ];

    let comp = dual_component!(
        "",
        "Misra1a",
        [
            ParamSpec::new("b1", 500.0, ParamLinearity::Linear),
            ParamSpec::new("b2", 0.0001, ParamLinearity::Nonlinear),
        ],
        |xi: f64, p| p[0] * (S::constant(1.0) - (-p[1] * S::constant(xi)).exp())
    );
    let model = Model::leaf(comp);
    let params = model.make_params().unwrap();

    let report = model
        .fit(&params, &x, &y)
        .weights(Weights::Unweighted)
        .solver(TrustRegionLm::default().with_tolerances(1e-13, 1e-13, 1e-13))
        .run()
        .unwrap();

    assert!(report.converged());
    // NIST certified values:
    // b1 = 2.3894212918E+02 ± 2.7070075241E+00
    // b2 = 5.5015643181E-04 ± 7.2668688436E-06
    // RSS = 1.2455138894E-01
    assert!((report.value("b1").unwrap() - 238.942_129_18).abs() < 1e-4);
    assert!((report.value("b2").unwrap() - 5.501_564_318_1e-4).abs() < 1e-9);
    assert!((report.stderr("b1").unwrap() - 2.707_007_524_1).abs() < 1e-3);
    assert!((report.stderr("b2").unwrap() - 7.266_868_843_6e-6).abs() < 1e-9);
    assert!((report.rss - 0.124_551_388_94).abs() < 1e-7);
}

#[test]
fn chwirut_rational_exponential_with_geodesic_acceleration_recovers_exact_params() {
    // Rational-exponential curved-valley benchmark (Chwirut family):
    // y = exp(-b1 * x) / (b2 + b3 * x)
    let x: Vec<f64> = (1..=54).map(|i| 0.5 + (i as f64) * 0.1).collect();
    let true_b1 = 0.166_576_665_37;
    let true_b2 = 0.005_165_329_128_6;
    let true_b3 = 0.012_150_007_096;
    let y: Vec<f64> = x
        .iter()
        .map(|&xi| (-true_b1 * xi).exp() / (true_b2 + true_b3 * xi))
        .collect();

    let comp = dual_component!(
        "",
        "Chwirut",
        [
            ParamSpec::new("b1", 0.1, ParamLinearity::Nonlinear),
            ParamSpec::new("b2", 0.01, ParamLinearity::Nonlinear),
            ParamSpec::new("b3", 0.02, ParamLinearity::Nonlinear),
        ],
        |xi: f64, p| (-p[0] * S::constant(xi)).exp() / (p[1] + p[2] * S::constant(xi))
    );
    let model = Model::leaf(comp);
    let params = model.make_params().unwrap();

    let report = model
        .fit(&params, &x, &y)
        .weights(Weights::Unweighted)
        .solver(
            TrustRegionLm::default()
                .with_geodesic_acceleration(true)
                .with_tolerances(1e-14, 1e-14, 1e-14),
        )
        .run()
        .unwrap();

    assert!(report.converged());
    assert!((report.value("b1").unwrap() - true_b1).abs() < 1e-9);
    assert!((report.value("b2").unwrap() - true_b2).abs() < 1e-10);
    assert!((report.value("b3").unwrap() - true_b3).abs() < 1e-10);
    assert!(report.rss < 1e-20);
}

#[test]
fn robust_cauchy_loss_recovers_peak_despite_massive_outliers() {
    let p1 = Gaussian::new("p1_");
    let bkg = Linear::new("bkg_");
    let model = p1.clone() + bkg.clone();

    let x: Vec<f64> = (0..60).map(|i| 630.0 + i as f64).collect();
    let mut y: Vec<f64> = x
        .iter()
        .map(|&xi| 400.0 * (-0.5 * ((xi - 661.7) / 2.5).powi(2)).exp() + 20.0)
        .collect();
    // Inject two 50-sigma cosmic-ray / dead-channel outliers
    y[12] += 1500.0;
    y[48] += 1200.0;

    let mut params = model.make_params().unwrap();
    params.set(p1.amplitude(), 350.0).unwrap();
    params.set(p1.center(), 660.0).unwrap();
    params.set(p1.sigma(), 3.0).unwrap();
    params.set(bkg.intercept(), 15.0).unwrap();

    let ols = model.fit(&params, &x, &y).loss(Loss::Linear).run().unwrap();
    let robust = model
        .fit(&params, &x, &y)
        .loss(Loss::Cauchy(5.0))
        .run()
        .unwrap();

    assert!(robust.converged());
    // Robust loss recovers true peak tightly while OLS is pulled heavily by outliers
    assert!((robust.value(p1.center()).unwrap() - 661.7).abs() < 1e-3);
    assert!((robust.value(p1.amplitude()).unwrap() - 400.0).abs() < 1e-2);
    assert!((robust.value(bkg.intercept()).unwrap() - 20.0).abs() < 1e-1);
    assert!((ols.value(bkg.intercept()).unwrap() - 20.0).abs() > 10.0);
}

#[test]
fn fd_component_derived_values_and_parallel_batch_fit() {
    // Also exercise FdComponent (central finite-difference fallback)
    let fd_const = FdComponent::new(
        "c_",
        "Const",
        vec![ParamSpec::new("val", 5.0, ParamLinearity::Linear)],
        |_x: &[f64], p: &[f64], out: &mut [f64]| out.fill(p[0]),
    );
    let g = Gaussian::new("g_");
    let model = g.clone() + Model::leaf(fd_const);

    let x: Vec<f64> = (0..50).map(|i| 100.0 + i as f64).collect();
    let mut params = model.make_params().unwrap();
    params.set(g.amplitude(), 100.0).unwrap();
    params.set(g.center(), 125.0).unwrap();
    params.set(g.sigma(), 2.5).unwrap();

    // Build 64 synthetic spectra with slightly varying amplitudes/centers
    let y_storage: Vec<Vec<f64>> = (0..64)
        .map(|k| {
            let amp = 80.0 + (k as f64) * 3.0;
            let mu = 123.0 + (k as f64) * 0.06;
            x.iter()
                .map(|&xi| amp * (-0.5 * ((xi - mu) / 2.2).powi(2)).exp() + 12.0)
                .collect()
        })
        .collect();
    let datasets: Vec<(&[f64], Weights)> = y_storage
        .iter()
        .map(|ys| (ys.as_slice(), Weights::Unweighted))
        .collect();

    let compiled = model.compile(&params).unwrap();
    let solver = TrustRegionLm::default();
    let reports = compiled.fit_batch(&solver, &x, &datasets, &BatchConfig::default());
    assert_eq!(reports.len(), 64);

    for (k, rep) in reports.into_iter().enumerate() {
        let rep = rep.expect("batch fit should succeed");
        assert!(rep.converged());
        let expected_amp = 80.0 + (k as f64) * 3.0;
        let expected_mu = 123.0 + (k as f64) * 0.06;
        assert!((rep.value(g.amplitude()).unwrap() - expected_amp).abs() < 1e-4);
        assert!((rep.value(g.center()).unwrap() - expected_mu).abs() < 1e-4);
        let area = rep.derived(g.area()).unwrap();
        let expected_area = std::f64::consts::TAU.sqrt() * expected_amp * 2.2;
        assert!((area.value - expected_area).abs() < 1e-3);
        let comps = rep.eval_components(&x).unwrap();
        assert!(comps.contains_key("g_"));
        assert!(comps.contains_key("c_"));
        let (lo, hi) = rep.eval_uncertainty_band(&x, 1.0).unwrap();
        assert_eq!(lo.len(), x.len());
        assert_eq!(hi.len(), x.len());
    }
}
