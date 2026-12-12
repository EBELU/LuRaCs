#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(dead_code, reason = "container API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

mod color;
mod converters;
pub mod datetime;
mod instrument;
mod nuclide;
mod quantity_helper;
mod report_template;
mod roi;
mod spectrum;

#[allow(unused_imports)]
pub use color::{Color, Stroke};
pub use converters::convert_background_to_spectrum;
pub use instrument::*;
pub use nuclide::*;
pub use quantity_helper::*;
pub use report_template::*;
pub use roi::*;
pub use spectrum::*;
