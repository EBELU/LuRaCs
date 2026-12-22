//! Central single-pass command and event dispatcher across domain managers.
//!
//! Each frame drains queued [`AppCommand`]s onto target managers, collects
//! pending [`AppEvent`]s, fans them out once in deterministic manager order,
//! and defers any follow-up events to the next cycle to prevent in-frame cascades.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use crate::core::events::{
    AppCommand, AppEvent, ImportOptions, ImportSource, IoManagerEvent, SpectrumImportBundle,
    SpectrumManagerEvent,
};
use crate::core::instrument_library::Instrument;
use crate::core::io_manager::{ImportFilter, ImportOutcome, IoManager, RoisSaveInput, SaveInput};
use crate::core::roi_manager::RoiManager;
use crate::core::run_manager::RunManager;
use crate::core::spectrogram_manager::{SpectrogramManager, energy_axis_for};
use crate::core::spectrum_manager::{ForegroundInput, SpectrumManager};
use crate::settings::{Category, SettingsEvent, SharedSettings, SharedSettingsExt as _};
use crate::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
use crate::theme::{ThemeManager, ThemeManagerEvent};
use luracs_io::InstrumentData;

struct DispatchContext<'ctx> {
    io_mgr: &'ctx mut IoManager,
    roi_mgr: &'ctx mut RoiManager,
    run_mgr: &'ctx mut RunManager,
    settings: &'ctx SharedSettings,
    spectrogram_mgr: &'ctx mut SpectrogramManager,
    spectrum_mgr: &'ctx mut SpectrumManager,
    theme_mgr: Option<&'ctx mut ThemeManager>,
    use_chi2: bool,
}

/// Central dispatcher routing commands to managers and events between managers
/// and the GUI/Headless runner.
#[derive(Debug)]
pub struct EventDispatcher {
    command_inbox: VecDeque<AppCommand>,
    event_inbox: VecDeque<AppEvent>,
}

struct SummedRows {
    end_date: Option<jiff::ZonedDateTime>,
    start_date: Option<jiff::ZonedDateTime>,
    total_dt: f64,
    y_axis: ndarray::Array1<f64>,
}

impl Default for EventDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl EventDispatcher {
    fn apply_background_import(
        ctx: &mut DispatchContext<'_>,
        parsed: luracs_io::ParsedData,
    ) -> bool {
        let bundle: SpectrumImportBundle = parsed.into();
        let Some(fg) = &bundle.foreground else {
            tracing::warn!(
                name = %bundle.name,
                "Skipping background import: no foreground data"
            );
            return false;
        };
        let Some(target_name) =
            select_background_target(ctx.spectrum_mgr, &bundle.name, fg.channels)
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

    fn apply_import_outcome(ctx: &mut DispatchContext<'_>, outcome: ImportOutcome) -> bool {
        match outcome {
            ImportOutcome::Spectrum(bundle) => Self::apply_spectrum_import(ctx, bundle),
            ImportOutcome::Spectrogram(name) => {
                Self::apply_spectrogram_import(ctx, name);
                false
            }
            ImportOutcome::Rois(rois) => {
                ctx.roi_mgr.load_rois(&rois);
                tracing::info!(count = rois.len(), "Imported ROIs");
                false
            }
            ImportOutcome::Instrument(inst) => {
                Self::apply_instrument_import(ctx, inst);
                false
            }
            ImportOutcome::SpectrumAsBackground(parsed) => {
                Self::apply_background_import(ctx, parsed)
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

    fn collect_manager_events(ctx: &mut DispatchContext<'_>) -> Vec<AppEvent> {
        let mut collected = Vec::new();
        for ev in ctx.io_mgr.file_index.drain_events() {
            collected.push(AppEvent::FileIndex(ev));
        }
        for ev in ctx.io_mgr.drain_events() {
            collected.push(AppEvent::Io(ev));
        }
        for ev in ctx.spectrum_mgr.drain_events() {
            collected.push(AppEvent::Spectrum(ev));
        }
        for ev in ctx.roi_mgr.drain_events() {
            collected.push(AppEvent::Roi(ev));
        }
        for ev in ctx.spectrogram_mgr.drain_events() {
            collected.push(AppEvent::Spectrogram(Box::new(ev)));
        }
        for ev in ctx.io_mgr.unique_instrument_library.drain_events() {
            collected.push(AppEvent::Instrument(Box::new(ev)));
        }
        for ev in ctx.io_mgr.generic_instrument_library.drain_events() {
            collected.push(AppEvent::Instrument(Box::new(ev)));
        }
        for ev in ctx.spectrum_mgr.nuclide_library.drain_events() {
            collected.push(AppEvent::Nuclide(ev));
        }
        let settings_events = ctx.settings.write_settings().drain_events();
        for ev in settings_events {
            collected.push(AppEvent::Settings(ev));
        }
        if let Some(tm) = ctx.theme_mgr.as_deref_mut() {
            for ev in tm.drain_events() {
                collected.push(AppEvent::Theme(ev));
            }
        }
        collected
    }

    /// Runs a single-frame dispatch cycle without extra commands.
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinator dispatches across all top-level managers"
    )]
    pub fn dispatch(
        &mut self,
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &mut RunManager,
        io_mgr: &mut IoManager,
        theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
    ) -> Vec<AppEvent> {
        self.dispatch_with_commands(
            spectrum_mgr,
            roi_mgr,
            spectrogram_mgr,
            run_mgr,
            io_mgr,
            theme_mgr,
            settings,
            std::iter::empty(),
        )
    }

    fn dispatch_command_batch(&mut self, ctx: &mut DispatchContext<'_>, load_calibration: bool) {
        let cmd_batch: Vec<AppCommand> = self.command_inbox.drain(..).collect();
        for cmd in cmd_batch {
            tracing::trace!(target: "luracs::commands", command = ?cmd, "executing command");
            let pre_cal_x_axis = if let AppCommand::CalibrateSpectrum { name, .. } = &cmd {
                ctx.spectrum_mgr
                    .get_spectrum(name)
                    .map(|spec| (name.clone(), spec.x_axis.to_vec()))
            } else {
                None
            };
            ctx.io_mgr.handle_command(&cmd);
            ctx.spectrum_mgr.handle_command(&cmd, load_calibration);
            if let Some((spec_name, old_x)) = pre_cal_x_axis
                && let Some(new_x) = ctx
                    .spectrum_mgr
                    .get_spectrum(&spec_name)
                    .map(|spec| spec.x_axis.to_vec())
            {
                remap_rois_after_calibration(ctx.roi_mgr, &spec_name, &old_x, &new_x);
            }
            ctx.roi_mgr
                .handle_command(&cmd, &mut ctx.spectrum_mgr.spectrum_registry, ctx.use_chi2);
            ctx.spectrogram_mgr.handle_command(&cmd);
            ctx.run_mgr.handle_command(&cmd);
            if let AppCommand::SetTheme { name } = &cmd
                && let Some(tm) = ctx.theme_mgr.as_deref_mut()
                && let Err(err) = tm.set_theme_by_name(name)
            {
                tracing::warn!(theme = %name, "set_theme_by_name failed: {err}");
            }
            Self::handle_coordinated_command(ctx, cmd);
        }
    }

    fn dispatch_single_event(ctx: &mut DispatchContext<'_>, ev: &AppEvent, load_calibration: bool) {
        tracing::trace!(target: "luracs::events", event = ?ev, "dispatching event");

        // IO manager handles file-index instrument additions and discovered instruments
        ctx.io_mgr.handle_event(ev);

        // Spectrum manager ingests device / spectrum command events
        ctx.spectrum_mgr.handle_event(ev, load_calibration);

        // Attach matching library instrument when a new device spectrum is created
        if let AppEvent::Spectrum(SpectrumManagerEvent::SpectrumCreated(name)) = ev {
            attach_library_instrument_to_created_spectrum(ctx, name, load_calibration);
        }

        if let AppEvent::Settings(SettingsEvent::SettingChanged(change)) = ev
            && change.category == Category::Optimizer
        {
            let cfg = ctx.settings.read_settings();
            ctx.use_chi2 = cfg.optimizer.use_chi2_weight;
            ctx.roi_mgr
                .set_optimizer_settings(cfg.optimizer.max_iter, cfg.optimizer.tolerance);
            ctx.roi_mgr
                .set_optimizer_integrate_bins(cfg.optimizer.integrate_bins);
        }

        // ROI manager ingests ROI commands and spectrum lifecycle events
        ctx.roi_mgr
            .handle_event(ev, &mut ctx.spectrum_mgr.spectrum_registry, ctx.use_chi2);

        // Spectrogram manager ingests device/GPS updates
        ctx.spectrogram_mgr.handle_event(ev);

        // Propagate live Scanning settings changes to RunManager's PollConfig & ORTEC FPGA dir
        if let AppEvent::Settings(SettingsEvent::SettingChanged(change)) = ev
            && change.category == Category::Scanning
        {
            sync_scanning_settings_to_run_mgr(ctx.settings, ctx.run_mgr);
        }

        // Theme persistence
        if let AppEvent::Theme(ThemeManagerEvent::ThemeChanged { name }) = ev {
            let mut cfg = ctx.settings.write_settings();
            if let Err(err) = cfg.update(
                Category::Theme,
                "name",
                serde_json::Value::String(name.clone()),
            ) {
                tracing::warn!("could not persist theme choice: {err}");
            }
        }
    }

    /// Runs a single-frame dispatch cycle with incoming [`AppCommand`]s.
    ///
    /// Executes queued and incoming commands, collects pending events from background
    /// services and manager outboxes, fans out this frame's batch once across listeners,
    /// and queues any follow-up events for the next frame.
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinator dispatches across all top-level managers"
    )]
    pub fn dispatch_with_commands<I: IntoIterator<Item = AppCommand>>(
        &mut self,
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &mut RunManager,
        io_mgr: &mut IoManager,
        theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
        commands: I,
    ) -> Vec<AppEvent> {
        // INVARIANT: Drop the `settings` read guard before command/event dispatch because
        // downstream handlers (`collect_manager_events`, `ThemeChanged`, `ImportPaths`) acquire
        // `settings.write_settings()`.
        let (use_chi2, max_iter, tolerance, integrate_bins, load_calibration, ortec_rbf_dir) = {
            let cfg = settings.read_settings();
            (
                cfg.optimizer.use_chi2_weight,
                cfg.optimizer.max_iter,
                cfg.optimizer.tolerance,
                cfg.optimizer.integrate_bins,
                cfg.importing.load_calibration,
                trimmed_non_empty_path(cfg.scanning.ortec_rbf_dir.as_deref()),
            )
        };
        roi_mgr.set_optimizer_settings(max_iter, tolerance);
        roi_mgr.set_optimizer_integrate_bins(integrate_bins);
        run_mgr.set_ortec_rbf_dir(ortec_rbf_dir);

        let mut ctx = DispatchContext {
            io_mgr,
            roi_mgr,
            run_mgr,
            settings,
            spectrogram_mgr,
            spectrum_mgr,
            theme_mgr,
            use_chi2,
        };

        // 1. Execute imperative commands on their target managers.
        self.command_inbox.extend(commands);
        self.dispatch_command_batch(&mut ctx, load_calibration);

        // 2. Ingest asynchronous events from background sources and manager outboxes.
        self.event_inbox
            .extend(ctx.run_mgr.poll().into_iter().map(AppEvent::Run));
        self.event_inbox
            .extend(Self::collect_manager_events(&mut ctx));

        if self.event_inbox.is_empty() {
            return Vec::new();
        }

        // INVARIANT: Single-pass fan-out order (`io_mgr` -> `spectrum_mgr` -> instrument attach
        // -> `roi_mgr` -> `spectrogram_mgr` -> `run_mgr` poll config -> theme persistence).
        // Any follow-up events emitted during this pass are buffered for the next frame so
        // dispatch terminates in O(batch) without recursive cascades.
        let current_batch: Vec<AppEvent> = self.event_inbox.drain(..).collect();

        for ev in &current_batch {
            Self::dispatch_single_event(&mut ctx, ev, load_calibration);
        }

        // 4. Queue any events emitted while handling this batch for the next frame.
        self.event_inbox
            .extend(Self::collect_manager_events(&mut ctx));

        current_batch
    }

