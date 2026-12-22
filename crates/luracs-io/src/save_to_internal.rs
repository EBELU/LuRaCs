//! Internal library writers for spectra, instruments, and ROIs.
//!
//! Serializes domain objects into caller-supplied library directories as
//! ANSI N42.42 XML files via [`N42Writer`] and [`write_generic_instrument_xml`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

use crate::file_io::{N42Error, N42Writer, WriteOptions, write_generic_instrument_xml};
use luracs_domain::{GenericInstrument, Spectrum, UniqueInstrument};

/// Borrowed reference to either a unique or generic instrument.
#[derive(Debug, Clone, Copy)]
pub enum InstrumentRef<'inst> {
    /// Detector model template shared across unique instances.
    Generic(&'inst GenericInstrument),
    /// Calibrated, serial-numbered detector instance.
    Unique(&'inst UniqueInstrument),
}

/// Errors returned when saving domain objects to internal library directories.
#[derive(Debug, Error)]
pub enum SaveError {
    /// Underlying filesystem error while creating directories or writing files.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// N42 XML serialization error from [`N42Writer`].
    #[error("N42 write error: {0}")]
    N42(#[from] N42Error),
}

/// Convenience result alias for internal library save operations.
pub type SaveResult<T> = Result<T, SaveError>;

impl<'inst> From<&'inst GenericInstrument> for InstrumentRef<'inst> {
    fn from(inst: &'inst GenericInstrument) -> Self {
        Self::Generic(inst)
    }
}

impl<'inst> From<&'inst UniqueInstrument> for InstrumentRef<'inst> {
    fn from(inst: &'inst UniqueInstrument) -> Self {
        Self::Unique(inst)
    }
}

/// Writes an instrument to its library directory as a stub N42 XML file.
///
/// Unique instruments are written to `unique_library/<name>.xml`; generic
/// instruments are written to `generic_library/<model>.xml`.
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
        InstrumentRef::Unique(unique) => {
            std::fs::create_dir_all(unique_library)?;
            let stem = unique_library.join(craft_naming::replace_reserved(&unique.name));
            let new_file = stem.with_extension("xml");

            let mut dummy = Spectrum::new(1, "Dummy");
            dummy.instrument = Some(Arc::new(unique.clone()));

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
        InstrumentRef::Generic(generic) => {
            std::fs::create_dir_all(generic_library)?;
            let stem = generic_library.join(craft_naming::replace_reserved(&generic.model));
            let new_file = stem.with_extension("xml");
            write_generic_instrument_xml(generic, &stem)?;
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
    let stem = library.join(craft_naming::replace_reserved(&spectrum.name));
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

/// Writes `spectrum` to `<library>/<spectrum.name>.xml`.
///
/// The `.xml` extension is appended by [`N42Writer::write_out`].
///
/// # Errors
///
/// Returns [`SaveError::Io`] if `library` cannot be created, or
/// [`SaveError::N42`] if XML serialization or writing fails.
pub fn save_spectrum_to_library(spectrum: &Spectrum, library: &Path) -> SaveResult<PathBuf> {
    std::fs::create_dir_all(library)?;
    let stem = library.join(craft_naming::replace_reserved(&spectrum.name));
    let new_file = stem.with_extension("xml");

    N42Writer::new(spectrum, &stem, WriteOptions::default())?.write_out()?;

    tracing::debug!(path = %new_file.display(), "spectrum saved to library");
    Ok(new_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::SpectrumData;
    use ndarray::Array1;

    #[test]
    fn save_spectrum_instrument_and_rois_to_library() {
        let dir = std::env::temp_dir().join("luracs_test_save_internal");
        drop(std::fs::remove_dir_all(&dir));
        let spec_dir = dir.join("spectra");
        let uniq_dir = dir.join("unique");
        let gen_dir = dir.join("generic");
        let roi_dir = dir.join("rois");

        let mut spec = Spectrum::new(4, "Spec1");
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64]),
                channels: 4,
                total_counts: 10,
                live_time: 2.0_f64,
                real_time: Some(2.0_f64),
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
            model: "GenModel".to_owned(),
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
        let inst = parsed.get_instrument_owned();
        assert!(
            matches!(
                inst.as_ref(),
                Some(crate::file_io::InstrumentData::Generic(gen_inst))
                    if gen_inst.model == "GenModel"
            ),
            "expected GenericInstrument, got {inst:?}"
        );

        let roi_path = save_rois_to_library(&spec, &roi_dir).unwrap();
        assert!(roi_path.exists());

        drop(std::fs::remove_dir_all(&dir));
    }
}
