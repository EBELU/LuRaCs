//! Numerical, statistical, and signal-processing kernels for `LuRaCs` gamma-ray spectroscopy.
//!
//! This crate owns the standalone mathematical algorithms shared across the
//! `LuRaCs` workspace:
//!
//! - [`calibration`]: polynomial energy-axis calibration ([`calibrate_x_axis`]),
//!   detector efficiency & resolution curve fitting ([`fit_efficiency_curve`],
//!   [`fit_efficiency_pspline`], [`fit_resolution_curve`]), and analytical
//!   physics model signatures ([`calibration::physics_models`]).
//! - [`peak_detection`]: automatic multi-scale Mexican-hat peak search with
//!   blind detector-resolution self-calibration, LLS-SNIP continuum estimation,
//!   and joint Cash Poisson MLE discrimination ([`find_peaks_with_config`],
//!   [`find_peaks`], [`peak_discriminator`]).
//! - [`fitting`]: composable ROI Gaussian and Bortel skewed-Gaussian peak
//!   fitting with linear, quadratic, or stepped continua ([`fit_roi_peaks`]),
//!   and pivoted weighted polynomial regression ([`polyfit_weighted`]).
//! - [`deconvolution`]: sparse CSR response matrices ([`CsrMatrix`]),
//!   multiplicative ML-EM ([`ml_em()`]), Gaussian Richardson–Lucy
//!   ([`richardson_lucy()`]), and energy-interpolated response-matrix generation
//!   ([`process_matrix()`]).
//! - [`filters`]: Savitzky–Golay smoothing/derivatives ([`savgol_filter`]),
//!   Gaussian smoothing ([`gaussian_filter_1d`]), and sliding mean/median
//!   filters ([`mean_filter`], [`filters::simple::median_filter`]).
//! - [`quantity`]: correlation-tracking measured values with 1σ GUM uncertainty
//!   propagation ([`Quantity`], [`Unit`]).
//! - [`compression`] & [`helpers`]: zlib/Base64/zip spectrum codecs and shared
//!   array utilities ([`polyval`], [`interp`], [`median`]).
//!
//! # Quickstart
//!
//! ```
//! use luracs_numerics::calibration::calibrate_x_axis;
//! use luracs_numerics::peak_detection::{PeakFinderConfig, find_peaks_with_config};
//!
//! // Calibrate a 128-channel axis (2 keV/ch + 10 keV offset).
//! let cal = calibrate_x_axis(&[0.0, 50.0, 100.0], &[10.0, 110.0, 210.0], 1, 128, None)?;
//! let x = cal.x_axis.as_slice().unwrap();
//!
//! // Synthesize a Gaussian photopeak at channel 64 on a 50-count continuum.
//! let y: Vec<f64> = (0..128)
//!     .map(|i| {
//!         let d = i as f64 - 64.0;
//!         50.0 + 600.0 * (-0.5 * (d / 3.0).powi(2)).exp()
//!     })
//!     .collect();
//!
//! let found = find_peaks_with_config(&y, x, &PeakFinderConfig::default())?;
//! assert_eq!(found.peaks.len(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(dead_code, reason = "numerics API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

pub mod calibration;
pub mod compression;
pub mod deconvolution;
pub mod filters;
pub mod fitting;
pub mod helpers;
pub mod peak_detection;
pub mod quantity;

pub use rslmfit as fit;

// Backward-compatible module aliases:
#[allow(unused_imports)]
pub use filters::savgol;
#[allow(unused_imports)]
pub use fitting::polyfit;
pub use helpers::*;
pub use quantity::{Quantity, Unit};

// Top-level re-exports for convenience and backward compatibility
pub use calibration::*;
pub use compression::*;
pub use deconvolution::*;
#[allow(unused_imports)]
pub use filters::*;
pub use fitting::*;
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