    fn handle_coordinated_command(ctx: &mut DispatchContext<'_>, cmd: AppCommand) {
        let Some(cmd) = Self::handle_coordinated_spectrum_command(ctx, cmd) else {
            return;
        };
        match cmd {
            AppCommand::ExportSpectrogramToSpectrum {
                db_name,
                spectrum_name,
                remark,
                row_range,
            } => export_spectrogram_to_spectrum(ctx, &db_name, &spectrum_name, &remark, row_range),
            AppCommand::StartSpectrogram {
                db_name,
                device,
                interval,
                channel_truncation,
            } => handle_start_spectrogram(ctx, &db_name, device, interval, channel_truncation),
            AppCommand::ExportDataLibrary { zip_path } => {
                handle_export_data_library(ctx, &zip_path);
            }
            AppCommand::ImportDataLibrary { zip_path } => {
                handle_import_data_library(ctx, &zip_path);
            }
            AppCommand::ImportDriverFiles { files } => handle_import_driver_files(ctx, &files),
            AppCommand::ImportPaths { paths } => handle_import_paths(ctx, &paths),
            AppCommand::AddAndFitRoi(_)
            | AppCommand::AddAndFitRois(_)
            | AppCommand::AddAndSelectRoi(_)
            | AppCommand::AddMockDevice
            | AppCommand::AddRoi(_)
            | AppCommand::AddRois(_)
            | AppCommand::AddSpectrogram { .. }
            | AppCommand::AddSpectrogramRoi { .. }
            | AppCommand::CalibrateSpectrum { .. }
            | AppCommand::ClearAllRois
            | AppCommand::ClearSpectrogramRois
            | AppCommand::ClearSpectrumBackground { .. }
            | AppCommand::CloseSpectrogram { .. }
            | AppCommand::ConnectDevice { .. }
            | AppCommand::ConnectMockGps
            | AppCommand::ConnectSerialGps { .. }
            | AppCommand::CreateDeconvolvedSpectrum { .. }
            | AppCommand::CreateSpectrum { .. }
            | AppCommand::DeleteLibraryFile { .. }
            | AppCommand::DisconnectAllDevices
            | AppCommand::DisconnectDevice { .. }
            | AppCommand::DisconnectGps
            | AppCommand::EstimateContinuumBackground { .. }
            | AppCommand::FitRoi { .. }
            | AppCommand::ImportSpectrumBackgroundFile { .. }
            | AppCommand::ImportSpectrumBundle(_)
            | AppCommand::LoadLibrarySpectrogram { .. }
            | AppCommand::LoadLibrarySpectrum { .. }
            | AppCommand::LoadRoisToSpectrogram(_)
            | AppCommand::LoadRoisToSpectrum(_)
            | AppCommand::PasteRoiAt { .. }
            | AppCommand::PushExternalGpsData(_)
            | AppCommand::RefitRois { .. }
            | AppCommand::RemoveRoi { .. }
            | AppCommand::RemoveSpectrogramRoi { .. }
            | AppCommand::RemoveSpectrum { .. }
            | AppCommand::RenameLibrarySpectrogram { .. }
            | AppCommand::RenameSpectrum { .. }
            | AppCommand::ResetAllSpectra
            | AppCommand::ResizeSpectrogramDeque(_)
            | AppCommand::RetryBluetooth { .. }
            | AppCommand::RunFileIndex
            | AppCommand::SaveLibraryInstrument { .. }
            | AppCommand::SaveRoisToLibrary { .. }
            | AppCommand::SaveSpectrumToLibrary { .. }
            | AppCommand::SelectRoi(_)
            | AppCommand::SendDeviceCommand { .. }
            | AppCommand::SetInstrumentCalibration { .. }
            | AppCommand::SetInstrumentEfficiency { .. }
            | AppCommand::SetInstrumentResolution { .. }
            | AppCommand::SetRoiBkgSub(_)
            | AppCommand::SetRoiBoundRaw { .. }
            | AppCommand::SetRoiCps(_)
            | AppCommand::SetRoiEmission { .. }
            | AppCommand::SetRoiOwner { .. }
            | AppCommand::SetSpectrogramPaused { .. }
            | AppCommand::SetSpectrogramRoiEditMode(_)
            | AppCommand::SetSpectrumBackground { .. }
            | AppCommand::SetSpectrumBackgroundFromLoaded { .. }
            | AppCommand::SetSpectrumColor { .. }
            | AppCommand::SetSpectrumInstrumentFromLibrary { .. }
            | AppCommand::SetSpectrumRemark { .. }
            | AppCommand::SetSpectrumVisibility { .. }
            | AppCommand::SetTabbedSpectrumView(_)
            | AppCommand::SetTheme { .. }
            | AppCommand::StartAcquisitionAll
            | AppCommand::StopAcquisitionAll
            | AppCommand::TrackSelectedNuclide { .. }
            | AppCommand::UpdateForeground { .. }
            | AppCommand::UpdateLibraryRois { .. }
            | AppCommand::UpdateLibrarySpectrum { .. }
            | AppCommand::UpdateRoiSettings { .. }
            | AppCommand::UpdateSpectrogramRoiAlias { .. }
            | AppCommand::UpdateSpectrogramRoiBounds { .. } => {}
        }
    }

