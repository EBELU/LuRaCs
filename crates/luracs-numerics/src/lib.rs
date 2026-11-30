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

// Backward-compatible module aliases:
#[allow(unused_imports)]
pub use filters::savgol;
#[allow(unused_imports)]
pub use fitting::optimizer;
#[allow(unused_imports)]
pub use fitting::polyfit;
pub use helpers::*;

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
    PeakFinderError, PeakFinderResult, PeakResult, enforce_min_separation, find_peaks,
    local_mad_threshold, local_maxima, local_minima, mad_threshold, peak_discriminator,
    post_process_peaks,
};
