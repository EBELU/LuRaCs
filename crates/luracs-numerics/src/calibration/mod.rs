//! Detector energy, intrinsic efficiency, and energy-resolution calibration.
//!
//! Combines polynomial energy-axis calibration ([`energy`]), analytical
//! efficiency formulas ([`efficiency`]), XML-serializable physics model
//! signatures ([`physics_models`]), and nonlinear/P-spline curve fitting
//! ([`curve_fitting`]).

pub mod curve_fitting;
pub mod efficiency;
pub mod energy;
pub mod physics_models;

pub use curve_fitting::*;
pub use efficiency::*;
pub use energy::*;
pub use physics_models::*;
