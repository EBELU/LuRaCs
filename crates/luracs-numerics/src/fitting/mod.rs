//! Region-of-interest (ROI) peak fitting and weighted polynomial regression.
//!
//! Provides composable Gaussian and Bortel skewed-Gaussian peak fitting with
//! linear, quadratic, or stepped continua ([`gaussian_fitter`]), serializable
//! fit results and diagnostics ([`fit_result`]), and pivoted weighted
//! polynomial fitting ([`polyfit`]).

pub mod fit_result;
pub mod gaussian_fitter;
pub mod polyfit;

pub use fit_result::*;
pub use gaussian_fitter::*;
pub use polyfit::*;
