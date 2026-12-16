//! Headless application core for `LuRaCs` gamma-ray spectroscopy.
//!
//! `luracs-core` owns all domain state, asynchronous hardware orchestration,
//! file-library persistence, theming, settings, and logging independently of
//! any GUI toolkit. Frontends (desktop `egui`, mobile, CLI, or tests) read
//! state from [`AppCore`] and submit mutations through [`AppCommand`] via
//! [`EventDispatcher`].
//!
//! # Primary Entry Points
//!
//! - [`AppCore`] and [`EventDispatcher`] — top-level frame/tick coordinator and
//!   event/command router.
//! - [`RunManager`] — async `tokio` runtime driving detector drivers, GPS
//!   sources, and BLE/USB discovery.
//! - [`SpectrumManager`] — loaded/live spectrum registry, calibration, colors,
//!   and embedded [`NuclideLibrary`].
//! - [`RoiManager`] — Region of Interest (ROI) registry, overlap grouping, and
//!   multi-peak fitting.
//! - [`SpectrogramManager`] — SQLite-backed [`Spectrogram`] loggers,
//!   energy-space ROIs, and map buffers.
//! - [`IoManager`] — five-library [`FileIndex`], file import/export, and
//!   unique/generic [`InstrumentLibrary`] registries.
//! - [`SharedSettings`] — thread-safe [`Settings`] handle (`Arc<RwLock<Settings>>`)
//!   with JSON persistence and per-user path discovery.
//! - [`theme::ThemeManager`] — compiled-in and disk-loaded UI/plot themes.
//! - [`LogBuffer`] — bounded in-memory ring buffer backing the Log tab.
//!
//! # Quickstart
//!
//! ```
//! use luracs_core::{NewRoi, RoiManager, LogBuffer, theme::{ThemeManager, names}};
//!
//! let mut rois = RoiManager::new();
//! let tag = rois.add_roi(NewRoi::new(640.0, 680.0));
//! assert_eq!(rois.registry().len(), 1);
//! assert!(rois.get_roi(&tag).is_some());
//!
//! let mut themes = ThemeManager::new("/nonexistent", "/nonexistent", None);
//! themes.set_theme_by_name(names::LIGHT)?;
//! assert_eq!(themes.current_name(), names::LIGHT);
//!
//! let log = LogBuffer::new(32);
//! log.push("ready".into());
//! assert_eq!(log.snapshot(), vec!["ready"]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::len_without_is_empty)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(dead_code, reason = "core API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

pub mod core;
pub mod logging;
pub mod settings;
pub mod spectrogram;
pub mod theme;

pub use core::*;
pub use logging::*;
pub use luracs_numerics::{
    CalibrationCurveFit, CalibrationFitError, ConfidenceBand, ContinuumShape, FitQuality,
    PSplineEfficiencyFit, PeakShape, RoiWeighting, fit_efficiency_curve,
    fit_efficiency_curve_with_band, fit_efficiency_pspline, fit_resolution_curve,
    fit_resolution_curve_with_band,
};
pub use settings::*;
pub use spectrogram::*;
