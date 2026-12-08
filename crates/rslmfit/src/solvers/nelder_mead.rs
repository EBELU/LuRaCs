//! Derivative-free Nelder–Mead downhill simplex solver with Gao–Han (2012)
//! dimension-adaptive reflection/expansion/contraction/shrink parameters.
//!
//! Works with any [`Objective`](crate::objective::Objective) (including
//! non-smooth robust losses and Poisson Cash $C$-stat), then evaluates the
//! final Jacobian at the converged vertex to produce a full [`FitReport`].

use crate::error::{FitError, Result};
use crate::report::{FitReport, TerminationReason};
use crate::solver::{FitProblem, Solver};
use crate::solvers::common::{build_report, eval_scalar_cost};
use crate::tape::{CompiledModel, EvalScratch};

/// Derivative-free Nelder–Mead simplex optimizer.
#[derive(Debug, Clone)]
pub struct NelderMead {
    /// Maximum number of simplex iterations (default `2000`).
    pub max_iter: usize,
    /// Function-value spread stopping tolerance across simplex vertices (default `1e-10`).
    pub ftol: f64,
    /// Simplex vertex diameter stopping tolerance in latent space (default `1e-8`).
    pub xtol: f64,
    /// Relative initial simplex perturbation along each latent coordinate.
    pub initial_step: f64,
}

impl Default for NelderMead {
    fn default() -> Self {
        Self {
            max_iter: 2000,
            ftol: 1e-10,
            xtol: 1e-8,
            initial_step: 0.05,
        }
    }
}

impl NelderMead {
    /// Set the maximum number of simplex iterations.
    pub const fn with_max_iter(mut self, max_iter: usize) -> Self {
        self.max_iter = max_iter;
        self
    }

    /// Set the simplex function-spread (`ftol`) and vertex-diameter (`xtol`) tolerances.
    pub const fn with_tolerances(mut self, ftol: f64, xtol: f64) -> Self {
        self.ftol = ftol;
        self.xtol = xtol;
        self
    }
}

impl<X: Copy + Send + Sync + 'static> Solver<X> for NelderMead {
    fn solve(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        scratch: &mut EvalScratch,
    ) -> Result<FitReport<X>> {
        let m = problem.x.len();
        let p = compiled.n_free();
        if p == 0 {
            return Err(FitError::NoFreeParameters);
        }
        if m < p {
            return Err(FitError::NotEnoughData {
                data_points: m,
                free_params: p,
            });
        }

        let pf = p as f64;
        // Gao & Han (2012) adaptive simplex coefficients
        let alpha = 1.0_f64;
        let gamma = 1.0 + 2.0 / pf;
        let rho = 0.75 - 1.0 / (2.0 * pf);
        let sigma = 1.0 - 1.0 / pf;

        let mut nfev = 0_usize;
        let eval_cost_fn = |phi_v: &[f64], scratch: &mut EvalScratch, nfev: &mut usize| -> f64 {
            *nfev += 1;
            compiled
                .eval(scratch, problem.x, phi_v)
                .and_then(|vals| {
                    eval_scalar_cost(
                        vals,
                        problem.y,
                        problem.sqrt_weights,
                        problem.loss,
                        problem.objective,
                    )
                })
                .unwrap_or(f64::INFINITY)
        };

        // Initialize simplex with p + 1 vertices
        let phi0 = compiled.initial_phi();
        let mut simplex: Vec<(Vec<f64>, f64)> = Vec::with_capacity(p + 1);
        let f0 = eval_cost_fn(phi0, scratch, &mut nfev);
        simplex.push((phi0.to_vec(), f0));
        for j in 0..p {
            let mut v = phi0.to_vec();
            let delta = if v[j].abs() > 1e-6 {
                self.initial_step * v[j]
            } else {
                self.initial_step.max(0.025)
            };
            v[j] += delta;
            let fv = eval_cost_fn(&v, scratch, &mut nfev);
            simplex.push((v, fv));
        }

        let mut centroid = vec![0.0_f64; p];
        let mut trial = vec![0.0_f64; p];
        let mut trial2 = vec![0.0_f64; p];
        let mut niter = 0_usize;
        let mut termination = TerminationReason::MaxIterations;

        for iter in 0..self.max_iter {
            niter = iter + 1;
            simplex.sort_by(|a, b| a.1.total_cmp(&b.1));

            let f_best = simplex[0].1;
            let f_worst = simplex[p].1;
            let f_second_worst = simplex[p - 1].1;

            // Check simplex diameter and function spread
            let mut max_dx = 0.0_f64;
            for v in &simplex[1..] {
                for j in 0..p {
                    max_dx = max_dx.max((v.0[j] - simplex[0].0[j]).abs());
                }
            }
            if max_dx <= self.xtol && (f_worst - f_best) <= self.ftol * f_best.abs().max(1.0) {
                termination = TerminationReason::CostTolerance;
                break;
            }

            // Centroid of best p vertices
            centroid.fill(0.0);
            for (v, _) in &simplex[..p] {
                for j in 0..p {
                    centroid[j] += v[j];
                }
            }
            for c in &mut centroid {
                *c /= pf;
            }

            // Reflection
            for j in 0..p {
                trial[j] = alpha.mul_add(centroid[j] - simplex[p].0[j], centroid[j]);
            }
            let f_refl = eval_cost_fn(&trial, scratch, &mut nfev);

            if f_refl < f_second_worst && f_refl >= f_best {
                simplex[p].0.copy_from_slice(&trial);
                simplex[p].1 = f_refl;
                continue;
            }

            // Expansion
            if f_refl < f_best {
                for j in 0..p {
                    trial2[j] = gamma.mul_add(trial[j] - centroid[j], centroid[j]);
                }
                let f_exp = eval_cost_fn(&trial2, scratch, &mut nfev);
                if f_exp < f_refl {
                    simplex[p].0.copy_from_slice(&trial2);
                    simplex[p].1 = f_exp;
                } else {
                    simplex[p].0.copy_from_slice(&trial);
                    simplex[p].1 = f_refl;
                }
                continue;
            }

            // Contraction (outside or inside)
            let do_shrink = if f_refl < f_worst {
                for j in 0..p {
                    trial2[j] = rho.mul_add(trial[j] - centroid[j], centroid[j]);
                }
                let f_con = eval_cost_fn(&trial2, scratch, &mut nfev);
                if f_con <= f_refl {
                    simplex[p].0.copy_from_slice(&trial2);
                    simplex[p].1 = f_con;
                    false
                } else {
                    true
                }
            } else {
                for j in 0..p {
                    trial2[j] = rho.mul_add(simplex[p].0[j] - centroid[j], centroid[j]);
                }
                let f_con = eval_cost_fn(&trial2, scratch, &mut nfev);
                if f_con < f_worst {
                    simplex[p].0.copy_from_slice(&trial2);
                    simplex[p].1 = f_con;
                    false
                } else {
                    true
                }
            };

            // Shrink toward best vertex
            if do_shrink {
                let best_v = simplex[0].0.clone();
                for (v, fv) in &mut simplex[1..] {
                    for j in 0..p {
                        v[j] = sigma.mul_add(v[j] - best_v[j], best_v[j]);
                    }
                    *fv = eval_cost_fn(v, scratch, &mut nfev);
                }
            }
        }

        simplex.sort_by(|a, b| a.1.total_cmp(&b.1));
        let best_phi = simplex.swap_remove(0).0;

        build_report(
            compiled,
            problem,
            scratch,
            best_phi,
            niter,
            nfev,
            0,
            termination,
        )
    }
}
