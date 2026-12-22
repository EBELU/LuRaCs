//! Coordinated file, archive, driver, and background import handlers.

use std::path::{Path, PathBuf};

use crate::core::events::{ImportOptions, ImportSource, IoManagerEvent, SpectrumImportBundle};
use crate::core::instrument_library::Instrument;
use crate::core::io_manager::{ImportFilter, ImportOutcome};
use crate::core::spectrum_manager::SpectrumManager;
use crate::settings::SharedSettingsExt as _;
use crate::spectrogram::{Spectrogram, SpectrogramMode};
use luracs_io::InstrumentData;

use super::DispatchContext;
use super::spectrogram_ops::spectrogram_config_and_dir;

pub(super) fn apply_import_outcome(ctx: &mut DispatchContext<'_>, outcome: ImportOutcome) -> bool {
    match outcome {
        ImportOutcome::Spectrum(bundle) => apply_spectrum_import(ctx, bundle),
        ImportOutcome::Spectrogram(name) => {
            apply_spectrogram_import(ctx, name);
            false
        }
        ImportOutcome::Rois(rois) => {
            ctx.roi_mgr.load_rois(&rois);
            tracing::info!(count = rois.len(), "Imported ROIs");
            false
        }
        ImportOutcome::Instrument(inst) => {
            apply_instrument_import(ctx, inst);
            false
        }
        ImportOutcome::SpectrumAsBackground(parsed) => apply_background_import(ctx, parsed),
    }
}

fn apply_background_import(ctx: &mut DispatchContext<'_>, parsed: luracs_io::ParsedData) -> bool {
    let bundle: SpectrumImportBundle = parsed.into();
    let Some(fg) = &bundle.foreground else {
        tracing::warn!(
            name = %bundle.name,
            "Skipping background import: no foreground data"
        );
        return false;
    };
    let Some(target_name) = select_background_target(ctx.spectrum_mgr, &bundle.name, fg.channels)
    else {
        tracing::warn!(
            name = %bundle.name,
            channels = fg.channels,
            "No compatible target spectrum found for background import"
        );
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Background Import Error".into(),
            message: format!(
                "No spectrum with {} channels available to attach background {}",
                fg.channels, bundle.name
            ),
        });
        return true;
    };
    match ctx
        .spectrum_mgr
        .import_spectrum_as_background(&target_name, bundle)
    {
        Ok(()) => {
            if ctx.roi_mgr.spectrum_is_bkg_sub() {
                ctx.roi_mgr.update_roi(
                    &mut ctx.spectrum_mgr.spectrum_registry,
                    Some(&target_name),
                    None,
                    ctx.use_chi2,
                );
            }
            false
        }
        Err(err) => {
            tracing::error!(
                spectrum = %target_name,
                error = %err,
                "Background import failed"
            );
            ctx.io_mgr.emit(IoManagerEvent::Error {
                title: "Background Import Error".into(),
                message: format!("Failed to attach background to {target_name}: {err}"),
            });
            true
        }
    }
}

fn apply_instrument_import(ctx: &mut DispatchContext<'_>, inst: InstrumentData) {
    if let InstrumentData::Unique(unique) = inst
        && let Err(err) = ctx
            .io_mgr
            .unique_instrument_library
            .add_instrument(Instrument::Unique(unique))
    {
        tracing::error!("Instrument import failed: {err}");
    }
}

fn apply_spectrogram_import(ctx: &mut DispatchContext<'_>, name: String) {
    let (library_dir, config) = spectrogram_config_and_dir(ctx.settings);
    match Spectrogram::open(&name, &library_dir, config, SpectrogramMode::Resume) {
        Ok(sp) => {
            ctx.spectrogram_mgr.add_spectrogram(name, sp);
        }
        Err(err) => {
            tracing::error!(
                name = %name,
                "Spectrogram::open(Resume) failed: {err}"
            );
            ctx.io_mgr.emit(IoManagerEvent::Error {
                title: "Import failed".into(),
                message: format!("Could not open {name}: {err}"),
            });
        }
    }
}

fn apply_spectrum_import(ctx: &mut DispatchContext<'_>, bundle: luracs_io::ParsedData) -> bool {
    if let Err(err) = ctx.spectrum_mgr.import_spectrum(
        bundle.into(),
        ImportOptions {
            source: ImportSource::External,
            ..Default::default()
        },
    ) {
        tracing::error!("Spectrum import failed: {err}");
        ctx.io_mgr.emit(IoManagerEvent::StatusMessage(format!(
            "Spectrum import failed: {err}"
        )));
        return true;
    }
    false
}

