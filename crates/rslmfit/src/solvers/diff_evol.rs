//! Global Differential Evolution (`DE/current-to-best/1/bin`) optimizer with
//! optional automatic local polish (`TrustRegionLm` or `PoissonFisher`).
//!
//! Uses a deterministic built-in SplitMix64 PRNG (zero external RNG dependencies)
//! and evaluates each generation in parallel across CPU cores when the `parallel`
//! Cargo feature is enabled.

use crate::error::{FitError, Result};
use crate::objective::Objective;
use crate::params::{BoundTransform, ParamRole};
use crate::report::{FitReport, TerminationReason};
use crate::solver::{FitProblem, Solver};
use crate::solvers::common::{build_report, eval_scalar_cost};
use crate::solvers::{PoissonFisher, TrustRegionLm};
use crate::tape::{CompiledModel, EvalScratch};

/// Global Differential Evolution optimizer (`DE/current-to-best/1/bin`).
#[derive(Debug, Clone)]
pub struct DifferentialEvolution {
    /// Population size multiplier per free parameter (minimum population `16`).
    pub pop_factor: usize,
    /// Maximum number of evolutionary generations (default `200`).
    pub max_generations: usize,
    /// Mutation weight $F \in (0, 2]$ (default `0.7`).
    pub mutation_factor: f64,
    /// Binomial crossover probability $CR \in (0, 1]$ (default `0.85`).
    pub crossover_prob: f64,
    /// Relative standard-deviation stopping tolerance across population costs.
    pub tol: f64,
    /// Search half-width in latent space for unconstrained parameters.
    pub unconstrained_radius: f64,
    /// Deterministic PRNG seed for reproducible global fits.
    pub seed: u64,
    /// Automatically polish the best global solution with `TrustRegionLm` or
    /// `PoissonFisher` (default `true`).
    pub polish: bool,
}

impl Default for DifferentialEvolution {
    fn default() -> Self {
        Self {
            pop_factor: 10,
            max_generations: 200,
            mutation_factor: 0.7,
            crossover_prob: 0.85,
            tol: 1e-6,
            unconstrained_radius: 5.0,
            seed: 0x9E37_79B9_7F4A_7C15,
            polish: true,
        }
    }
}

impl DifferentialEvolution {
    /// Set the maximum number of evolutionary generations.
    pub const fn with_max_generations(mut self, gens: usize) -> Self {
        self.max_generations = gens;
        self
    }

    /// Set the deterministic SplitMix64 PRNG seed.
    pub const fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Enable or disable automatic local polishing after global search.
    pub const fn with_polish(mut self, polish: bool) -> Self {
        self.polish = polish;
        self
    }

    /// Set the search half-width in latent space for unconstrained parameters.
    pub const fn with_unconstrained_radius(mut self, radius: f64) -> Self {
        self.unconstrained_radius = radius;
        self
    }
}

struct SplitMix64(u64);

impl SplitMix64 {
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
        // Uniform in [0, 1) using top 53 bits
        let bits = self.next_u64() >> 11;
        (bits as f64) * (1.0 / ((1_u64 << 53) as f64))
    }

    const fn gen_range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }
}