    fn handle_coordinated_spectrum_command(
        ctx: &mut DispatchContext<'_>,
        cmd: AppCommand,
    ) -> Option<AppCommand> {
        if let AppCommand::UpdateRoiSettings { tag, patch } = cmd {
            ctx.roi_mgr.update_roi_settings(
                &mut ctx.spectrum_mgr.spectrum_registry,
                &tag,
                patch,
                ctx.use_chi2,
            );
            None
        } else if let AppCommand::SendDeviceCommand { name, command } = cmd {
            ctx.run_mgr.send_device_command(&name, command);
            None
        } else if let AppCommand::SetSpectrumInstrumentFromLibrary {
            spectrum_name,
            instrument_key,
        } = cmd
        {
            handle_set_spectrum_instrument(ctx, &spectrum_name, instrument_key.as_deref());
            None
        } else if let AppCommand::ImportSpectrumBackgroundFile { target_name, path } = cmd {
            handle_import_background_file(ctx, &target_name, &path);
            None
        } else if let AppCommand::SaveSpectrumToLibrary { name } = cmd {
            handle_save_spectrum_to_library(ctx, &name);
            None
        } else if let AppCommand::SaveRoisToLibrary {
            name,
            owner_spectrum,
        } = cmd
        {
            handle_save_rois_to_library(ctx, &name, owner_spectrum.as_deref());
            None
        } else if let AppCommand::SetSpectrumBackground {
            target_spectrum,
            background,
        } = cmd
        {
            handle_set_spectrum_background(ctx, &target_spectrum, background);
            None
        } else if let AppCommand::EstimateContinuumBackground {
            target_spectrum,
            method,
            config,
        } = cmd
        {
            handle_estimate_continuum(ctx, &target_spectrum, method, &config);
            None
        } else {
            Some(cmd)
        }
    }

    /// Constructs an empty [`EventDispatcher`] with no queued commands or events.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            command_inbox: VecDeque::new(),
            event_inbox: VecDeque::new(),
        }
    }

    /// Enqueues a single imperative [`AppCommand`] for the next dispatch cycle.
    pub fn send_command(&mut self, cmd: AppCommand) {
        self.command_inbox.push_back(cmd);
    }

    /// Enqueues a batch of imperative [`AppCommand`]s for the next dispatch cycle.
    pub fn send_commands<I: IntoIterator<Item = AppCommand>>(&mut self, cmds: I) {
        self.command_inbox.extend(cmds);
    }

    /// Enqueues a single [`AppEvent`] for the next dispatch cycle.
    pub fn send_event<E: Into<AppEvent>>(&mut self, event: E) {
        self.event_inbox.push_back(event.into());
    }

    /// Enqueues a batch of [`AppEvent`]s for the next dispatch cycle.
    pub fn send_events<I: IntoIterator<Item = AppEvent>>(&mut self, events: I) {
        self.event_inbox.extend(events);
    }
}

fn apply_exported_spectrum_data(
    ctx: &mut DispatchContext<'_>,
    spectrum_name: &str,
    remark: &str,
    device_id: String,
    x_axis: ndarray::Array1<f64>,
    effective_coeffs: Vec<f64>,
    fg_data: luracs_domain::SpectrumData,
) -> bool {
    if let Err(err) = ctx
        .spectrum_mgr
        .set_foreground_spectrum(spectrum_name, ForegroundInput::Raw(fg_data))
    {
        tracing::error!(
            spectrum = %spectrum_name,
            error = %err,
            "Failed to set foreground on exported spectrum"
        );
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Failed to set foreground on {spectrum_name}: {err}"),
        });
        return false;
    }

    if !effective_coeffs.is_empty()
        && let Err(err) = ctx
            .spectrum_mgr
            .calibrate_spectrum(spectrum_name, effective_coeffs)
    {
        tracing::warn!(
            spectrum = %spectrum_name,
            error = %err,
            "Failed to calibrate exported spectrum"
        );
    }

    if let Some(spec) = ctx.spectrum_mgr.spectrum_registry.get_mut(spectrum_name) {
        spec.x_axis = x_axis;
        remark.clone_into(&mut spec.remark);
        if spec.instrument_id.is_none() && !device_id.is_empty() {
            spec.instrument_id = Some(device_id);
        }
    }
    true
}

fn assign_spectrum_instrument(ctx: &mut DispatchContext<'_>, spectrum_name: &str, key: &str) {
    let Some(unique) = ctx
        .io_mgr
        .unique_instrument_library
        .get_instrument_by_name(key)
        .and_then(|inst| inst.as_unique())
        .cloned()
    else {
        tracing::warn!(instrument = %key, "Library instrument not found");
        return;
    };
    let model = unique.model.clone();
    if let Err(err) = ctx
        .spectrum_mgr
        .set_spectrum_instrument(spectrum_name, unique)
    {
        tracing::warn!(spectrum = %spectrum_name, error = %err, "set_spectrum_instrument failed");
    } else if let Some(spec) = ctx.spectrum_mgr.spectrum_registry.get_mut(spectrum_name) {
        spec.instrument_model = Some(model);
    }
}

fn attach_library_instrument_to_created_spectrum(
    ctx: &mut DispatchContext<'_>,
    name: &str,
    load_calibration: bool,
) {
    let Some(dev) = ctx
        .spectrum_mgr
        .get_spectrum(name)
        .filter(|spec| spec.instrument.is_none())
        .and_then(|spec| spec.connection.clone())
    else {
        return;
    };
    let Some(unique) = ctx
        .io_mgr
        .unique_instrument_library
        .get_instrument_by_name(&dev)
        .and_then(|inst| inst.as_unique())
        .cloned()
    else {
        return;
    };
    let coeffs = if load_calibration {
        unique.calibration_coefficients.clone()
    } else {
        None
    };
    if let Err(err) = ctx.spectrum_mgr.set_spectrum_instrument(name, unique) {
        tracing::warn!(
            spectrum = %name,
            error = %err,
            "Failed to attach library instrument to spectrum"
        );
    }
    if let Some(cal_coeffs) = coeffs
        && let Err(err) = ctx.spectrum_mgr.calibrate_spectrum(name, cal_coeffs)
    {
        tracing::warn!(
            spectrum = %name,
            error = %err,
            "Failed to apply instrument calibration to spectrum"
        );
    }
}

fn clear_spectrum_instrument(ctx: &mut DispatchContext<'_>, spectrum_name: &str) {
    if let Err(err) = ctx.spectrum_mgr.clear_spectrum_instrument(spectrum_name) {
        tracing::warn!(spectrum = %spectrum_name, error = %err, "clear_spectrum_instrument failed");
    } else if let Some(spec) = ctx.spectrum_mgr.spectrum_registry.get_mut(spectrum_name) {
        spec.instrument_model = None;
    }
}