pub(super) fn handle_export_data_library(ctx: &mut DispatchContext<'_>, zip_path: &Path) {
    let appdata = ctx.settings.read_settings().paths.appdata.clone();
    ctx.io_mgr.export_data_library(&appdata, zip_path);
}

pub(super) fn handle_import_background_file(
    ctx: &mut DispatchContext<'_>,
    target_name: &str,
    path: &Path,
) {
    if let Some(parent) = path.parent() {
        ctx.io_mgr
            .importer
            .set_last_opened_dir(parent.to_path_buf());
        ctx.settings.write_settings().paths.last_opened_dir = parent.to_path_buf();
    }
    let spec_lib = ctx
        .settings
        .read_settings()
        .paths
        .spectrogram_library
        .clone();
    let outcomes = ctx.io_mgr.importer.import_paths(
        std::slice::from_ref(&path.to_path_buf()),
        ImportFilter::Spectrum,
        &spec_lib,
    );
    let mut attached = false;
    for outcome in outcomes {
        if let ImportOutcome::Spectrum(bundle) = outcome {
            match ctx
                .spectrum_mgr
                .import_spectrum_as_background(target_name, bundle.into())
            {
                Ok(()) => {
                    ctx.io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                        "Attached background to {target_name}"
                    )));
                    attached = true;
                }
                Err(err) => {
                    ctx.io_mgr.emit(IoManagerEvent::Error {
                        title: "Background Import Error".into(),
                        message: format!("Failed to attach background to {target_name}: {err}"),
                    });
                    attached = true;
                }
            }
            break;
        }
    }
    if !attached {
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Background Import Error".into(),
            message: format!("Could not import a spectrum from {}", path.display()),
        });
    }
}

pub(super) fn handle_import_data_library(ctx: &mut DispatchContext<'_>, zip_path: &Path) {
    let appdata = ctx.settings.read_settings().paths.appdata.clone();
    ctx.io_mgr.import_data_library(zip_path, &appdata);
}

pub(super) fn handle_import_driver_files(ctx: &DispatchContext<'_>, files: &[PathBuf]) {
    let library = ctx
        .settings
        .read_settings()
        .paths
        .third_party_drivers_library
        .clone();
    ctx.io_mgr.import_driver_files(files, &library);
}

pub(super) fn handle_import_paths(ctx: &mut DispatchContext<'_>, paths: &[PathBuf]) {
    let Some(first) = paths.first() else {
        return;
    };
    if let Some(parent) = first.parent() {
        ctx.io_mgr
            .importer
            .set_last_opened_dir(parent.to_path_buf());
        ctx.settings.write_settings().paths.last_opened_dir = parent.to_path_buf();
    }
    {
        let mut cfg = ctx.settings.write_settings();
        for path in paths {
            cfg.session.record_recent_file(path);
        }
    }
    let spec_lib = ctx
        .settings
        .read_settings()
        .paths
        .spectrogram_library
        .clone();
    let outcomes = ctx
        .io_mgr
        .importer
        .import_paths(paths, ImportFilter::All, &spec_lib);
    let total = outcomes.len();
    let mut had_toast = false;

    for outcome in outcomes {
        if apply_import_outcome(ctx, outcome) {
            had_toast = true;
        }
    }
    if total > 0 && !had_toast {
        ctx.io_mgr.emit(IoManagerEvent::StatusMessage(format!(
            "Imported {total} item(s)"
        )));
    }
}

fn select_background_target(
    spectrum_mgr: &SpectrumManager,
    preferred_name: &str,
    channels: usize,
) -> Option<String> {
    if spectrum_mgr
        .get_spectrum(preferred_name)
        .is_some_and(|spec| spec.channels == channels)
    {
        return Some(preferred_name.to_owned());
    }
    let mut candidates: Vec<(&String, bool)> = spectrum_mgr
        .get_spectra_dict()
        .iter()
        .filter(|(_, spec)| spec.channels == channels)
        .map(|(key, spec)| (key, spec.show_in_plot))
        .collect();
    candidates.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
    candidates.first().map(|(name, _)| (*name).clone())
}
