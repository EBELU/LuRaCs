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
    CalibrationCurveFit, CalibrationFitError, ContinuumShape, FitQuality, PeakShape, RoiWeighting,
    fit_efficiency_curve, fit_resolution_curve,
};
pub use settings::*;
pub use spectrogram::*;