fn collect_reference_rois(
    roi_mgr: &RoiManager,
    owner_spectrum: Option<&str>,
) -> Vec<luracs_domain::Roi> {
    let mut rois: Vec<luracs_domain::Roi> = roi_mgr
        .registry()
        .values()
        .filter(|roi| {
            owner_spectrum.is_none_or(|owner| roi.owner_spectrum.as_deref() == Some(owner))
        })
        .cloned()
        .map(|mut roi| {
            // Reference ROIs store bounds, fit/background config, and nuclide
            // assignment without per-spectrum evaluation results, fits, or counts.
            roi.fit = None;
            roi.roi_counts = 0.0_f64;
            roi.live_time = 0.0_f64;
            roi.spectrum.clear();
            roi.owner_spectrum = None;
            roi
        })
        .collect();
    rois.sort_by(|left, right| {
        left.roi_bound
            .0
            .total_cmp(&right.roi_bound.0)
            .then_with(|| left.tag.cmp(&right.tag))
    });
    rois
}

fn effective_calibration_coeffs(sp: &Spectrogram) -> Vec<f64> {
    let raw_coeffs = sp.calibration_coeff();
    let concat = sp.concat_factor().max(1);
    let step = f64::from(u32::try_from(concat).unwrap_or(u32::MAX));
    if !raw_coeffs.is_empty() {
        let deg_max = raw_coeffs.len().saturating_sub(1);
        raw_coeffs
            .iter()
            .enumerate()
            .map(|(idx, &coeff)| {
                let exp = i32::try_from(deg_max.saturating_sub(idx)).unwrap_or(0_i32);
                coeff * step.powi(exp)
            })
            .collect()
    } else if concat > 1 {
        vec![step, 0.0_f64]
    } else {
        Vec::new()
    }
}

fn ensure_export_target_spectrum(
    spectrum_mgr: &mut SpectrumManager,
    io_mgr: &mut IoManager,
    spectrum_name: &str,
    channels: usize,
) -> bool {
    if spectrum_mgr.get_spectrum(spectrum_name).is_none() {
        if let Err(err) = spectrum_mgr.create_spectrum(spectrum_name, channels, None, false) {
            tracing::error!(
                spectrum = %spectrum_name,
                error = %err,
                "Failed to create exported spectrum"
            );
            io_mgr.emit(IoManagerEvent::Error {
                title: "Export Spectrogram Error".into(),
                message: format!("Failed to create spectrum {spectrum_name}: {err}"),
            });
            return false;
        }
    } else if spectrum_mgr
        .get_spectrum(spectrum_name)
        .is_some_and(|spec| spec.channels != channels)
        && let Err(err) = spectrum_mgr.set_spectrum(
            spectrum_name,
            luracs_domain::Spectrum::new(channels, spectrum_name),
        )
    {
        tracing::error!(
            spectrum = %spectrum_name,
            error = %err,
            "Failed to resize existing spectrum during export"
        );
        io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Failed to update spectrum {spectrum_name}: {err}"),
        });
        return false;
    }
    true
}

/// Unix epoch seconds as a time-zone aware instant in the system time zone.
fn epoch_secs_to_zoned(secs: f64) -> Option<jiff::ZonedDateTime> {
    if !secs.is_finite() || secs < 0.0_f64 {
        return None;
    }
    luracs_domain::datetime::from_unix_secs_f64(secs)
}

/// Estimates a continuum baseline for `spectrum`.
///
/// Uses `estimate_adaptive_snip_with_fwhm` when `method == ContinuumMethod::AdaptiveSnip`
/// and the spectrum's instrument has a resolution curve, falling back to
/// `estimate_continuum_baseline` otherwise.
///
/// # Errors
///
/// Returns a [`luracs_numerics::ContinuumError`] if the spectrum has no foreground data
/// or the underlying baseline estimator rejects the inputs/parameters.
pub fn estimate_spectrum_continuum(
    spectrum: &luracs_domain::Spectrum,
    method: luracs_numerics::ContinuumMethod,
    config: &luracs_numerics::ContinuumBaselineConfig,
) -> Result<Vec<f64>, luracs_numerics::ContinuumError> {
    let fg = spectrum
        .foreground
        .as_ref()
        .and_then(|data| data.y_axis.as_slice())
        .unwrap_or(&[]);
    if method == luracs_numerics::ContinuumMethod::AdaptiveSnip
        && let Some(fwhm_ch) = spectrum_fwhm_channels(spectrum)
    {
        return luracs_numerics::estimate_adaptive_snip_with_fwhm(fg, &fwhm_ch, config);
    }
    luracs_numerics::estimate_continuum_baseline(fg, method, config)
}

fn export_spectrogram_to_spectrum(
    ctx: &mut DispatchContext<'_>,
    db_name: &str,
    spectrum_name: &str,
    remark: &str,
    row_range: Option<(usize, usize)>,
) {
    if spectrum_name.trim().is_empty() {
        tracing::warn!(db = %db_name, "Export spectrogram failed: empty spectrum name");
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: "Target spectrum name cannot be empty".into(),
        });
        return;
    }

    let Some(sp) = ctx.spectrogram_mgr.get_spectrogram(db_name) else {
        tracing::warn!(db = %db_name, "Export spectrogram failed: spectrogram not found");
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Spectrogram {db_name:?} is not open"),
        });
        return;
    };

    let channels = sp.spect_channels();
    let Some(summed) = sum_spectrogram_rows(sp, row_range) else {
        tracing::warn!(
            db = %db_name,
            "Export spectrogram failed: no recorded rows available"
        );
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Spectrogram {db_name:?} has no recorded rows to export"),
        });
        return;
    };

    let effective_coeffs = effective_calibration_coeffs(sp);
    let x_axis = ctx
        .spectrogram_mgr
        .energy_axes_buffer
        .get(db_name)
        .filter(|ax| ax.len() == channels)
        .cloned()
        .unwrap_or_else(|| energy_axis_for(sp));
    let device_id = sp.device_id().to_owned();

    let total: f64 = summed.y_axis.iter().sum();
    let avg_cps = (summed.total_dt > 0.0_f64).then(|| total / summed.total_dt);
    let fg_data = luracs_domain::SpectrumData {
        y_axis: summed.y_axis,
        channels,
        total_counts: f64_to_u64_saturating(total.max(0.0_f64).round()),
        live_time: summed.total_dt,
        real_time: Some(summed.total_dt),
        avg_dose_rate: None,
        avg_cps,
        start_date: summed.start_date,
        end_date: summed.end_date,
        spectrum_name: Some(spectrum_name.to_owned()),
        instrument: None,
    };

    if !ensure_export_target_spectrum(ctx.spectrum_mgr, ctx.io_mgr, spectrum_name, channels) {
        return;
    }

    if !apply_exported_spectrum_data(
        ctx,
        spectrum_name,
        remark,
        device_id,
        x_axis,
        effective_coeffs,
        fg_data,
    ) {
        return;
    }

    ctx.roi_mgr.refit_roi(
        &mut ctx.spectrum_mgr.spectrum_registry,
        Some(spectrum_name),
        None,
        ctx.use_chi2,
    );

    persist_exported_spectrum(ctx.spectrum_mgr, ctx.io_mgr, db_name, spectrum_name);
}

fn f64_to_u64_saturating(val: f64) -> u64 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u64;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return u64::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    }
}

fn find_device_calibration_and_id(
    spectrum_mgr: &SpectrumManager,
    device: &str,
) -> (Vec<f64>, String) {
    let spectra = spectrum_mgr.get_spectra_dict();
    let mut keys: Vec<&String> = spectra.keys().collect();
    keys.sort_unstable();
    for key in keys {
        if let Some(spectrum) = spectra.get(key)
            && spectrum.connection.as_deref() == Some(device)
        {
            let calibration = spectrum
                .calibration_coefficients
                .clone()
                .unwrap_or_default();
            let device_id = spectrum
                .instrument
                .as_ref()
                .map_or_else(|| device.to_owned(), |instr| instr.name.clone());
            return (calibration, device_id);
        }
    }
    (Vec::new(), device.to_owned())
}

