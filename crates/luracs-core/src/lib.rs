#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::len_without_is_empty)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(dead_code, reason = "core API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

pub(crate) use luracs_clients as clients;
pub(crate) use luracs_domain as containers;
pub(crate) mod utils {
    pub use crate::theme::serde_color;
    pub use luracs_io::*;
    pub use luracs_numerics as numerics;
    pub use luracs_numerics::*;
}

pub mod core;
pub mod logging;
pub mod settings;
pub mod spectogram;
pub mod theme;

pub use core::*;
pub use logging::*;
pub use settings::*;
pub use spectogram::*;
pub use theme as theme_manager;
