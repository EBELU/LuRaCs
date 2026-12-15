#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(dead_code, reason = "file_io API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

pub mod atomic;
pub mod file_io;
pub mod save_to_internal;

pub use atomic::atomic_write;
pub use file_io::*;
pub use save_to_internal::*;