fn handle_estimate_continuum(
    ctx: &mut DispatchContext<'_>,
    target_spectrum: &str,
    method: luracs_numerics::ContinuumMethod,
    config: &luracs_numerics::ContinuumBaselineConfig,
) {
    let Some(spec) = ctx.spectrum_mgr.get_spectrum(target_spectrum) else {
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Continuum Baseline Error".into(),
            message: format!("Spectrum {target_spectrum:?} not found"),
        });
        return;
    };
    let Some(fg) = spec.foreground.clone() else {
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Continuum Baseline Error".into(),
            message: format!("Spectrum {target_spectrum:?} has no foreground data"),
        });
        return;
    };
    match estimate_spectrum_continuum(spec, method, config) {
        Ok(baseline) => {
            let total: f64 = baseline.iter().sum();
            let avg_cps = (fg.live_time > 0.0_f64).then(|| total / fg.live_time);
            let bg_data = luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_vec(baseline),
                channels: fg.channels,
                total_counts: f64_to_u64_saturating(total.max(0.0_f64).round()),
                live_time: fg.live_time,
                real_time: fg.real_time,
                avg_dose_rate: None,
                avg_cps,
                start_date: fg.start_date,
                end_date: fg.end_date,
                spectrum_name: Some(format!("{target_spectrum} ({method} continuum)")),
                instrument: fg.instrument,
            };
            match ctx
                .spectrum_mgr
                .set_background_spectrum(target_spectrum, bg_data)
            {
                Ok(()) => {
                    if ctx.roi_mgr.spectrum_is_bkg_sub() {
                        ctx.roi_mgr.update_roi(
                            &mut ctx.spectrum_mgr.spectrum_registry,
                            Some(target_spectrum),
                            None,
                            ctx.use_chi2,
                        );
                    }
                    ctx.io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                        "Estimated {method} continuum background for {target_spectrum}"
                    )));
                }
                Err(err) => {
                    ctx.io_mgr.emit(IoManagerEvent::Error {
                        title: "Continuum Baseline Error".into(),
                        message: format!(
                            "Failed to attach {method} continuum to {target_spectrum}: {err}"
                        ),
                    });
                }
            }
        }
        Err(err) => {
            ctx.io_mgr.emit(IoManagerEvent::Error {
                title: "Continuum Baseline Error".into(),
                message: format!(
                    "Failed to estimate {method} continuum for {target_spectrum}: {err}"
                ),
            });
        }
    }
}

fn handle_export_data_library(ctx: &mut DispatchContext<'_>, zip_path: &Path) {
    let appdata = ctx.settings.read_settings().paths.appdata.clone();
    ctx.io_mgr.export_data_library(&appdata, zip_path);
}

fn handle_import_background_file(ctx: &mut DispatchContext<'_>, target_name: &str, path: &Path) {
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

fn handle_import_data_library(ctx: &mut DispatchContext<'_>, zip_path: &Path) {
    let appdata = ctx.settings.read_settings().paths.appdata.clone();
    ctx.io_mgr.import_data_library(zip_path, &appdata);
}

fn handle_import_driver_files(ctx: &DispatchContext<'_>, files: &[PathBuf]) {
    let library = ctx
        .settings
        .read_settings()
        .paths
        .third_party_drivers_library
        .clone();
    ctx.io_mgr.import_driver_files(files, &library);
}

fn handle_import_paths(ctx: &mut DispatchContext<'_>, paths: &[PathBuf]) {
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
        if EventDispatcher::apply_import_outcome(ctx, outcome) {
            had_toast = true;
        }
    }
    if total > 0 && !had_toast {
        ctx.io_mgr.emit(IoManagerEvent::StatusMessage(format!(
            "Imported {total} item(s)"
        )));
    }
}

fn handle_save_rois_to_library(
    ctx: &mut DispatchContext<'_>,
    name: &str,
    owner_spectrum: Option<&str>,
) {
    if name.trim().is_empty() {
        tracing::warn!("Save ROIs to library failed: empty name");
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Save ROIs Error".into(),
            message: "ROI library file name cannot be empty".into(),
        });
        return;
    }
    let rois = collect_reference_rois(ctx.roi_mgr, owner_spectrum);
    let result = ctx
        .io_mgr
        .file_index
        .roi
        .save_file(SaveInput::Rois(Box::new(RoisSaveInput {
            name,
            rois: &rois,
        })));
    report_save_rois_result(ctx.io_mgr, name, rois.len(), result);
}

fn handle_save_spectrum_to_library(ctx: &mut DispatchContext<'_>, name: &str) {
    let Some(mut spec) = ctx.spectrum_mgr.get_spectrum(name).cloned() else {
        tracing::warn!(
            spectrum = %name,
            "Save spectrum to library failed: spectrum not found"
        );
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Save Spectrum Error".into(),
            message: format!("Spectrum {name:?} not found"),
        });
        return;
    };
    name.clone_into(&mut spec.name);
    match ctx
        .io_mgr
        .file_index
        .spectrum
        .save_file(SaveInput::Spectrum(&spec))
    {
        Ok(path) => {
            tracing::info!(
                spectrum = %name,
                path = %path.display(),
                "Saved spectrum to library"
            );
            ctx.io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                "Saved spectrum {name} to library"
            )));
        }
        Err(err) => {
            tracing::warn!(
                spectrum = %name,
                error = %err,
                "Save spectrum to library failed"
            );
            ctx.io_mgr.emit(IoManagerEvent::Error {
                title: "Save Spectrum Error".into(),
                message: format!("Failed to save spectrum {name}: {err}"),
            });
        }
    }
}

fn handle_set_spectrum_background(
    ctx: &mut DispatchContext<'_>,
    target_spectrum: &str,
    background: luracs_domain::SpectrumData,
) {
    match ctx
        .spectrum_mgr
        .set_background_spectrum(target_spectrum, background)
    {
        Ok(()) => {
            if ctx.roi_mgr.spectrum_is_bkg_sub() {
                ctx.roi_mgr.update_roi(
                    &mut ctx.spectrum_mgr.spectrum_registry,
                    Some(target_spectrum),
                    None,
                    ctx.use_chi2,
                );
            }
        }
        Err(err) => {
            tracing::warn!(
                spectrum = %target_spectrum,
                error = %err,
                "set_background_spectrum failed"
            );
            ctx.io_mgr.emit(IoManagerEvent::Error {
                title: "Set Background Error".into(),
                message: format!("Failed to set background for {target_spectrum}: {err}"),
            });
        }
    }
}

fn handle_set_spectrum_instrument(
    ctx: &mut DispatchContext<'_>,
    spectrum_name: &str,
    instrument_key: Option<&str>,
) {
    match instrument_key {
        Some(key) => assign_spectrum_instrument(ctx, spectrum_name, key),
        None => clear_spectrum_instrument(ctx, spectrum_name),
    }
}

fn handle_start_spectrogram(
    ctx: &mut DispatchContext<'_>,
    db_name: &str,
    device: String,
    interval: f64,
    channel_truncation: usize,
) {
    let Some(device_obj) = ctx.run_mgr.get_device(&device) else {
        tracing::warn!(device = %device, "spectrogram start: device not connected");
        return;
    };
    let channels = device_obj.channels;
    let (calibration, device_id) = find_device_calibration_and_id(ctx.spectrum_mgr, &device);

    let (library_dir, config) = spectrogram_config_and_dir(ctx.settings);
    let mode = SpectrogramMode::New {
        save_interval: interval,
        spect_channels: channels,
        device_id,
        calibration_coeff: calibration,
        concat_factor: channel_truncation,
        header_meta: serde_json::json!({"version": 1_i32, "gps_version": 1_i32}),
    };

    match Spectrogram::open(db_name, &library_dir, config, mode) {
        Ok(mut sp) => {
            sp.set_connection_key(device);
            ctx.spectrogram_mgr.add_spectrogram(db_name.to_owned(), sp);
            tracing::info!(name = %db_name, "spectrogram started");
        }
        Err(err) => {
            tracing::error!(name = %db_name, "spectrogram open failed: {err}");
        }
    }
}

fn persist_exported_spectrum(
    spectrum_mgr: &SpectrumManager,
    io_mgr: &mut IoManager,
    db_name: &str,
    spectrum_name: &str,
) {
    let Some(spec) = spectrum_mgr.get_spectrum(spectrum_name) else {
        return;
    };
    match io_mgr
        .file_index
        .spectrum
        .save_file(SaveInput::Spectrum(spec))
    {
        Ok(path) => {
            tracing::info!(
                db = %db_name,
                spectrum = %spectrum_name,
                path = %path.display(),
                "Exported spectrogram to spectrum and saved to library"
            );
            io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                "Exported spectrogram {db_name} to spectrum {spectrum_name}"
            )));
        }
        Err(err) => {
            tracing::warn!(
                spectrum = %spectrum_name,
                error = %err,
                "Exported spectrum created in memory, but library save failed"
            );
            io_mgr.emit(IoManagerEvent::Error {
                title: "Export Spectrogram Error".into(),
                message: format!("Failed to save {spectrum_name} to library: {err}"),
            });
        }
    }
}