impl<X: Copy + Send + Sync + 'static> Solver<X> for DifferentialEvolution {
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

        let pop_size = (self.pop_factor * p).max(16);
        let phi0 = compiled.initial_phi();
        let mut rng = SplitMix64::new(self.seed);

        // Build initial population (member 0 is always the caller's initial guess)
        let mut pop: Vec<Vec<f64>> = Vec::with_capacity(pop_size);
        pop.push(phi0.to_vec());
        for _ in 1..pop_size {
            let mut ind = Vec::with_capacity(p);
            for (free_idx, &param_idx) in compiled.mapping.free_to_param.iter().enumerate() {
                let u = rng.next_f64();
                let val = match compiled.mapping.roles[param_idx] {
                    ParamRole::Free {
                        transform: BoundTransform::Box { .. },
                        ..
                    } => {
                        // Uniform in [-4.5, 4.5] covers ~98% of the physical box
                        9.0f64.mul_add(u, -4.5)
                    }
                    _ => {
                        let span = self.unconstrained_radius * phi0[free_idx].abs().max(1.0);
                        (2.0 * span).mul_add(u, phi0[free_idx] - span)
                    }
                };
                ind.push(val);
            }
            pop.push(ind);
        }

        let eval_pop = |candidates: &[Vec<f64>], scratch: &mut EvalScratch| -> Vec<f64> {
            let eval_one = |sc: &mut EvalScratch, cand: &Vec<f64>| -> f64 {
                compiled
                    .eval(sc, problem.x, cand)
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

            #[cfg(feature = "parallel")]
            {
                use rayon::prelude::*;
                let _ = scratch;
                candidates
                    .par_iter()
                    .map_init(|| EvalScratch::new(compiled, m), eval_one)
                    .collect()
            }

            #[cfg(not(feature = "parallel"))]
            {
                candidates.iter().map(|c| eval_one(scratch, c)).collect()
            }
        };

        let mut costs = eval_pop(&pop, scratch);
        let mut nfev = pop_size;
        let mut best_idx = argmin(&costs);
        let mut trials: Vec<Vec<f64>> = vec![vec![0.0; p]; pop_size];
        let mut niter = 0_usize;
        let mut termination = TerminationReason::MaxIterations;

        for gen_idx in 0..self.max_generations {
            niter = gen_idx + 1;

            // Generate trial vectors via DE/current-to-best/1/bin
            for i in 0..pop_size {
                let mut r1 = rng.gen_range(pop_size);
                while r1 == i {
                    r1 = rng.gen_range(pop_size);
                }
                let mut r2 = rng.gen_range(pop_size);
                while r2 == i || r2 == r1 {
                    r2 = rng.gen_range(pop_size);
                }
                let j_rand = rng.gen_range(p);
                let f = self.mutation_factor;

                for j in 0..p {
                    if j == j_rand || rng.next_f64() < self.crossover_prob {
                        let base = pop[i][j];
                        let mutant = f.mul_add(
                            pop[r1][j] - pop[r2][j],
                            f.mul_add(pop[best_idx][j] - base, base),
                        );
                        let param_idx = compiled.mapping.free_to_param[j];
                        trials[i][j] = match compiled.mapping.roles[param_idx] {
                            ParamRole::Free {
                                transform: BoundTransform::Box { .. },
                                ..
                            } => mutant.clamp(-28.0, 28.0),
                            ParamRole::Free {
                                transform: BoundTransform::Lower(_),
                                ..
                            } => mutant.max(-35.0),
                            ParamRole::Free {
                                transform: BoundTransform::Upper(_),
                                ..
                            } => mutant.min(35.0),
                            _ => mutant,
                        };
                    } else {
                        trials[i][j] = pop[i][j];
                    }
                }
            }

            let trial_costs = eval_pop(&trials, scratch);
            nfev += pop_size;

            for i in 0..pop_size {
                if trial_costs[i] <= costs[i] {
                    pop[i].copy_from_slice(&trials[i]);
                    costs[i] = trial_costs[i];
                }
            }
            best_idx = argmin(&costs);

            // Population convergence check (std dev of finite costs)
            let finite_costs: Vec<f64> = costs.iter().copied().filter(|c| c.is_finite()).collect();
            if finite_costs.len() >= pop_size / 2 {
                let mean = finite_costs.iter().sum::<f64>() / (finite_costs.len() as f64);
                let var = finite_costs
                    .iter()
                    .map(|&c| (c - mean).powi(2))
                    .sum::<f64>()
                    / (finite_costs.len() as f64);
                if var.sqrt() <= self.tol * mean.abs().max(1.0) {
                    termination = TerminationReason::CostTolerance;
                    break;
                }
            }
        }

        let best_phi = pop[best_idx].clone();

        if self.polish {
            let mut polished = match problem.objective {
                Objective::LeastSquares => {
                    TrustRegionLm::default().solve_from_phi(compiled, problem, scratch, &best_phi)?
                }
                Objective::PoissonCash => {
                    PoissonFisher::default().solve_from_phi(compiled, problem, scratch, &best_phi)?
                }
            };
            polished.nfev += nfev;
            polished.niter += niter;
            return Ok(polished);
        }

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

fn argmin(values: &[f64]) -> usize {
    values
        .iter()
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(idx, _)| idx)
}
