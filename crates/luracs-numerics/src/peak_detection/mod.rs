//! Multi-scale gamma-ray peak detection and statistical validation.
//!
//! Combines zero-area Mexican-hat matched filtering, adaptive LLS-SNIP continuum
//! estimation, and joint Cash Poisson MLE discrimination with doublet rescue
//! and sub-Sparrow blend splitting. Also preserves the legacy Savitzky-Golay
//! manual-window path via [`find_peaks`] and `PeakFinderConfig::manual_window_length`.

mod cash_solver;
mod discriminator;
mod doublets;
mod multiscale;
mod peak_search;
mod resolution;
mod signal_utils;

pub use discriminator::peak_discriminator;
pub use peak_search::{
    PeakFinderConfig, PeakFinderError, PeakFinderResult, PeakResult, PeakRoi,
    PeakSearchDiagnostics, anscombe_transform, enforce_min_separation,
    enforce_min_separation_by_strength, find_peaks, find_peaks_with_config, local_mad_threshold,
    local_maxima, local_minima, mad_threshold, median_filter, post_process_peaks,
};
pub use resolution::{ResolutionModelKind, SelfCalibratedResolution};