/// Remap ROI energy bounds (`old_keV -> channel -> new_keV`) when `spec_name`
/// is recalibrated so existing peaks stay centered inside their ROIs.
///
/// Remaps ROIs explicitly owned by `spec_name` as well as unowned ROIs, while
/// leaving ROIs owned by other spectra untouched.
fn remap_rois_after_calibration(
    roi_mgr: &mut RoiManager,
    spec_name: &str,
    old_x: &[f64],
    new_x: &[f64],
) {
    if old_x.len() != new_x.len() || old_x.len() < 2 {
        return;
    }
    let updates: Vec<(String, (f64, f64))> = roi_mgr
        .registry()
        .iter()
        .filter(|(_, roi)| {
            roi.owner_spectrum.is_none() || roi.owner_spectrum.as_deref() == Some(spec_name)
        })
        .filter_map(|(tag, roi)| {
            let (lo, hi) = roi.roi_bound;
            let new_lo = luracs_numerics::interp(lo, old_x, new_x);
            let new_hi = luracs_numerics::interp(hi, old_x, new_x);
            (new_lo.is_finite() && new_hi.is_finite() && new_lo < new_hi)
                .then(|| (tag.clone(), (new_lo, new_hi)))
        })
        .collect();

    for (tag, bounds) in updates {
        roi_mgr.set_roi_bound_raw(&tag, bounds);
    }
}

fn report_save_rois_result(
    io_mgr: &mut IoManager,
    name: &str,
    count: usize,
    result: crate::core::IoManagerResult<PathBuf>,
) {
    match result {
        Ok(path) => {
            tracing::info!(
                name = %name,
                count,
                path = %path.display(),
                "Saved ROIs to library"
            );
            io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                "Saved {count} ROI(s) to library as {name}"
            )));
        }
        Err(err) => {
            tracing::warn!(name = %name, error = %err, "Save ROIs to library failed");
            io_mgr.emit(IoManagerEvent::Error {
                title: "Save ROIs Error".into(),
                message: format!("Failed to save ROIs {name}: {err}"),
            });
        }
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

fn spectrogram_config_and_dir(settings: &SharedSettings) -> (PathBuf, SpectrogramConfig) {
    let cfg = settings.read_settings();
    (
        cfg.paths.spectrogram_library.clone(),
        SpectrogramConfig {
            deque_length: cfg.spectrogram.history_length,
            map_save_extra_gps_data: cfg.gps.save_extra_gps_data,
            map_save_extra_measurement_time_data: cfg.gps.save_extra_measurement_time_data,
        },
    )
}

/// Computes per-channel FWHM in channels from `spectrum`'s instrument resolution curve
/// (`resolution_fn` + `resolution_params`) and calibrated energy axis, if available.
fn spectrum_fwhm_channels(spectrum: &luracs_domain::Spectrum) -> Option<Vec<f64>> {
    let inst = spectrum.instrument.as_ref()?;
    let sig = inst.generic.resolution_fn?;
    let params = inst.generic.resolution_params.as_deref()?;
    let x_axis = spectrum.x_axis.as_slice()?;
    if x_axis.len() < 2 || !spectrum.calibrated {
        return None;
    }
    let eval_res = luracs_numerics::calibration::physics_models::resolution::lookup(sig);
    let mut fwhm_ch = Vec::with_capacity(x_axis.len());
    for (idx, &x_val) in x_axis.iter().enumerate() {
        let energy = x_val.max(1.0_f64);
        let neighbor = if let Some(&next_x) = x_axis.get(idx.saturating_add(1)) {
            next_x
        } else {
            *x_axis.get(idx.saturating_sub(1))?
        };
        let delta_e = (neighbor - x_val).abs();
        if !delta_e.is_finite() || delta_e <= 1e-9_f64 {
            return None;
        }
        let rel = eval_res(energy, params).ok()?;
        let fwhm_kev = rel * energy;
        if !fwhm_kev.is_finite() || fwhm_kev <= 0.0_f64 {
            return None;
        }
        fwhm_ch.push((fwhm_kev / delta_e).max(0.5_f64));
    }
    Some(fwhm_ch)
}

fn sum_spectrogram_rows(sp: &Spectrogram, row_range: Option<(usize, usize)>) -> Option<SummedRows> {
    let channels = sp.spect_channels();
    let rows: Vec<&ndarray::Array1<f64>> = sp.buffers.spectrum_view_queue.iter().collect();

    if !rows.is_empty() {
        let last_idx = rows.len().saturating_sub(1);
        let (start, end) = match row_range {
            Some((from, to)) => {
                let clamped_from = from.min(last_idx);
                let clamped_to = to.min(last_idx);
                (clamped_from.min(clamped_to), clamped_from.max(clamped_to))
            }
            None => (0, last_idx),
        };

        let slice = rows.get(start..=end)?;
        let mut acc = ndarray::Array1::<f64>::zeros(channels);
        let timedeltas = sp.buffers.timedelta_queue.to_vec();
        let timestamps = sp.buffers.timestamp_queue.to_vec();
        let fallback_dt = sp.save_interval().max(0.0_f64);
        let mut total_dt = 0.0_f64;

        for (offset, row) in slice.iter().enumerate() {
            let idx = start.saturating_add(offset);
            if row.len() == channels {
                acc.zip_mut_with(row, |dst, &src| *dst += src);
            } else {
                for (dst, &src) in acc.iter_mut().zip(row.iter()) {
                    *dst += src;
                }
            }
            let dt = timedeltas
                .get(idx)
                .copied()
                .filter(|&val| val.is_finite() && val > 0.0_f64)
                .unwrap_or(fallback_dt);
            total_dt += dt;
        }

        let first_dt = timedeltas
            .get(start)
            .copied()
            .filter(|&val| val.is_finite() && val > 0.0_f64)
            .unwrap_or(fallback_dt);
        let start_date = timestamps
            .get(start)
            .and_then(|&ts| epoch_secs_to_zoned(ts - first_dt));
        let end_date = timestamps.get(end).and_then(|&ts| epoch_secs_to_zoned(ts));

        Some(SummedRows {
            end_date,
            start_date,
            total_dt,
            y_axis: acc,
        })
    } else if row_range.is_none()
        && let Some(acc) = &sp.buffers.accumulated_spectrum
    {
        Some(SummedRows {
            end_date: None,
            start_date: None,
            total_dt: sp.buffers.duration.max(0.0_f64),
            y_axis: acc.clone(),
        })
    } else {
        None
    }
}

fn sync_scanning_settings_to_run_mgr(settings: &SharedSettings, run_mgr: &mut RunManager) {
    let cfg = settings.read_settings();
    run_mgr.set_poll_config(luracs_clients::PollConfig {
        update_loop_delay: cfg.scanning.update_loop_delay_s,
        spectrum_update_delay: cfg.scanning.spectrum_update_delay_s,
    });
    run_mgr.set_ortec_rbf_dir(trimmed_non_empty_path(
        cfg.scanning.ortec_rbf_dir.as_deref(),
    ));
}

