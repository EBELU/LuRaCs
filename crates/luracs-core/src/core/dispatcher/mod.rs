//! Central single-pass command and event dispatcher across domain managers.
//!
//! Each frame drains queued [`AppCommand`]s onto target managers, collects
//! pending [`AppEvent`]s, fans them out once in deterministic manager order,
//! and defers any follow-up events to the next cycle to prevent in-frame cascades.

mod import;
mod spectrogram_ops;
mod spectrum_ops;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::path::PathBuf;

use crate::core::events::{AppCommand, AppEvent, SpectrumManagerEvent};
use crate::core::io_manager::IoManager;
use crate::core::roi_manager::RoiManager;
use crate::core::run_manager::RunManager;
use crate::core::spectrogram_manager::SpectrogramManager;
use crate::core::spectrum_manager::SpectrumManager;
use crate::settings::{Category, SettingsEvent, SharedSettings, SharedSettingsExt as _};
use crate::theme::{ThemeManager, ThemeManagerEvent};

use self::import::{
    handle_export_data_library, handle_import_data_library, handle_import_driver_files,
    handle_import_paths,
};
use self::spectrogram_ops::{export_spectrogram_to_spectrum, handle_start_spectrogram};

pub use spectrum_ops::estimate_spectrum_continuum;

pub(super) struct DispatchContext<'ctx> {
    pub(super) io_mgr: &'ctx mut IoManager,
    pub(super) roi_mgr: &'ctx mut RoiManager,
    pub(super) run_mgr: &'ctx mut RunManager,
    pub(super) settings: &'ctx SharedSettings,
    pub(super) spectrogram_mgr: &'ctx mut SpectrogramManager,
    pub(super) spectrum_mgr: &'ctx mut SpectrumManager,
    pub(super) theme_mgr: Option<&'ctx mut ThemeManager>,
    pub(super) use_chi2: bool,
}

/// Central dispatcher routing commands to managers and events between managers
/// and the GUI/Headless runner.
#[derive(Debug)]
pub struct EventDispatcher {
    command_inbox: VecDeque<AppCommand>,
    event_inbox: VecDeque<AppEvent>,
}

impl Default for EventDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl EventDispatcher {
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
                spectrum_ops::remap_rois_after_calibration(ctx.roi_mgr, &spec_name, &old_x, &new_x);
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
            spectrum_ops::attach_library_instrument_to_created_spectrum(
                ctx,
                name,
                load_calibration,
            );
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
        ctx.roi_mgr
            .poll_background_fits(&mut ctx.spectrum_mgr.spectrum_registry, ctx.use_chi2);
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
            AppCommand::ExportDataLibrary { zip_path } => handle_export_data_library(ctx, &zip_path),
            AppCommand::ImportDataLibrary { zip_path } => handle_import_data_library(ctx, &zip_path),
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
            spectrum_ops::handle_set_spectrum_instrument(
                ctx,
                &spectrum_name,
                instrument_key.as_deref(),
            );
            None
        } else if let AppCommand::ImportSpectrumBackgroundFile { target_name, path } = cmd {
            import::handle_import_background_file(ctx, &target_name, &path);
            None
        } else if let AppCommand::SaveSpectrumToLibrary { name } = cmd {
            spectrum_ops::handle_save_spectrum_to_library(ctx, &name);
            None
        } else if let AppCommand::SaveRoisToLibrary {
            name,
            owner_spectrum,
        } = cmd
        {
            spectrum_ops::handle_save_rois_to_library(ctx, &name, owner_spectrum.as_deref());
            None
        } else if let AppCommand::SetSpectrumBackground {
            target_spectrum,
            background,
        } = cmd
        {
            spectrum_ops::handle_set_spectrum_background(ctx, &target_spectrum, background);
            None
        } else if let AppCommand::EstimateContinuumBackground {
            target_spectrum,
            method,
            config,
        } = cmd
        {
            spectrum_ops::handle_estimate_continuum(ctx, &target_spectrum, method, &config);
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

pub(super) fn f64_to_u64_saturating(val: f64) -> u64 {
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
