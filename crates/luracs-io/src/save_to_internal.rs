//! Persists spectra, instruments, and ROIs into internal library directories
//! as N42 XML files.
//!
//! Each entry point takes its target library directory explicitly rather than
//! reading global configuration state.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

use crate::file_io::{N42Error, N42Writer, WriteOptions, write_generic_instrument_xml};
use luracs_domain::{GenericInstrument, Spectrum, UniqueInstrument};

/// Error returned when saving an item to an internal library directory.
#[derive(Debug, Error)]
pub enum SaveError {
    /// Filesystem I/O failure while creating directories or writing files.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// N42 XML serialization or writer failure.
    #[error("N42 write error: {0}")]
    N42(#[from] N42Error),
}

/// Convenience result alias for internal library save operations.
pub type SaveResult<T> = std::result::Result<T, SaveError>;

/// Writes `spectrum` to `<library>/<spectrum.name>.xml`.
///
/// The `.xml` extension is appended by [`N42Writer::write_out`]; callers pass
/// the library directory only.
///
/// # Errors
///
/// Returns [`SaveError::Io`] if `library` cannot be created, or
/// [`SaveError::N42`] if N42 XML generation or writing fails.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
/// use luracs_domain::Spectrum;
/// use luracs_io::save_spectrum_to_library;
///
/// let spectrum = Spectrum::new(1024, "cs137_check");
/// let written = save_spectrum_to_library(&spectrum, Path::new("/tmp/spectra"))?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn save_spectrum_to_library(spectrum: &Spectrum, library: &Path) -> SaveResult<PathBuf> {
    std::fs::create_dir_all(library)?;
    let stem = library.join(&spectrum.name);
    let new_file = stem.with_extension("xml");

    N42Writer::new(spectrum, &stem, WriteOptions::default())?.write_out()?;

    tracing::debug!(path = %new_file.display(), "spectrum saved to library");
    Ok(new_file)
}

/// Borrowed reference to either a unique or generic instrument definition.
pub enum InstrumentRef<'a> {
    /// Serial-numbered detector instance.
    Unique(&'a UniqueInstrument),
    /// Reusable detector model template.
    Generic(&'a GenericInstrument),
}

impl<'a> From<&'a UniqueInstrument> for InstrumentRef<'a> {
    fn from(u: &'a UniqueInstrument) -> Self {
        Self::Unique(u)
    }
}

impl<'a> From<&'a GenericInstrument> for InstrumentRef<'a> {
    fn from(g: &'a GenericInstrument) -> Self {
        Self::Generic(g)
    }
}

/// Writes an instrument to its library directory as a stub N42 XML file.
///
/// - [`InstrumentRef::Unique`] instruments are written to `unique_library` under `<name>.xml`.
/// - [`InstrumentRef::Generic`] instruments are written to `generic_library` under `<model>.xml`.
///
/// # Errors
///
/// Returns [`SaveError::Io`] if the target directory cannot be created, or
/// [`SaveError::N42`] if XML serialization or writing fails.
pub fn save_instrument_to_library(
    instrument: InstrumentRef<'_>,
    unique_library: &Path,
    generic_library: &Path,
) -> SaveResult<PathBuf> {
    match instrument {
        InstrumentRef::Unique(u) => {
            std::fs::create_dir_all(unique_library)?;
            let stem = unique_library.join(&u.name);
            let new_file = stem.with_extension("xml");

            // NOTE: `N42Writer` requires a `&Spectrum` carrier even when exporting only `<Instrument>`.
            let mut dummy = Spectrum::new(1, "Dummy");
            dummy.instrument = Some(Arc::new(u.clone()));

            N42Writer::new(
                &dummy,
                &stem,
                WriteOptions {
                    export_spectrum: false,
                    export_rois: false,
                    export_instrument: true,
                    comment: None,
                },
            )?
            .write_out()?;

            tracing::debug!(path = %new_file.display(), "instrument saved to library");
            Ok(new_file)
        }
        InstrumentRef::Generic(g) => {
            std::fs::create_dir_all(generic_library)?;
            let stem = generic_library.join(&g.model);
            let new_file = stem.with_extension("xml");
            write_generic_instrument_xml(g, &stem)?;
            tracing::debug!(path = %new_file.display(), "generic instrument saved to library");
            Ok(new_file)
        }
    }
}

/// Writes the ROIs of `spectrum` to `<library>/<spectrum.name>.xml`.
///
/// The output file contains only the `<LRC:LuRaCs>/<Peaks>` section
/// (`export_spectrum: false`, `export_instrument: false`).
///
/// # Errors
///
/// Returns [`SaveError::Io`] if `library` cannot be created, or
/// [`SaveError::N42`] if XML serialization or writing fails.
pub fn save_rois_to_library(spectrum: &Spectrum, library: &Path) -> SaveResult<PathBuf> {
    std::fs::create_dir_all(library)?;
    let stem = library.join(&spectrum.name);
    let new_file = stem.with_extension("xml");

    N42Writer::new(
        spectrum,
        &stem,
        WriteOptions {
            export_spectrum: false,
            export_rois: true,
            export_instrument: false,
            comment: None,
        },
    )?
    .write_out()?;

    tracing::debug!(path = %new_file.display(), "ROIs saved to library");
    Ok(new_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::SpectrumData;
    use ndarray::Array1;

    #[test]
    fn test_save_spectrum_instrument_and_rois_to_library() {
        let dir = std::env::temp_dir().join("luracs_test_save_internal");
        drop(std::fs::remove_dir_all(&dir));
        let spec_dir = dir.join("spectra");
        let uniq_dir = dir.join("unique");
        let gen_dir = dir.join("generic");
        let roi_dir = dir.join("rois");

        let mut spec = Spectrum::new(4, "Spec1");
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
                channels: 4,
                total_counts: 10,
                live_time: 2.0,
                real_time: Some(2.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let spec_path = save_spectrum_to_library(&spec, &spec_dir).unwrap();
        assert!(spec_path.exists());

        let generic = GenericInstrument {
            model: "GenModel".to_string(),
            ..Default::default()
        };
        let unique = UniqueInstrument::from_template("Uniq1", &generic);

        let uniq_path =
            save_instrument_to_library(InstrumentRef::from(&unique), &uniq_dir, &gen_dir).unwrap();
        assert!(uniq_path.exists());

        let gen_path =
            save_instrument_to_library(InstrumentRef::from(&generic), &uniq_dir, &gen_dir).unwrap();
        assert!(gen_path.exists());
        let parsed = crate::file_io::XmlParser::open(&gen_path, false).unwrap();
        match parsed.get_instrument_owned() {
            Some(crate::file_io::InstrumentData::Generic(g)) => {
                assert_eq!(g.model, "GenModel");
            }
            other => panic!("expected GenericInstrument, got {other:?}"),
        }

        let roi_path = save_rois_to_library(&spec, &roi_dir).unwrap();
        assert!(roi_path.exists());

        drop(std::fs::remove_dir_all(&dir));
    }
}
