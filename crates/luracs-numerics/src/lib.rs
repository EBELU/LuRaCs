//! Numerical, signal-processing, and statistical kernels for gamma-ray spectroscopy.
//!
//! This crate provides pure-Rust implementations of the mathematical routines used
//! across the `LuRaCs` workspace, without UI or hardware dependencies:
//!
//! - [`calibration`]: energy-axis polynomial calibration, detector efficiency and
//!   resolution curves (parametric and penalized B-spline), and physics-informed
//!   curve models.
//! - [`compression`]: zlib count-array compression, Base64 encoding, and ZIP bundling.
//! - [`deconvolution`]: sparse CSR detector response matrices, Richardson–Lucy, and
//!   maximum-likelihood expectation-maximization (ML-EM) unfolding.
//! - [`filters`]: Savitzky–Golay smoothing/derivatives, Gaussian, moving-average,
//!   and median filters with configurable edge padding.
//! - [`fitting`]: weighted polynomial regression and Levenberg–Marquardt Gaussian
//!   peak fitting (re-exporting [`rslmfit`] as [`fit`]).
//! - [`helpers`]: linear interpolation, Horner polynomial evaluation, median, and
//!   binary search utilities.
//! - [`peak_detection`]: multi-scale Poisson/Cash peak discovery, doublet splitting,
//!   and detector resolution self-calibration.
//! - [`quantity`]: correlation-tracking uncertain values with descriptive [`Unit`] labels.
//!
//! # Examples
//!
//! ```
//! use luracs_numerics::{calibrate_x_axis, polyfit_weighted, savgol_filter};
//!
//! let cal = calibrate_x_axis(&[0.0, 10.0, 20.0], &[10.0, 30.0, 50.0], 1, 16, None)?;
//! assert!((cal.x_axis[4] - 18.0).abs() < 1e-10);
//!
//! let channels: Vec<f64> = (0..16).map(|i| i as f64).collect();
//! let fit = polyfit_weighted(&channels, cal.x_axis.as_slice().unwrap(), None, 1, false)?;
//! assert!((fit.coefficients[0] - 2.0).abs() < 1e-10);
//!
//! let (smoothed, _coeffs) = savgol_filter(cal.x_axis.as_slice().unwrap(), 5, 2, 0)?;
//! assert_eq!(smoothed.len(), 16);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(dead_code, reason = "numerics API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

pub mod baseline;
pub mod bkg_compare;
pub mod calibration;
pub mod compression;
pub mod deconvolution;
pub mod filters;
pub mod fitting;
pub mod helpers;
pub mod peak_detection;
pub mod quantity;
pub mod spatial_kriging;

pub use rslmfit as fit;

// Backward-compatible module aliases:
#[allow(unused_imports)]
pub use filters::savgol;
#[allow(unused_imports)]
pub use fitting::polyfit;
pub use helpers::*;
pub use quantity::{Quantity, Unit};

// Top-level re-exports for convenience and backward compatibility
pub use baseline::*;
pub use bkg_compare::*;
pub use calibration::*;
pub use compression::*;
pub use deconvolution::*;
#[allow(unused_imports)]
pub use filters::*;
pub use fitting::*;
pub use spatial_kriging::*;
#[allow(unused_imports)]
pub use peak_detection::median_filter as peak_median_filter;
#[allow(unused_imports)]
pub use peak_detection::{
    PeakFinderConfig, PeakFinderError, PeakFinderResult, PeakResult, PeakRoi,
    PeakSearchDiagnostics, ResolutionModelKind, SelfCalibratedResolution, anscombe_transform,
    enforce_min_separation, enforce_min_separation_by_strength, find_peaks, find_peaks_with_config,
    local_mad_threshold, local_maxima, local_minima, mad_threshold, peak_discriminator,
    post_process_peaks,
};
