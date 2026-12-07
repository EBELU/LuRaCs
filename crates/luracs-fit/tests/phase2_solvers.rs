//! Phase 2 solver suite verification:
//! - `PoissonFisher` (Cash C-stat) low-count Monte Carlo unbiasedness vs Neyman χ²
//! - `VarPro` Golub-Pereyra / Kaufman separable multiplet projection from 100× wrong linear guesses
//! - `Lbfgs` on both unweighted OLS and `Objective::PoissonCash`
//! - `NelderMead` derivative-free optimization with robust `Loss::Huber`
//! - `DifferentialEvolution` global search escaping zero-gradient local traps + local polish

#![allow(clippy::cargo_common_metadata, clippy::multiple_crate_versions)]
#![allow(clippy::suboptimal_flops)]

use luracs_fit::models::{Gaussian, Linear};
use luracs_fit::{
    DifferentialEvolution, Lbfgs, Loss, NelderMead, Objective, PoissonFisher, Tie, VarPro, Weights,
};

/// Minimal deterministic Knuth Poisson sampler for reproducible Monte Carlo tests.
struct SimpleRng(u64);

impl SimpleRng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }
    const fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1_u64 << 53) as f64))
    }
    fn poisson(&mut self, lambda: f64) -> f64 {
        let l = (-lambda).exp();
        let mut k = 0_u32;
        let mut p = 1.0_f64;
        loop {
            k += 1;
            p *= self.next_f64().max(1e-16);
            if p <= l {
                return f64::from(k - 1);
            }
        }
    }
}

#[test]
fn poisson_fisher_eliminates_low_count_neyman_bias_in_monte_carlo() {
    let g = Gaussian::new("g_");
    let bkg = Linear::new("bkg_");
    let model = g.clone() + bkg.clone();

    let x: Vec<f64> = (0..40).map(|i| 80.0 + i as f64).collect();
    let true_amp = 10.0;
    let true_mu = 100.0;
    let true_sig = 2.2;
    let true_bkg = 1.5;
    let true_area = std::f64::consts::TAU.sqrt() * true_amp * true_sig;

    let mean_y: Vec<f64> = x
        .iter()
        .map(|&xi| true_amp * (-0.5 * ((xi - true_mu) / true_sig).powi(2)).exp() + true_bkg)
        .collect();

    let mut params = model.make_params().unwrap();
    params.set(g.amplitude(), 8.0).unwrap().min(0.1).unwrap();
    params
        .set(g.center(), 99.5)
        .unwrap()
        .bounds(92.0, 108.0)
        .unwrap();
    params
        .set(g.sigma(), 2.5)
        .unwrap()
        .bounds(0.8, 6.0)
        .unwrap();
    params.fix(bkg.slope(), 0.0).unwrap();
    params
        .set(bkg.intercept(), 1.5)
        .unwrap()
        .bounds(0.05, 10.0)
        .unwrap();

    let mut rng = SimpleRng::new(0x00C0_FFEE_2026);
    let trials = 120;
    let mut cash_areas = Vec::with_capacity(trials);
    let mut neyman_areas = Vec::with_capacity(trials);

    for _ in 0..trials {
        let y: Vec<f64> = mean_y.iter().map(|&lam| rng.poisson(lam)).collect();

        if let Ok(rep_c) = model
            .fit(&params, &x, &y)
            .objective(Objective::PoissonCash)
            .run()
            && rep_c.converged()
        {
            cash_areas.push(rep_c.derived(g.area()).unwrap().value);
        }

        if let Ok(rep_n) = model
            .fit(&params, &x, &y)
            .weights(Weights::PoissonNeyman { floor: 1.0 })
            .run()
            && rep_n.converged()
        {
            neyman_areas.push(rep_n.derived(g.area()).unwrap().value);
        }
    }

    assert!(cash_areas.len() > 100);
    let mean_cash = cash_areas.iter().sum::<f64>() / (cash_areas.len() as f64);
    let mean_neyman = neyman_areas.iter().sum::<f64>() / (neyman_areas.len() as f64);

    let cash_rel_err = ((mean_cash - true_area) / true_area).abs();
    let neyman_rel_err = ((mean_neyman - true_area) / true_area).abs();

    // Cash C-stat should be unbiased (< 5% across 120 low-count trials) and beat Neyman chi2
    assert!(
        cash_rel_err < 0.05,
        "Cash mean area {mean_cash:.2} vs true {true_area:.2} (rel err {cash_rel_err:.3})"
    );
    assert!(
        cash_rel_err < neyman_rel_err,
        "Expected Cash ({mean_cash:.2}) closer to truth ({true_area:.2}) than Neyman ({mean_neyman:.2})"
    );
}