fn trimmed_non_empty_path(raw: Option<&str>) -> Option<PathBuf> {
    raw.map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::events::{
        FileIndexEvent, IndexKind, NewRoi, RoiManagerEvent, RunManagerEvent,
        SpectrogramManagerEvent,
    };
    use crate::core::io_manager::SaveFn;
    use crate::settings::Settings;
    use crate::theme::ColorScheme;
    use luracs_clients::WrappedSpectrumPackage;

    struct TestEnv {
        dir: PathBuf,
        io_mgr: IoManager,
        roi_mgr: RoiManager,
        run_mgr: RunManager,
        settings: SharedSettings,
        sg_mgr: SpectrogramManager,
        spec_mgr: SpectrumManager,
        theme_mgr: ThemeManager,
    }

    #[test]
    fn calibrate_spectrum_remaps_owned_and_unowned_roi_bounds_only() {
        let mut roi_mgr = RoiManager::new();
        let mut r_unowned = NewRoi::new(10.0_f64, 20.0_f64);
        r_unowned.owner_spectrum = None;
        let t_unowned = roi_mgr.add_roi(r_unowned);

        let mut r_s1 = NewRoi::new(30.0_f64, 40.0_f64);
        r_s1.owner_spectrum = Some("s1".into());
        let t_s1 = roi_mgr.add_roi(r_s1);

        let mut r_s2 = NewRoi::new(30.0_f64, 40.0_f64);
        r_s2.owner_spectrum = Some("s2".into());
        let t_s2 = roi_mgr.add_roi(r_s2);

        let old_x: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
        let new_x: Vec<f64> = (0_i32..100_i32)
            .map(|idx| f64::from(idx).mul_add(2.0_f64, 5.0_f64))
            .collect();

        remap_rois_after_calibration(&mut roi_mgr, "s1", &old_x, &new_x);

        assert_eq!(
            roi_mgr.get_roi(&t_unowned).unwrap().roi_bound,
            (25.0_f64, 45.0_f64)
        );
        assert_eq!(
            roi_mgr.get_roi(&t_s1).unwrap().roi_bound,
            (65.0_f64, 85.0_f64)
        );
        assert_eq!(
            roi_mgr.get_roi(&t_s2).unwrap().roi_bound,
            (30.0_f64, 40.0_f64)
        );
    }

    #[test]
    fn dispatcher_propagates_live_scanning_poll_config_to_run_manager() {
        let mut env = make_test_env("poll_cfg");
        let mut dispatcher = EventDispatcher::new();

        {
            let mut cfg = env.settings.write_settings();
            cfg.update(
                Category::Scanning,
                "update_loop_delay_s",
                serde_json::json!(0.25_f64),
            )
            .unwrap();
            cfg.update(
                Category::Scanning,
                "spectrum_update_delay_s",
                serde_json::json!(2.5_f64),
            )
            .unwrap();
        }

        dispatcher.dispatch(
            &mut env.spec_mgr,
            &mut env.roi_mgr,
            &mut env.sg_mgr,
            &mut env.run_mgr,
            &mut env.io_mgr,
            None,
            &env.settings,
        );

        let cfg = env.run_mgr.poll_config_get();
        assert!(
            (cfg.update_loop_delay - 0.25_f64).abs() < 1e-9_f64,
            "expected update_loop_delay 0.25, got {}",
            cfg.update_loop_delay
        );
        assert!(
            (cfg.spectrum_update_delay - 2.5_f64).abs() < 1e-9_f64,
            "expected spectrum_update_delay 2.5, got {}",
            cfg.spectrum_update_delay
        );

        env.run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&env.dir));
    }

    #[test]
    fn estimate_continuum_background_accepts_full_snip_and_adaptive_snip_config() {
        let mut env = make_test_env("snip");
        assert!(
            !env.settings
                .read_settings()
                .temp
                .spectrum_view_show_uncertainty_band
        );
        let mut dispatcher = EventDispatcher::new();

        let ch_count = 128_usize;
        let y_vals: Vec<f64> = (0_u32..128_u32)
            .map(|idx| {
                let x_pos = f64::from(idx);
                500.0_f64.mul_add(
                    (-0.5_f64 * ((x_pos - 64.0_f64) / 3.0_f64).powi(2)).exp(),
                    100.0_f64 * (-x_pos / 80.0_f64).exp(),
                )
            })
            .collect();
        let fg = luracs_domain::SpectrumData {
            y_axis: ndarray::Array1::from_vec(y_vals),
            channels: ch_count,
            total_counts: 10_000,
            live_time: 60.0_f64,
            real_time: Some(60.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        env.spec_mgr
            .create_spectrum("HpgeSpec", ch_count, None, false)
            .unwrap();
        env.spec_mgr
            .set_foreground_spectrum("HpgeSpec", ForegroundInput::Raw(fg))
            .unwrap();

        for method in [
            luracs_numerics::ContinuumMethod::Snip,
            luracs_numerics::ContinuumMethod::AdaptiveSnip,
        ] {
            let config = luracs_numerics::ContinuumBaselineConfig {
                max_half_window: Some(16),
                snip_decreasing: true,
                snip_lls_transform: true,
                adaptive_snip_fwhm_mult: 1.5_f64,
                ..Default::default()
            };
            dispatcher.send_command(AppCommand::EstimateContinuumBackground {
                target_spectrum: "HpgeSpec".into(),
                method,
                config,
            });
            dispatcher.dispatch(
                &mut env.spec_mgr,
                &mut env.roi_mgr,
                &mut env.sg_mgr,
                &mut env.run_mgr,
                &mut env.io_mgr,
                None,
                &env.settings,
            );
            let bg = env
                .spec_mgr
                .get_spectrum("HpgeSpec")
                .unwrap()
                .background
                .as_ref()
                .expect("continuum background must be attached");
            assert_eq!(bg.channels, ch_count);
            assert!(
                bg.y_axis
                    .iter()
                    .all(|val| val.is_finite() && *val >= 0.0_f64)
            );
            let ch64 = *bg.y_axis.get(64).expect("channel 64 present");
            assert!(ch64 < 150.0_f64, "method={method} bg[64]={ch64}");
        }

        let spec = env.spec_mgr.spectrum_registry.get_mut("HpgeSpec").unwrap();
        spec.apply_calibration(vec![2.0_f64, 0.0_f64]);
        let mut inst = luracs_domain::UniqueInstrument::default();
        inst.generic.resolution_fn = Some(luracs_numerics::ResolutionSignature::KOverSqrtE);
        inst.generic.resolution_params = Some(vec![1.25_f64]);
        spec.instrument = Some(std::sync::Arc::new(inst));
        assert!(
            spectrum_fwhm_channels(spec).is_some(),
            "calibrated spectrum with resolution curve must compute per-channel FWHM"
        );
        let with_res = estimate_spectrum_continuum(
            spec,
            luracs_numerics::ContinuumMethod::AdaptiveSnip,
            &luracs_numerics::ContinuumBaselineConfig::default(),
        )
        .unwrap();
        assert_eq!(with_res.len(), ch_count);
        assert!(*with_res.get(64).expect("channel 64 present") < 150.0_f64);

        env.run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&env.dir));
    }

    #[test]
    fn event_dispatcher_commands_and_theme_persistence() {
        let mut env = make_test_env("disp_cmds");
        let mut dispatcher = EventDispatcher::default();

        dispatcher.send_command(AppCommand::RemoveSpectrum {
            name: "test".to_owned(),
        });
        dispatcher.send_commands([AppCommand::CreateSpectrum {
            name: "s1".to_owned(),
            channels: 8,
            connection: None,
            load_calibration: false,
        }]);
        assert_eq!(dispatcher.command_inbox.len(), 2);

        seed_indexed_files(&env.dir, &mut env.io_mgr);
        env.sg_mgr.resize_spectrogram_deque(8);
        drop(env.theme_mgr.set_theme_by_name("light-catppuccin"));

        dispatcher.send_command(AppCommand::CalibrateSpectrum {
            name: "s1".to_owned(),
            coefficients: vec![2.0_f64, 0.0_f64],
        });
        dispatcher.send_command(AppCommand::AddRoi(Box::new(NewRoi::new(2.0_f64, 6.0_f64))));
        let frame_events = dispatcher.dispatch(
            &mut env.spec_mgr,
            &mut env.roi_mgr,
            &mut env.sg_mgr,
            &mut env.run_mgr,
            &mut env.io_mgr,
            Some(&mut env.theme_mgr),
            &env.settings,
        );
        assert!(!frame_events.is_empty());
        assert!(env.spec_mgr.get_spectrum("s1").is_some());
        assert_eq!(env.roi_mgr.registry().len(), 1);

        dispatcher.send_event(ThemeManagerEvent::ThemeChanged {
            name: "light-catppuccin".into(),
        });
        dispatcher.send_command(AppCommand::UpdateForeground {
            name: "s1".into(),
            package: WrappedSpectrumPackage {
                y_axis: ndarray::Array1::from_vec(vec![1.0_f64; 8]),
                live_time: 2.0_f64,
                real_time: Some(2.0_f64),
                calib_coeff: None,
                timestamp: 1.0_f64,
            },
        });
        dispatcher.send_command(AppCommand::RemoveRoi {
            tag: "ROI_0".into(),
        });
        dispatcher.send_command(AppCommand::RemoveSpectrum { name: "s1".into() });
        dispatcher.dispatch(
            &mut env.spec_mgr,
            &mut env.roi_mgr,
            &mut env.sg_mgr,
            &mut env.run_mgr,
            &mut env.io_mgr,
            None,
            &env.settings,
        );
        assert!(env.spec_mgr.get_spectrum("s1").is_none());

        let direct_tag = env.roi_mgr.add_roi(NewRoi::new(1.0_f64, 3.0_f64));
        let direct_events = dispatcher.dispatch(
            &mut env.spec_mgr,
            &mut env.roi_mgr,
            &mut env.sg_mgr,
            &mut env.run_mgr,
            &mut env.io_mgr,
            Some(&mut env.theme_mgr),
            &env.settings,
        );
        assert!(direct_events.iter().any(|ev| matches!(
            ev,
            AppEvent::Roi(RoiManagerEvent::Created { tag }) if tag == &direct_tag
        )));

        env.run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&env.dir));
    }

    #[test]
    fn event_dispatcher_set_theme_and_direct_dispatch() {
        let mut env = make_test_env("disp_theme");
        let mut dispatcher = EventDispatcher::default();

        dispatcher.send_command(AppCommand::SetTheme {
            name: "catppuccin-mocha".into(),
        });
        dispatcher.dispatch(
            &mut env.spec_mgr,
            &mut env.roi_mgr,
            &mut env.sg_mgr,
            &mut env.run_mgr,
            &mut env.io_mgr,
            Some(&mut env.theme_mgr),
            &env.settings,
        );
        assert_eq!(env.settings.read_settings().theme.name, "catppuccin-mocha");

        let cmd_events = dispatcher.dispatch_with_commands(
            &mut env.spec_mgr,
            &mut env.roi_mgr,
            &mut env.sg_mgr,
            &mut env.run_mgr,
            &mut env.io_mgr,
            Some(&mut env.theme_mgr),
            &env.settings,
            [AppCommand::AddRoi(Box::new(NewRoi::new(4.0_f64, 5.0_f64)))],
        );
        assert!(
            cmd_events
                .iter()
                .any(|ev| matches!(ev, AppEvent::Roi(RoiManagerEvent::Created { .. })))
        );

        env.run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&env.dir));
    }

    #[test]
    fn event_from_conversions_cover_all_variants() {
        drop(AppEvent::from(RunManagerEvent::DeviceRemoved {
            name: "d".into(),
        }));
        drop(AppEvent::from(SpectrumManagerEvent::SpectrumRemoved(
            "s".into(),
        )));
        drop(AppEvent::from(RoiManagerEvent::Deleted { tag: "t".into() }));
        drop(AppEvent::from(SpectrogramManagerEvent::RoiCountsUpdated {
            logger_name: "l".into(),
            counts: std::sync::Arc::new(std::collections::HashMap::new()),
        }));
        drop(AppEvent::from(FileIndexEvent::IndexUpdated {
            which: IndexKind::Spectrum,
        }));
    }

    #[test]
    fn import_outcome_spectrum_as_background_attaches_to_target_spectrum() {
        let mut env = make_test_env("disp_bkg");

        env.spec_mgr
            .create_spectrum("ActiveSpec", 4, None, false)
            .unwrap();
        let parsed = luracs_io::ParsedData {
            name: "ImportedBkg".into(),
            foreground: Some(luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_vec(vec![3.0_f64, 4.0_f64, 5.0_f64, 6.0_f64]),
                channels: 4,
                total_counts: 18,
                live_time: 2.0_f64,
                real_time: Some(2.0_f64),
                avg_dose_rate: None,
                avg_cps: Some(9.0_f64),
                start_date: None,
                end_date: None,
                spectrum_name: Some("ImportedBkg".into()),
                instrument: None,
            }),
            background: None,
            calibration: None,
            peaks: Vec::new(),
            peak_data: Vec::new(),
            instrument: None,
            remark: None,
            instrument_model: None,
            instrument_id: None,
            instrument_class_code: None,
        };

        let mut ctx = DispatchContext {
            io_mgr: &mut env.io_mgr,
            roi_mgr: &mut env.roi_mgr,
            run_mgr: &mut env.run_mgr,
            settings: &env.settings,
            spectrogram_mgr: &mut env.sg_mgr,
            spectrum_mgr: &mut env.spec_mgr,
            theme_mgr: None,
            use_chi2: false,
        };
        EventDispatcher::apply_import_outcome(
            &mut ctx,
            ImportOutcome::SpectrumAsBackground(parsed),
        );

        let attached = ctx
            .spectrum_mgr
            .get_spectrum("ActiveSpec")
            .unwrap()
            .background
            .as_ref()
            .expect("ActiveSpec should receive imported background");
        assert_eq!(
            attached.y_axis.as_slice().unwrap(),
            &[3.0_f64, 4.0_f64, 5.0_f64, 6.0_f64]
        );

        let bad_parsed = luracs_io::ParsedData {
            name: "BadBkg".into(),
            foreground: Some(luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::zeros(16),
                channels: 16,
                total_counts: 0,
                live_time: 1.0_f64,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            }),
            background: None,
            calibration: None,
            peaks: Vec::new(),
            peak_data: Vec::new(),
            instrument: None,
            remark: None,
            instrument_model: None,
            instrument_id: None,
            instrument_class_code: None,
        };
        assert!(EventDispatcher::apply_import_outcome(
            &mut ctx,
            ImportOutcome::SpectrumAsBackground(bad_parsed),
        ));
        assert!(
            ctx.io_mgr
                .drain_events()
                .iter()
                .any(|ev| matches!(ev, IoManagerEvent::Error { .. }))
        );

        env.run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&env.dir));
    }

    fn make_test_env(tag: &str) -> TestEnv {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_disp_{tag}_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = crate::settings::Paths::with_overrides(
            crate::settings::PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = std::sync::Arc::new(std::sync::RwLock::new(
            Settings::builder()
                .headless(true)
                .paths(paths)
                .load_from_disk(false)
                .build()
                .unwrap(),
        ));
        let spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let roi_mgr = RoiManager::new();
        let sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let io_mgr = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let run_mgr = RunManager::from_settings(&settings.read_settings()).unwrap();
        let theme_mgr = ThemeManager::new(&dir, Some("dark-catppuccin"));

        TestEnv {
            dir,
            io_mgr,
            roi_mgr,
            run_mgr,
            settings,
            sg_mgr,
            spec_mgr,
            theme_mgr,
        }
    }

    fn seed_indexed_files(dir: &Path, io_mgr: &mut IoManager) {
        let ui_dir = dir.join("unique_instrument_library");
        let sp_dir = dir.join("spectrum_library");
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::create_dir_all(&sp_dir).unwrap();
        let mut tmp_spec = luracs_domain::Spectrum::new(4, "IdxSpec");
        tmp_spec.set_foreground(
            luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_vec(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64]),
                channels: 4,
                total_counts: 10,
                live_time: 1.0_f64,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        let mut unique = luracs_domain::UniqueInstrument::from_template(
            "IdxDet",
            &luracs_domain::GenericInstrument::default(),
        );
        unique.name = "IdxDet".to_owned();
        tmp_spec.set_instrument(unique);
        luracs_io::N42Writer::new(
            &tmp_spec,
            ui_dir.join("IdxDet"),
            luracs_io::WriteOptions {
                export_spectrum: false,
                export_rois: false,
                export_instrument: true,
                comment: None,
            },
        )
        .unwrap()
        .write_out()
        .unwrap();
        luracs_io::N42Writer::new(
            &tmp_spec,
            sp_dir.join("IdxSpec"),
            luracs_io::WriteOptions::default(),
        )
        .unwrap()
        .write_out()
        .unwrap();
        io_mgr.file_index.run_index_all();
    }
}
