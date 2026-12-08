# rslmfit - *Composable nonlinear model fitting and optimization in pure Rust*
![License](https://img.shields.io/badge/license-GPL--3.0-blue.svg) ![Rust](https://img.shields.io/badge/rust-edition_2024-orange.svg) ![Autodiff](https://img.shields.io/badge/autodiff-Dual_%2B_Jet2-green.svg) ![Zero-Alloc](https://img.shields.io/badge/tape-zero--alloc-blue.svg)

Copyright (c) 2026 Malte Axner

`rslmfit` is a free, open-source, `lmfit`-inspired nonlinear model-fitting and optimization library written in pure Rust. It combines composable algebraic model expressions (`+`, `-`, `*`, `/`, `+=`, `Iterator::sum`), a zero-allocation compiled bytecode tape evaluator, built-in forward-mode automatic differentiation (`Dual` and `Jet2`), exact Poisson Cash maximum-likelihood fitting, seven pluggable optimization backends, and full statistical inference (covariances, delta-method derived quantities, nested-model $F$-tests, and asymmetric 1D/2D profile-likelihood confidence regions).

- [rslmfit - *Composable nonlinear model fitting and optimization in pure Rust*](#rslmfit---composable-nonlinear-model-fitting-and-optimization-in-pure-rust)
  - [Features](#features)
    - [Composable Models & Compiled Tape](#composable-models--compiled-tape)
    - [Built-in Model Catalog](#built-in-model-catalog)
    - [Optimization Backends](#optimization-backends)
    - [Statistical Inference](#statistical-inference)
    - [Cargo Features](#cargo-features)
  - [Installation](#installation)
  - [Quickstart](#quickstart)
  - [Documentation](#documentation)
  - [Licence](#licence)
  - [Acknowledgements \& Affiliation](#acknowledgements--affiliation)

## Features
- Composable algebraic `Model<X>` DAG over arbitrary domains (`f64`, `[f64; 2]`, or custom coordinate types via `MapDomain`)
- Zero-allocation compiled post-order bytecode tape (`CompiledModel`) with reusable `EvalScratch` memory slab
- Typed (`ParamId`, `DerivedId`) and string (`&str`) parameter addressing with smooth box bounds, fixed parameters, linear ties, and autodiff nonlinear ties (`tie_expr!`)
- Forward-mode automatic differentiation (`Dual` for exact Jacobians, `Jet2` for exact second-order geodesic acceleration) plus `DualComponent` (`dual_component!`) and finite-difference `FdComponent` (Forward, Central, Ridders)
- Unweighted OLS fast path, weighted least squares, Triggs robust M-estimator losses (`SoftL1`, `Huber`, `Cauchy`, `Arctan`), and exact Poisson Cash deviance ($C$-statistic)
- Seven pluggable optimization backends covering local trust-region, separable variable projection, quasi-Newton, derivative-free simplex, and global evolutionary search
- Parallel batch fitting across datasets sharing a compiled model (`CompiledModel::fit_batch`)
- Full post-fit inference: covariance/correlation matrices, delta-method derived quantities (`fwhm`, `area`, `centroid`), goodness-of-fit statistics ($\chi^2$, $\chi^2_\nu$, $p$-value, $R^2$, AIC/AICc/BIC), nested-model $F$-tests, prediction uncertainty bands, and 1D/2D profile-likelihood confidence regions

### Composable Models & Compiled Tape
Leaf components implement `Component<X>` and combine directly with standard Rust operators (`p1 + p2 + bkg`, `env * (p1 + p2)`), dynamic mutation (`model += peak`), or `Iterator::sum()`. Calling `Model::compile` flattens the expression DAG and resolves parameter bounds and tie dependencies in topological order into a `Send + Sync` `CompiledModel<X>` tape so solver inner loops perform zero heap allocations.

### Built-in Model Catalog
| Module | Components |
|---|---|
| `models::gaussian` | `Gaussian`, `SplitGaussian` |
| `models::lorentzian` | `Lorentzian`, `PseudoVoigt` |
| `models::voigt` | `Voigt` (exact Faddeeva profile) |
| `models::bortel` | `Bortel` (low-energy exponentially modified Gaussian) |
| `models::step` | `ErfcStep`, `LogisticStep` |
| `models::polynomial` | `Constant`, `Linear`, `Quadratic`, `Polynomial`, `Chebyshev` |
| `models::physics` | `Exponential`, `BiExponential`, `PowerLaw`, `LogPolynomial`, `ResolutionCurve` |

### Optimization Backends
| Solver | Objectives | Bounds / Ties | Derivatives | Best Use Case |
|---|---|---|---|---|
| `TrustRegionLm` | Least Squares, Poisson Cash | Smooth bijection + ties | Exact / `Jet2` geodesic accel. | General-purpose default nonlinear least squares |
| `VarPro` | Least Squares (linear loss) | Smooth bijection + ties | Exact + thin-SVD projection | Multi-peak + baseline models with linear amplitudes |
| `PoissonFisher` | Poisson Cash ($C$-stat) | Smooth bijection + ties | Expected Fisher information | Low-count spectra (eliminates Neyman $\chi^2$ bias) |
| `Lbfgs` | Least Squares, Poisson Cash | Smooth bijection + ties | Exact gradient | High-dimensional smooth objectives ($O(m \cdot p)$) |
| `LbfgsB` | Least Squares, Poisson Cash | Native projected box bounds + ties | Exact gradient | Exact active-set boundary solutions (e.g. $\theta_j = 0$) |
| `NelderMead` | Least Squares, Poisson Cash | Smooth bijection + ties | Derivative-free | Non-smooth or noisy objectives |
| `DifferentialEvolution` | Least Squares, Poisson Cash | Box bounds + ties | Derivative-free + optional local polish | Multimodal landscapes / poor initial guesses |

### Statistical Inference
Every solver returns a `FitReport<X>` containing converged parameters, marginal $1\sigma$ uncertainties, physical covariance and correlation matrices, condition number, delta-method derived quantities, goodness-of-fit diagnostics ($\text{RSS}$, $\chi^2$, $\chi^2_\nu$, $p$-value, $R^2$, $R^2_{\text{adj}}$, $\text{AIC}$, $\text{AICc}$, $\text{BIC}$), Student-$t$ / normal Wald confidence intervals, nested-model $F$-tests (`FitReport::f_test`), pointwise prediction uncertainty bands (`FitReport::eval_uncertainty_band`), and nonlinear 1D/2D profile-likelihood scans (`FitReport::profile_confidence_interval`, `FitReport::confidence_ellipse_2d`, `FitReport::profile_contour_grid_2d`).

### Cargo Features
| Feature | Default | Description |
|---|---|---|
| `parallel` | Yes | Parallelizes `CompiledModel::fit_batch` and `DifferentialEvolution` via `rayon` |
| `serde` | Yes | Enables `serde::Serialize` / `serde::Deserialize` on `Parameters`, `Tie`, `Objective`, `Weights`, `Loss`, `BatchConfig`, and report/confidence types |

## Installation
Requires a recent [Rust toolchain](https://rustup.rs/) (edition 2024).

Add `rslmfit` to your `Cargo.toml`:

```toml
[dependencies]
rslmfit = "0.1"
```

Or build and test from source:

```shell
git clone https://github.com/elongatedsquid/rslmfit.git
cd rslmfit/

# Run the test suite (including doctests)
cargo test

# Test without default features
cargo test --no-default-features
```

## Quickstart
Fit two Gaussian peaks with a shared width (`Tie::alias`) on top of a linear background:

```rust
use rslmfit::models::{Gaussian, Linear};
use rslmfit::{Loss, Tie, TrustRegionLm, Weights};

let p1 = Gaussian::new("p1_");
let p2 = Gaussian::new("p2_");
let bkg = Linear::new("bkg_");
let model = p1.clone() + p2.clone() + bkg.clone();

let x: Vec<f64> = (0..80).map(|i| 630.0 + i as f64).collect();
let y: Vec<f64> = x
    .iter()
    .map(|&xi| {
        let g1 = 500.0 * (-0.5 * ((xi - 661.7) / 2.2).powi(2)).exp();
        let g2 = 220.0 * (-0.5 * ((xi - 670.5) / 2.2).powi(2)).exp();
        g1 + g2 + 0.05 * xi + 10.0
    })
    .collect();

let mut params = model.make_params().unwrap();
params.set(p1.amplitude(), 400.0).unwrap();
params.set(p1.center(), 660.0).unwrap().bounds(650.0, 670.0).unwrap();
params.set(p1.sigma(), 3.0).unwrap().bounds(0.5, 10.0).unwrap();
params.set(p2.amplitude(), 180.0).unwrap();
params.set(p2.center(), 672.0).unwrap().bounds(665.0, 680.0).unwrap();
params.tie(p2.sigma(), Tie::alias(p1.sigma())).unwrap();
params.set(bkg.intercept(), 12.0).unwrap();

let report = model
    .fit(&params, &x, &y)
    .weights(Weights::Unweighted)
    .loss(Loss::Linear)
    .solver(TrustRegionLm::default())
    .run()
    .unwrap();

assert!(report.converged());
assert!((report.value(p1.center()).unwrap() - 661.7).abs() < 1e-6);
assert!((report.value(p2.sigma()).unwrap() - 2.2).abs() < 1e-6);
```

## Documentation
Full API documentation is available on [docs.rs/rslmfit](https://docs.rs/rslmfit) or can be built locally with:

```shell
cargo doc --no-deps --open
```

## Licence
`rslmfit` is licensed under the GPL-3.0-only license (see [LICENSE](LICENSE)).

## Acknowledgements & Affiliation
`rslmfit` originated as the nonlinear fitting engine of [LuRaCs](https://github.com/EBELU/LuRaCs) (*Lund University radiation computing suite*), developed in collaboration with the Department of Medical Radiation Physics at Lund University, Sweden.

### Third-Party Libraries
Built in pure Rust with [`nalgebra`](https://nalgebra.org/), [`statrs`](https://github.com/statrs-dev/statrs), [`libm`](https://github.com/rust-lang/libm), [`thiserror`](https://github.com/dtolnay/thiserror), and optional [`rayon`](https://github.com/rayon-rs/rayon) and [`serde`](https://serde.rs/).