#[test]
fn varpro_projects_linear_params_from_terrible_initial_guesses() {
    let p1 = Gaussian::new("p1_");
    let p2 = Gaussian::new("p2_");
    let bkg = Linear::new("bkg_");
    let model = p1.clone() + p2.clone() + bkg.clone();

    let x: Vec<f64> = (0..80).map(|i| 630.0 + i as f64).collect();
    let y: Vec<f64> = x
        .iter()
        .map(|&xi| {
            650.0 * (-0.5 * ((xi - 661.7) / 2.3).powi(2)).exp()
                + 280.0 * (-0.5 * ((xi - 670.2) / 2.3).powi(2)).exp()
                - 0.15 * xi
                + 140.0
        })
        .collect();

    let mut params = model.make_params().unwrap();
    // Intentionally 100x wrong linear guesses: VarPro solves them analytically on step 1!
    params.set(p1.amplitude(), 1.0).unwrap();
    params.set(p1.center(), 660.0).unwrap();
    params.set(p1.sigma(), 3.2).unwrap();
    params.set(p2.amplitude(), 1.0).unwrap();
    params.set(p2.center(), 672.0).unwrap();
    params.tie(p2.sigma(), Tie::alias(p1.sigma())).unwrap();
    params.set(bkg.slope(), 0.0).unwrap();
    params.set(bkg.intercept(), 0.0).unwrap();

    let report = model
        .fit(&params, &x, &y)
        .weights(Weights::Unweighted)
        .solver(VarPro::default())
        .run()
        .unwrap();

    assert!(report.converged());
    assert!((report.value(p1.amplitude()).unwrap() - 650.0).abs() < 1e-4);
    assert!((report.value(p1.center()).unwrap() - 661.7).abs() < 1e-5);
    assert!((report.value(p1.sigma()).unwrap() - 2.3).abs() < 1e-5);
    assert!((report.value(p2.amplitude()).unwrap() - 280.0).abs() < 1e-4);
    assert!((report.value(p2.center()).unwrap() - 670.2).abs() < 1e-5);
    assert!((report.value(bkg.slope()).unwrap() + 0.15).abs() < 1e-5);
    assert!((report.value(bkg.intercept()).unwrap() - 140.0).abs() < 1e-3);
}

