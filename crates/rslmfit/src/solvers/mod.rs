//! Built-in optimization backends.

pub(crate) mod common;
pub mod diff_evol;
pub mod lbfgs;
pub mod nelder_mead;
pub mod poisson_fisher;
pub mod trust_region_lm;
pub mod varpro;

pub use diff_evol::DifferentialEvolution;
pub use lbfgs::{Lbfgs, LbfgsB};
pub use nelder_mead::NelderMead;
pub use poisson_fisher::PoissonFisher;
pub use trust_region_lm::TrustRegionLm;
pub use varpro::VarPro;
