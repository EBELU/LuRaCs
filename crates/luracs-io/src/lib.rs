//! File I/O, format parsers, exporters, and crash-safe persistence for `LuRaCs`.
//!
//! This crate owns all on-disk serialization and deserialization of gamma-ray
//! spectroscopy data, instrument libraries, and nuclide overrides:
//!
//! - **ANSI N42.42, Raysid, and `RadiaCode` XML**: [`XmlParser`] auto-detects
//!   the XML dialect; [`N42Writer`], [`write_n42_file`], [`write_generic_instrument_xml`],
//!   and [`N42ReportWriter`] emit N42.42 with `<LRC:LuRaCs>` extensions.
//! - **ASCII MCA formats**: ORTEC `.Spe` ([`SpeParser`]) and Canberra `.TKA`
//!   ([`TkaParser`]), both implementing [`SpectrumParser`].
//! - **SQLite spectrogram databases**: [`DbParser`] queries `header`, `summary`,
//!   and `spectrogram` tables; [`DbWriter`] builds [`luracs_domain::Spectrum`]
//!   slices and exports XLSX workbooks.
//! - **Nuclide overrides**: [`load_nuclide_data`], [`nuclide_from_file`], and
//!   [`nuclide_from_json`] decode ENSDF-style JSON overrides.
//! - **Tabular & archive exports**: [`csv_export`] and [`xlsx_export`] write
//!   spectrum and ROI tables; [`zip_library`] and [`unzip_library`] package
//!   portable libraries with Zip-Slip protection; [`save_to_internal`] writes
//!   library entries directly.
//! - **Crash-safe file writes**: [`atomic::atomic_write`] (re-exported as
//!   [`atomic_write`]) stages payloads in a sibling `.tmp` file, flushes with
//!   `sync_all`, and atomically renames over the destination.
//!
//! # Examples
//!
//! ```
//! use luracs_io::{SpeParser, SpectrumParser, atomic_write};
//!
//! let spe = "$MEAS_TIM:\n10 12\n$DATA:\n0 2\n5\n15\n25\n$ENER_FIT:\n0.0 2.5\n";
//! let spectrum = SpeParser::parse(spe, "demo.spe".into())?.get_spectrum()?;
//! assert_eq!(spectrum.channels, 3);
//!
//! let dir = std::env::temp_dir().join(format!("luracs_io_quickstart_{}", std::process::id()));
//! let path = dir.join("state.json");
//! atomic_write(&path, br#"{"ok":true}"#)?;
//! assert_eq!(std::fs::read(&path)?, br#"{"ok":true}"#);
//! std::fs::remove_dir_all(&dir)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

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
