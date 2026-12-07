//! # `luracs-fit`
//!
//! Composable nonlinear model-fitting and optimization library in pure Rust
//! (`lmfit`-inspired), featuring a zero-allocation compiled bytecode tape
//! evaluator, built-in forward-mode autodiff (`Dual` & `Jet2`), and six
//! pluggable optimization backends.
//!
//! ## Example
//! ```
//! use luracs_fit::models::{Gaussian, Linear};
//! use luracs_fit::{Loss, Tie, TrustRegionLm, Weights};
//!
//! let p1 = Gaussian::new("p1_");
//! let p2 = Gaussian::new("p2_");
//! let bkg = Linear::new("bkg_");
//! let model = p1.clone() + p2.clone() + bkg.clone();
//!
//! let x: Vec<f64> = (0..80).map(|i| 630.0 + i as f64).collect();
//! let y: Vec<f64> = x
//!     .iter()
//!     .map(|&xi| {
//!         let g1 = 500.0 * (-0.5 * ((xi - 661.7) / 2.2).powi(2)).exp();
//!         let g2 = 220.0 * (-0.5 * ((xi - 670.5) / 2.2).powi(2)).exp();
//!         g1 + g2 + 0.05 * xi + 10.0
//!     })
//!     .collect();
//!
//! let mut params = model.make_params().unwrap();
//! params.set(p1.amplitude(), 400.0).unwrap();
//! params.set(p1.center(), 660.0).unwrap().bounds(650.0, 670.0).unwrap();
//! params.set(p1.sigma(), 3.0).unwrap().bounds(0.5, 10.0).unwrap();
//! params.set(p2.amplitude(), 180.0).unwrap();
//! params.set(p2.center(), 672.0).unwrap().bounds(665.0, 680.0).unwrap();
//! params.tie(p2.sigma(), Tie::alias(p1.sigma())).unwrap();
//! params.set(bkg.intercept(), 12.0).unwrap();
//!
//! let report = model
//!     .fit(&params, &x, &y)
//!     .weights(Weights::Unweighted)
//!     .loss(Loss::Linear)
//!     .solver(TrustRegionLm::default())
//!     .run()
//!     .unwrap();
//!
//! assert!(report.converged());
//! assert!((report.value(p1.center()).unwrap() - 661.7).abs() < 1e-6);
//! assert!((report.value(p2.sigma()).unwrap() - 2.2).abs() < 1e-6);
//! ```

#![expect(
    clippy::cargo_common_metadata,
    reason = "Clippy checks all workspace member manifests; sibling internal crates omit crates.io metadata"
)]
#![allow(clippy::multiple_crate_versions)]

pub mod autodiff;
pub mod batch;
pub mod component;
pub mod confidence;
pub mod error;
pub mod expr;
pub mod models;
pub mod objective;
pub mod params;
pub mod report;
pub mod solver;
pub mod solvers;
pub mod special;
pub mod tape;

pub use autodiff::{Dual, Jet2, Scalar};
pub use batch::BatchConfig;
pub use component::{
    AnalyticKernel, Component, DerivedSpec, DualComponent, FdComponent, FdMode, MapDomain,
    ParamLinearity, ParamSpec,
};
pub use confidence::{
    ConfidenceContour2D, ProfileContourGrid2D, ProfileInterval, ProfileOptions,
};
pub use error::{FitError, Result};
pub use expr::{BinaryOp, Model};
pub use objective::{Loss, Objective, Weights};
pub use params::{DerivedId, ParamId, ParamKey, ParamMapping, Parameter, Parameters, Tie};
pub use report::{DerivedValue, FTestResult, FitReport, TerminationReason};
pub use solver::{FitBuilder, FitProblem, Solver};
pub use solvers::{
    DifferentialEvolution, Lbfgs, LbfgsB, NelderMead, PoissonFisher, TrustRegionLm, VarPro,
};
pub use tape::{CompiledModel, EvalScratch};
