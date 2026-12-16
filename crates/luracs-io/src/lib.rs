//! File I/O, spectrum format parsers, exporters, and internal library persistence
//! for `LuRaCs`.
//!
//! # Supported Formats & Entry Points
//!
//! - **N42 / Vendor XML (`.n42`, `.xml`)**: [`XmlParser`] (N42-2006 through
//!   N42-2020 with `LuRaCs` extensions, Raysid, and `RadiaCode`), [`N42Writer`],
//!   [`write_n42_file`], [`write_generic_instrument_xml`], and [`N42ReportWriter`].
//! - **ASCII MCA Spectra**: Ortec `.Spe` via [`SpeParser`] and Canberra `.TKA`
//!   via [`TkaParser`] (both implementing [`SpectrumParser`]).
//! - **Tabular Exports**: CSV via [`csv_export`] and XLSX workbooks via
//!   [`xlsx_export`].
//! - **SQLite Spectrogram Logs**: [`DbParser`] for reading `header`, `summary`,
//!   and time-series `spectrogram` tables, and [`DbWriter`] for XLSX export or
//!   time-sliced spectrum extraction.
//! - **Library Archiving & Persistence**: Zip Slip-safe [`zip_library`] /
//!   [`unzip_library`], internal library helpers ([`save_spectrum_to_library`],
//!   [`save_instrument_to_library`], [`save_rois_to_library`]), and custom
//!   ENSDF-style JSON nuclide overrides ([`load_nuclide_data`],
//!   [`nuclide_from_file`], [`nuclide_from_json`]).
//!
//! # Quickstart
//!
//! ```
//! use luracs_io::{SpeParser, SpectrumParser};
//!
//! let spe = "$MEAS_TIM:\n10 12\n$DATA:\n0 2\n5\n15\n25\n";
//! let parser = SpeParser::parse(spe, "sample.spe".into())?;
//! let spectrum = parser.get_spectrum()?;
//! assert_eq!(spectrum.channels, 3);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(dead_code, reason = "file_io API used by tests and staged UI")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

pub mod file_io;
pub mod save_to_internal;

pub use file_io::*;
pub use save_to_internal::*;