#[test]
fn lbfgs_and_nelder_mead_solve_ols_and_poisson_cash() {
    let g = Gaussian::new("g_");
    let bkg = Linear::new("bkg_");
    let model = g.clone() + bkg.clone();

    let x: Vec<f64> = (0..50).map(|i| 100.0 + i as f64).collect();
    let y: Vec<f64> = x
        .iter()
        .map(|&xi| 120.0 * (-0.5 * ((xi - 125.0) / 2.4).powi(2)).exp() + 8.0)
        .collect();

    let mut params = model.make_params().unwrap();
    params.set(g.amplitude(), 95.0).unwrap().min(0.1).unwrap();
    params
        .set(g.center(), 123.5)
        .unwrap()
        .bounds(110.0, 140.0)
        .unwrap();
    params
        .set(g.sigma(), 3.0)
        .unwrap()
        .bounds(0.5, 8.0)
        .unwrap();
    params.fix(bkg.slope(), 0.0).unwrap();
    params
        .set(bkg.intercept(), 6.0)
        .unwrap()
        .min(0.1)
        .unwrap();

    // 1. L-BFGS on Unweighted OLS
    let rep_lbfgs_ols = model
        .fit(&params, &x, &y)
        .solver(Lbfgs::default())
        .run()
        .unwrap();
    assert!(rep_lbfgs_ols.converged());
    assert!((rep_lbfgs_ols.value(g.center()).unwrap() - 125.0).abs() < 1e-4);
    assert!((rep_lbfgs_ols.value(g.amplitude()).unwrap() - 120.0).abs() < 1e-2);

    // 2. L-BFGS on PoissonCash
    let rep_lbfgs_cash = model
        .fit(&params, &x, &y)
        .objective(Objective::PoissonCash)
        .solver(Lbfgs::default())
        .run()
        .unwrap();
    assert!(rep_lbfgs_cash.converged());
    assert!((rep_lbfgs_cash.value(g.center()).unwrap() - 125.0).abs() < 1e-4);
    assert!((rep_lbfgs_cash.value(g.amplitude()).unwrap() - 120.0).abs() < 1e-2);

    // 3. PoissonFisher directly
    let rep_fisher = model
        .fit(&params, &x, &y)
        .objective(Objective::PoissonCash)
        .solver(PoissonFisher::default())
        .run()
        .unwrap();
    assert!(rep_fisher.converged());
    assert!((rep_fisher.value(g.center()).unwrap() - 125.0).abs() < 1e-6);

    // 4. Nelder-Mead derivative-free with Huber loss
    let rep_nm = model
        .fit(&params, &x, &y)
        .loss(Loss::Huber(10.0))
        .solver(NelderMead::default())
        .run()
        .unwrap();
    assert!(rep_nm.converged());
    assert!((rep_nm.value(g.center()).unwrap() - 125.0).abs() < 1e-3);
    assert!((rep_nm.value(g.amplitude()).unwrap() - 120.0).abs() < 1e-1);
}

#[test]
fn differential_evolution_escapes_zero_gradient_initial_guess_and_polishes() {
    let g = Gaussian::new("g_");
    let bkg = Linear::new("bkg_");
    let model = g.clone() + bkg.clone();

    let x: Vec<f64> = (0..80).map(|i| 100.0 + i as f64).collect();
    let y: Vec<f64> = x
        .iter()
        .map(|&xi| 300.0 * (-0.5 * ((xi - 155.0) / 2.0).powi(2)).exp() + 10.0)
        .collect();

    let mut params = model.make_params().unwrap();
    params
        .set(g.amplitude(), 100.0)
        .unwrap()
        .bounds(10.0, 600.0)
        .unwrap();
    // Initial center is 40 channels away (zero gradient locally!), inside wide box [105, 175]
    params
        .set(g.center(), 115.0)
        .unwrap()
        .bounds(105.0, 175.0)
        .unwrap();
    params
        .set(g.sigma(), 2.5)
        .unwrap()
        .bounds(0.5, 6.0)
        .unwrap();
    params.fix(bkg.slope(), 0.0).unwrap();
    params
        .set(bkg.intercept(), 5.0)
        .unwrap()
        .bounds(0.0, 50.0)
        .unwrap();

    let report = model
        .fit(&params, &x, &y)
        .solver(
            DifferentialEvolution::default()
                .with_max_generations(120)
                .with_seed(42)
                .with_polish(true),
        )
        .run()
        .unwrap();

    assert!(report.converged());
    assert!((report.value(g.center()).unwrap() - 155.0).abs() < 1e-6);
    assert!((report.value(g.amplitude()).unwrap() - 300.0).abs() < 1e-4);
    assert!((report.value(g.sigma()).unwrap() - 2.0).abs() < 1e-6);
    assert!((report.value(bkg.intercept()).unwrap() - 10.0).abs() < 1e-4);
}
