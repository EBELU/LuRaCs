//! Application core, event orchestration, settings, themes, and command/keymap catalogs for `LuRaCs`.
//!
//! `luracs-core` owns the headless application state shared by the desktop GUI and CLI:
//!
//! - [`AppCore`] & [`EventDispatcher`]: central application facade and single-pass event fan-out.
//! - Domain managers: [`RunManager`], [`SpectrumManager`], [`RoiManager`], [`SpectrogramManager`],
//!   [`IoManager`], [`InstrumentLibrary`], and [`NuclideLibrary`].
//! - Configuration & presentation: [`SharedSettings`] / [`Settings`], [`theme::ThemeManager`], and
//!   [`LogBuffer`].
//! - Command & shortcut catalogs: [`command_registry::CommandRegistry`] and [`Keymap`] / [`KeyChord`].
//!
//! # Examples
//!
//! ```
//! use luracs_core::command_registry::{AvailabilityContext, CommandRegistry};
//! use luracs_core::{KeyChord, Keymap, LogBuffer};
//!
//! let mut keymap = Keymap::new();
//! let chord = KeyChord::parse("Ctrl+Shift+I").unwrap();
//! keymap.set_override("file.import", Some(chord.clone()));
//! assert_eq!(keymap.effective_chord("file.import"), Some(chord));
//!
//! let ctx = AvailabilityContext::default();
//! assert!(CommandRegistry::is_available("file.import", &ctx));
//!
//! let log = LogBuffer::new(16);
//! log.push("ready".to_owned());
//! assert_eq!(log.snapshot(), vec!["ready"]);
//! ```

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::len_without_is_empty)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(dead_code, reason = "core API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

pub mod command_registry;
pub mod core;
pub mod keymap;
pub mod logging;
pub mod settings;
pub mod spectrogram;
pub mod theme;

pub use core::*;
pub use keymap::{KeyChord, Keymap};
pub use logging::*;
pub use luracs_numerics::{
    CalibrationCurveFit, CalibrationFitError, ConfidenceBand, ContinuumBaselineConfig,
    ContinuumError, ContinuumMethod, ContinuumShape, FitQuality, FitType, GainDriftAlignment,
    PSplineEfficiencyFit, PeakShape, RoiWeighting, SpatialKrigingConfig, SpatialKrigingError,
    SpatialKrigingGrid, SpatialSample, align_background_gain, background_uncertainty_band,
    compute_anchor_scale, currie_critical_limit, default_arpls_lambda, default_snip_half_window,
    estimate_adaptive_snip_with_fwhm, estimate_continuum_baseline, estimate_hybrid_baseline,
    fg_bg_ratio, fit_efficiency_curve, fit_efficiency_curve_with_band, fit_efficiency_pspline,
    fit_efficiency_pspline_auto, fit_resolution_curve, fit_resolution_curve_with_band,
    fit_roi_peaks_cancellable, fit_spatial_kriging, li_ma_significance, mariscotti_significance,
    poisson_z_score, resample_affine_spectrum, robust_z_score, standard_z_score,
    subtract_continuum_baseline,
};
pub use settings::*;
pub use spectrogram::*;
