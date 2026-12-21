//! Central single-pass command and event dispatcher across domain managers.
//!
//! Each frame drains queued [`AppCommand`]s onto target managers, collects
//! pending [`AppEvent`]s, fans them out once in deterministic manager order,
//! and defers any follow-up events to the next cycle to prevent in-frame cascades.

use std::collections::VecDeque;

use crate::core::events::{
    AppCommand, AppEvent, ImportOptions, IoManagerEvent, SpectrumImportBundle, SpectrumManagerEvent,
};
use crate::core::instrument_library::Instrument;
use crate::core::io_manager::{ImportFilter, ImportOutcome, IoManager, SaveInput};
use crate::core::roi_manager::RoiManager;
use crate::core::run_manager::RunManager;
use crate::core::spectrogram_manager::{SpectrogramManager, energy_axis_for};
use crate::core::spectrum_manager::{ForegroundInput, SpectrumManager};
use crate::settings::{Category, SettingsEvent, SharedSettings, SharedSettingsExt};
use crate::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
use crate::theme::{ThemeManager, ThemeManagerEvent};
use luracs_io::InstrumentData;

/// Computes per-channel FWHM in channels from `spectrum`'s instrument resolution curve
/// (`resolution_fn` + `resolution_params`) and calibrated energy axis, if available.
fn spectrum_fwhm_channels(spectrum: &luracs_domain::Spectrum) -> Option<Vec<f64>> {
    let inst = spectrum.instrument.as_ref()?;
    let sig = inst.generic.resolution_fn?;
    let params = inst.generic.resolution_params.as_deref()?;
    let x = spectrum.x_axis.as_slice()?;
    if x.len() < 2 || !spectrum.calibrated {
        return None;
    }
    let eval_res = luracs_numerics::calibration::physics_models::resolution::lookup(sig);
    let mut fwhm_ch = Vec::with_capacity(x.len());
    for i in 0..x.len() {
        let e = x[i].max(1.0);
        let de = if i + 1 < x.len() {
            (x[i + 1] - x[i]).abs()
        } else {
            (x[i] - x[i - 1]).abs()
        };
        if !de.is_finite() || de <= 1e-9 {
            return None;
        }
        let rel = eval_res(e, params).ok()?;
        let fwhm_kev = rel * e;
        if !fwhm_kev.is_finite() || fwhm_kev <= 0.0 {
            return None;
        }
        fwhm_ch.push((fwhm_kev / de).max(0.5));
    }
    Some(fwhm_ch)
}

/// Estimates a continuum baseline for `spectrum`, using `estimate_adaptive_snip_with_fwhm`
/// when `method == ContinuumMethod::AdaptiveSnip` and the spectrum's instrument has a
/// resolution curve, falling back to `estimate_continuum_baseline` otherwise.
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
        .and_then(|s| s.y_axis.as_slice())
        .unwrap_or(&[]);
    if method == luracs_numerics::ContinuumMethod::AdaptiveSnip
        && let Some(fwhm_ch) = spectrum_fwhm_channels(spectrum)
    {
        return luracs_numerics::estimate_adaptive_snip_with_fwhm(fg, &fwhm_ch, config);
    }
    luracs_numerics::estimate_continuum_baseline(fg, method, config)
}

/// Central dispatcher routing commands to managers and events between managers
/// and the GUI/Headless runner.
pub struct EventDispatcher {
    command_inbox: VecDeque<AppCommand>,
    event_inbox: VecDeque<AppEvent>,
}

/// Unix epoch seconds as a time-zone aware instant in the system time zone.
fn epoch_secs_to_zoned(secs: f64) -> Option<jiff::ZonedDateTime> {
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    luracs_domain::datetime::from_unix_secs_f64(secs)
}

#[expect(
    clippy::too_many_arguments,
    reason = "spectrogram export coordinates spectrogram, spectrum, ROI, and I/O managers"
)]
fn export_spectrogram_to_spectrum(
    db_name: &str,
    spectrum_name: &str,
    remark: &str,
    row_range: Option<(usize, usize)>,
    spectrogram_mgr: &SpectrogramManager,
    spectrum_mgr: &mut SpectrumManager,
    roi_mgr: &mut RoiManager,
    io_mgr: &mut IoManager,
    use_chi2: bool,
) {
    if spectrum_name.trim().is_empty() {
        tracing::warn!(db = %db_name, "Export spectrogram failed: empty spectrum name");
        io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: "Target spectrum name cannot be empty".into(),
        });
        return;
    }

    let Some(sp) = spectrogram_mgr.get_spectrogram(db_name) else {
        tracing::warn!(db = %db_name, "Export spectrogram failed: spectrogram not found");
        io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Spectrogram {db_name:?} is not open"),
        });
        return;
    };

    let channels = sp.spect_channels();
    let rows: Vec<&ndarray::Array1<f64>> = sp.buffers.spectrum_view_queue.iter().collect();

    let (y_axis, summed_time, start_date, end_date) = if !rows.is_empty() {
        let n_rows = rows.len();
        let (start, end) = match row_range {
            Some((a, b)) => {
                let ca = a.min(n_rows - 1);
                let cb = b.min(n_rows - 1);
                (ca.min(cb), ca.max(cb))
            }
            None => (0, n_rows - 1),
        };

        let mut acc = ndarray::Array1::<f64>::zeros(channels);
        let timedeltas = sp.buffers.timedelta_queue.to_vec();
        let timestamps = sp.buffers.timestamp_queue.to_vec();
        let fallback_dt = sp.save_interval().max(0.0);
        let mut total_dt = 0.0_f64;

        for (offset, row) in rows[start..=end].iter().enumerate() {
            let idx = start + offset;
            if row.len() == channels {
                acc += *row;
            } else {
                for (dst, &src) in acc.iter_mut().zip(row.iter()) {
                    *dst += src;
                }
            }
            let dt = timedeltas
                .get(idx)
                .copied()
                .filter(|&d| d.is_finite() && d > 0.0)
                .unwrap_or(fallback_dt);
            total_dt += dt;
        }

        let first_dt = timedeltas
            .get(start)
            .copied()
            .filter(|&d| d.is_finite() && d > 0.0)
            .unwrap_or(fallback_dt);
        let start_dt = timestamps
            .get(start)
            .and_then(|&ts| epoch_secs_to_zoned(ts - first_dt));
        let end_dt = timestamps.get(end).and_then(|&ts| epoch_secs_to_zoned(ts));

        (acc, total_dt, start_dt, end_dt)
    } else if row_range.is_none()
        && let Some(acc) = &sp.buffers.accumulated_spectrum
    {
        let total_dt = sp.buffers.duration.max(0.0);
        (acc.clone(), total_dt, None, None)
    } else {
        tracing::warn!(
            db = %db_name,
            "Export spectrogram failed: no recorded rows available"
        );
        io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Spectrogram {db_name:?} has no recorded rows to export"),
        });
        return;
    };

    let raw_coeffs = sp.calibration_coeff();
    let concat = sp.concat_factor().max(1);
    let step = concat as f64;
    let effective_coeffs: Vec<f64> = if !raw_coeffs.is_empty() {
        let deg_max = raw_coeffs.len() - 1;
        raw_coeffs
            .iter()
            .enumerate()
            .map(|(idx, &c)| {
                let exp = i32::try_from(deg_max - idx).unwrap_or(0);
                c * step.powi(exp)
            })
            .collect()
    } else if concat > 1 {
        vec![step, 0.0]
    } else {
        Vec::new()
    };

    let x_axis = spectrogram_mgr
        .energy_axes_buffer
        .get(db_name)
        .filter(|ax| ax.len() == channels)
        .cloned()
        .unwrap_or_else(|| energy_axis_for(sp));
    let device_id = sp.device_id().to_string();

    let total: f64 = y_axis.iter().sum();
    let avg_cps = (summed_time > 0.0).then(|| total / summed_time);
    let fg_data = luracs_domain::SpectrumData {
        y_axis,
        channels,
        total_counts: total.max(0.0).round() as u64,
        live_time: summed_time,
        real_time: Some(summed_time),
        avg_dose_rate: None,
        avg_cps,
        start_date,
        end_date,
        spectrum_name: Some(spectrum_name.to_string()),
        instrument: None,
    };

    if spectrum_mgr.get_spectrum(spectrum_name).is_none() {
        if let Err(e) = spectrum_mgr.create_spectrum(spectrum_name, channels, None, false) {
            tracing::error!(
                spectrum = %spectrum_name,
                error = %e,
                "Failed to create exported spectrum"
            );
            io_mgr.emit(IoManagerEvent::Error {
                title: "Export Spectrogram Error".into(),
                message: format!("Failed to create spectrum {spectrum_name}: {e}"),
            });
            return;
        }
    } else if spectrum_mgr
        .get_spectrum(spectrum_name)
        .is_some_and(|s| s.channels != channels)
        && let Err(e) = spectrum_mgr.set_spectrum(
            spectrum_name,
            luracs_domain::Spectrum::new(channels, spectrum_name),
        )
    {
        tracing::error!(
            spectrum = %spectrum_name,
            error = %e,
            "Failed to resize existing spectrum during export"
        );
        io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Failed to update spectrum {spectrum_name}: {e}"),
        });
        return;
    }

    if let Err(e) =
        spectrum_mgr.set_foreground_spectrum(spectrum_name, ForegroundInput::Raw(fg_data))
    {
        tracing::error!(
            spectrum = %spectrum_name,
            error = %e,
            "Failed to set foreground on exported spectrum"
        );
        io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Failed to set foreground on {spectrum_name}: {e}"),
        });
        return;
    }

    if !effective_coeffs.is_empty()
        && let Err(e) = spectrum_mgr.calibrate_spectrum(spectrum_name, effective_coeffs)
    {
        tracing::warn!(
            spectrum = %spectrum_name,
            error = %e,
            "Failed to calibrate exported spectrum"
        );
    }

    if let Some(spec) = spectrum_mgr.spectrum_registry.get_mut(spectrum_name) {
        spec.x_axis = x_axis;
        spec.remark = remark.to_string();
        if spec.instrument_id.is_none() && !device_id.is_empty() {
            spec.instrument_id = Some(device_id);
        }
    }

    roi_mgr.refit_roi(
        &mut spectrum_mgr.spectrum_registry,
        Some(spectrum_name),
        None,
        use_chi2,
    );

    if let Some(spec) = spectrum_mgr.get_spectrum(spectrum_name) {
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
            Err(e) => {
                tracing::warn!(
                    spectrum = %spectrum_name,
                    error = %e,
                    "Exported spectrum created in memory, but library save failed"
                );
                io_mgr.emit(IoManagerEvent::Error {
                    title: "Export Spectrogram Error".into(),
                    message: format!("Failed to save {spectrum_name} to library: {e}"),
                });
            }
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
            if new_lo.is_finite() && new_hi.is_finite() && new_lo < new_hi {
                Some((tag.clone(), (new_lo, new_hi)))
            } else {
                None
            }
        })
        .collect();

    for (tag, bounds) in updates {
        roi_mgr.set_roi_bound_raw(&tag, bounds);
    }
}

fn select_background_target(
    spectrum_mgr: &SpectrumManager,
    preferred_name: &str,
    channels: usize,
) -> Option<String> {
    if spectrum_mgr
        .get_spectrum(preferred_name)
        .is_some_and(|s| s.channels == channels)
    {
        return Some(preferred_name.to_string());
    }
    let mut candidates: Vec<(&String, bool)> = spectrum_mgr
        .get_spectra_dict()
        .iter()
        .filter(|(_, s)| s.channels == channels)
        .map(|(k, s)| (k, s.show_in_plot))
        .collect();
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    candidates.first().map(|(name, _)| (*name).clone())
}

impl EventDispatcher {
    fn apply_import_outcome(
        outcome: ImportOutcome,
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        io_mgr: &mut IoManager,
        settings: &SharedSettings,
        use_chi2: bool,
    ) -> bool {
        let mut had_toast = false;
        match outcome {
            ImportOutcome::Spectrum(bundle) => {
                if let Err(e) = spectrum_mgr.import_spectrum(
                    bundle.into(),
                    ImportOptions {
                        external_import: true,
                        ..Default::default()
                    },
                ) {
                    tracing::error!("Spectrum import failed: {e}");
                    io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                        "Spectrum import failed: {e}"
                    )));
                    had_toast = true;
                }
            }
            ImportOutcome::Spectrogram(name) => {
                let (library_dir, config) = {
                    let s = settings.read_settings();
                    (
                        s.paths.spectrogram_library.clone(),
                        SpectrogramConfig {
                            deque_length: s.spectrogram.history_length,
                            map_save_extra_gps_data: s.gps.save_extra_gps_data,
                            map_save_extra_measurement_time_data: s
                                .gps
                                .save_extra_measurement_time_data,
                        },
                    )
                };
                match Spectrogram::open(&name, &library_dir, config, SpectrogramMode::Resume) {
                    Ok(sp) => {
                        spectrogram_mgr.add_spectrogram(name, sp);
                    }
                    Err(e) => {
                        tracing::error!(
                            name = %name,
                            "Spectrogram::open(Resume) failed: {e}"
                        );
                        io_mgr.emit(IoManagerEvent::Error {
                            title: "Import failed".into(),
                            message: format!("Could not open {name}: {e}"),
                        });
                    }
                }
            }
            ImportOutcome::Rois(rois) => {
                roi_mgr.load_rois(&rois);
                tracing::info!(count = rois.len(), "Imported ROIs");
            }
            ImportOutcome::Instrument(inst) => {
                if let InstrumentData::Unique(u) = inst
                    && let Err(e) = io_mgr
                        .unique_instrument_library
                        .add_instrument(Instrument::Unique(u))
                {
                    tracing::error!("Instrument import failed: {e}");
                }
            }
            ImportOutcome::SpectrumAsBackground(parsed) => {
                let bundle: SpectrumImportBundle = parsed.into();
                let Some(fg) = &bundle.foreground else {
                    tracing::warn!(
                        name = %bundle.name,
                        "Skipping background import: no foreground data"
                    );
                    return false;
                };
                let Some(target_name) =
                    select_background_target(spectrum_mgr, &bundle.name, fg.channels)
                else {
                    tracing::warn!(
                        name = %bundle.name,
                        channels = fg.channels,
                        "No compatible target spectrum found for background import"
                    );
                    io_mgr.emit(IoManagerEvent::Error {
                        title: "Background Import Error".into(),
                        message: format!(
                            "No spectrum with {} channels available to attach background {}",
                            fg.channels, bundle.name
                        ),
                    });
                    return true;
                };
                match spectrum_mgr.import_spectrum_as_background(&target_name, bundle) {
                    Ok(()) => {
                        if roi_mgr.spectrum_is_bkg_sub() {
                            roi_mgr.update_roi(
                                &mut spectrum_mgr.spectrum_registry,
                                Some(&target_name),
                                None,
                                use_chi2,
                            );
                        }
                    }
                    Err(e) => {
                        tracing::error!(
                            spectrum = %target_name,
                            error = %e,
                            "Background import failed"
                        );
                        io_mgr.emit(IoManagerEvent::Error {
                            title: "Background Import Error".into(),
                            message: format!("Failed to attach background to {target_name}: {e}"),
                        });
                        had_toast = true;
                    }
                }
            }
        }
        had_toast
    }
    fn collect_manager_events(
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        io_mgr: &mut IoManager,
        theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
    ) -> Vec<AppEvent> {
        let mut collected = Vec::new();
        for ev in io_mgr.file_index.drain_events() {
            collected.push(AppEvent::FileIndex(ev));
        }
        for ev in io_mgr.drain_events() {
            collected.push(AppEvent::Io(ev));
        }
        for ev in spectrum_mgr.drain_events() {
            collected.push(AppEvent::Spectrum(ev));
        }
        for ev in roi_mgr.drain_events() {
            collected.push(AppEvent::Roi(ev));
        }
        for ev in spectrogram_mgr.drain_events() {
            collected.push(AppEvent::Spectrogram(Box::new(ev)));
        }
        for ev in io_mgr.unique_instrument_library.drain_events() {
            collected.push(AppEvent::Instrument(Box::new(ev)));
        }
        for ev in io_mgr.generic_instrument_library.drain_events() {
            collected.push(AppEvent::Instrument(Box::new(ev)));
        }
        for ev in spectrum_mgr.nuclide_library.drain_events() {
            collected.push(AppEvent::Nuclide(ev));
        }
        let settings_events = settings.write_settings().drain_events();
        for ev in settings_events {
            collected.push(AppEvent::Settings(ev));
        }
        if let Some(tm) = theme_mgr {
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
    /// Runs a single-frame dispatch cycle with incoming [`AppCommand`]s.
    ///
    /// Executes queued and incoming commands, collects pending events from background
    /// services and manager outboxes, fans out this frame's batch once across listeners,
    /// and queues any follow-up events for the next frame.
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinator dispatches across all top-level managers"
    )]
    pub fn dispatch_with_commands(
        &mut self,
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &mut RunManager,
        io_mgr: &mut IoManager,
        mut theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
        commands: impl IntoIterator<Item = AppCommand>,
    ) -> Vec<AppEvent> {
        // INVARIANT: Drop the `settings` read guard before command/event dispatch because
        // downstream handlers (`collect_manager_events`, `ThemeChanged`, `ImportPaths`) acquire
        // `settings.write_settings()`.
        let (mut use_chi2, max_iter, tolerance, integrate_bins, load_calibration, ortec_rbf_dir) = {
            let s = settings.read_settings();
            (
                s.optimizer.use_chi2_weight,
                s.optimizer.max_iter,
                s.optimizer.tolerance,
                s.optimizer.integrate_bins,
                s.importing.load_calibration,
                s.scanning
                    .ortec_rbf_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(std::path::PathBuf::from),
            )
        };
        roi_mgr.set_optimizer_settings(max_iter, tolerance);
        roi_mgr.set_optimizer_integrate_bins(integrate_bins);
        run_mgr.set_ortec_rbf_dir(ortec_rbf_dir);

        // 1. Execute imperative commands on their target managers.
        self.command_inbox.extend(commands);
        let cmd_batch: Vec<AppCommand> = self.command_inbox.drain(..).collect();
        for cmd in cmd_batch {
            tracing::trace!(target: "luracs::commands", command = ?cmd, "executing command");
            let pre_cal_x_axis = if let AppCommand::CalibrateSpectrum { name, .. } = &cmd {
                spectrum_mgr
                    .get_spectrum(name)
                    .map(|s| (name.clone(), s.x_axis.to_vec()))
            } else {
                None
            };
            io_mgr.handle_command(&cmd);
            spectrum_mgr.handle_command(&cmd, load_calibration);
            if let Some((spec_name, old_x)) = pre_cal_x_axis
                && let Some(new_x) = spectrum_mgr
                    .get_spectrum(&spec_name)
                    .map(|s| s.x_axis.to_vec())
            {
                remap_rois_after_calibration(roi_mgr, &spec_name, &old_x, &new_x);
            }
            roi_mgr.handle_command(&cmd, &mut spectrum_mgr.spectrum_registry, use_chi2);
            spectrogram_mgr.handle_command(&cmd);
            run_mgr.handle_command(&cmd);
            if let AppCommand::SetTheme { name } = &cmd
                && let Some(tm) = theme_mgr.as_deref_mut()
                && let Err(e) = tm.set_theme_by_name(name)
            {
                tracing::warn!(theme = %name, "set_theme_by_name failed: {e}");
            }
            Self::handle_coordinated_command(
                cmd,
                spectrum_mgr,
                roi_mgr,
                spectrogram_mgr,
                run_mgr,
                io_mgr,
                settings,
                use_chi2,
            );
        }

        // 2. Ingest asynchronous events from background sources and manager outboxes.
        self.event_inbox
            .extend(run_mgr.poll().into_iter().map(AppEvent::Run));
        self.event_inbox.extend(Self::collect_manager_events(
            spectrum_mgr,
            roi_mgr,
            spectrogram_mgr,
            io_mgr,
            theme_mgr.as_deref_mut(),
            settings,
        ));

        if self.event_inbox.is_empty() {
            return Vec::new();
        }

        // INVARIANT: Single-pass fan-out order (`io_mgr` -> `spectrum_mgr` -> instrument attach
        // -> `roi_mgr` -> `spectrogram_mgr` -> `run_mgr` poll config -> theme persistence).
        // Any follow-up events emitted during this pass are buffered for the next frame so
        // dispatch terminates in O(batch) without recursive cascades.
        let current_batch: Vec<AppEvent> = self.event_inbox.drain(..).collect();

        for ev in &current_batch {
            tracing::trace!(target: "luracs::events", event = ?ev, "dispatching event");

            // IO manager handles file-index instrument additions and discovered instruments
            io_mgr.handle_event(ev);

            // Spectrum manager ingests device / spectrum command events
            spectrum_mgr.handle_event(ev, load_calibration);

            // Attach matching library instrument when a new device spectrum is created
            if let AppEvent::Spectrum(SpectrumManagerEvent::SpectrumCreated(name)) = ev
                && let Some(dev) = spectrum_mgr
                    .get_spectrum(name)
                    .filter(|s| s.instrument.is_none())
                    .and_then(|s| s.connection.clone())
                && let Some(u) = io_mgr
                    .unique_instrument_library
                    .get_instrument_by_name(&dev)
                    .and_then(|i| i.as_unique())
                    .cloned()
            {
                let coeffs = if load_calibration {
                    u.calibration_coefficients.clone()
                } else {
                    None
                };
                if let Err(e) = spectrum_mgr.set_spectrum_instrument(name, u) {
                    tracing::warn!(spectrum = %name, error = %e, "Failed to attach library instrument to spectrum");
                }
                if let Some(c) = coeffs
                    && let Err(e) = spectrum_mgr.calibrate_spectrum(name, c)
                {
                    tracing::warn!(spectrum = %name, error = %e, "Failed to apply instrument calibration to spectrum");
                }
            }

            if let AppEvent::Settings(SettingsEvent::SettingChanged(change)) = ev
                && change.category == Category::Optimizer
            {
                let s = settings.read_settings();
                use_chi2 = s.optimizer.use_chi2_weight;
                roi_mgr.set_optimizer_settings(s.optimizer.max_iter, s.optimizer.tolerance);
                roi_mgr.set_optimizer_integrate_bins(s.optimizer.integrate_bins);
            }

            // ROI manager ingests ROI commands and spectrum lifecycle events
            roi_mgr.handle_event(ev, &mut spectrum_mgr.spectrum_registry, use_chi2);

            // Spectrogram manager ingests device/GPS updates
            spectrogram_mgr.handle_event(ev);

            // Propagate live Scanning settings changes to RunManager's PollConfig & ORTEC FPGA dir
            if let AppEvent::Settings(SettingsEvent::SettingChanged(change)) = ev
                && change.category == Category::Scanning
            {
                let s = settings.read_settings();
                run_mgr.set_poll_config(luracs_clients::PollConfig {
                    update_loop_delay: s.scanning.update_loop_delay_s,
                    spectrum_update_delay: s.scanning.spectrum_update_delay_s,
                });
                run_mgr.set_ortec_rbf_dir(
                    s.scanning
                        .ortec_rbf_dir
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(std::path::PathBuf::from),
                );
            }

            // Theme persistence
            if let AppEvent::Theme(ThemeManagerEvent::ThemeChanged { name }) = ev {
                let mut s = settings.write_settings();
                if let Err(e) = s.update(
                    Category::Theme,
                    "name",
                    serde_json::Value::String(name.clone()),
                ) {
                    tracing::warn!("could not persist theme choice: {e}");
                }
            }
        }

        // 4. Queue any events emitted while handling this batch for the next frame.
        self.event_inbox.extend(Self::collect_manager_events(
            spectrum_mgr,
            roi_mgr,
            spectrogram_mgr,
            io_mgr,
            theme_mgr,
            settings,
        ));

        current_batch
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "coordinator dispatches across all top-level managers"
    )]
    fn handle_coordinated_command(
        cmd: AppCommand,
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &mut RunManager,
        io_mgr: &mut IoManager,
        settings: &SharedSettings,
        use_chi2: bool,
    ) {
        match cmd {
            AppCommand::UpdateRoiSettings { tag, patch } => {
                roi_mgr.update_roi_settings(
                    &mut spectrum_mgr.spectrum_registry,
                    &tag,
                    patch,
                    use_chi2,
                );
            }
            AppCommand::SendDeviceCommand { name, command } => {
                run_mgr.send_device_command(&name, command);
            }
            AppCommand::SetSpectrumInstrumentFromLibrary {
                spectrum_name,
                instrument_key,
            } => match instrument_key {
                Some(key) => {
                    if let Some(u) = io_mgr
                        .unique_instrument_library
                        .get_instrument_by_name(&key)
                        .and_then(|i| i.as_unique())
                        .cloned()
                    {
                        let model = u.model.clone();
                        if let Err(e) = spectrum_mgr.set_spectrum_instrument(&spectrum_name, u) {
                            tracing::warn!(spectrum = %spectrum_name, error = %e, "set_spectrum_instrument failed");
                        } else if let Some(spec) =
                            spectrum_mgr.spectrum_registry.get_mut(&spectrum_name)
                        {
                            spec.instrument_model = Some(model);
                        }
                    } else {
                        tracing::warn!(instrument = %key, "Library instrument not found");
                    }
                }
                None => {
                    if let Err(e) = spectrum_mgr.clear_spectrum_instrument(&spectrum_name) {
                        tracing::warn!(spectrum = %spectrum_name, error = %e, "clear_spectrum_instrument failed");
                    } else if let Some(spec) =
                        spectrum_mgr.spectrum_registry.get_mut(&spectrum_name)
                    {
                        spec.instrument_model = None;
                    }
                }
            },
            AppCommand::ImportSpectrumBackgroundFile { target_name, path } => {
                if let Some(parent) = path.parent() {
                    io_mgr.importer.set_last_opened_dir(parent.to_path_buf());
                    settings.write_settings().paths.last_opened_dir = parent.to_path_buf();
                }
                let spec_lib = settings.read_settings().paths.spectrogram_library.clone();
                let outcomes = io_mgr.importer.import_paths(
                    std::slice::from_ref(&path),
                    ImportFilter::Spectrum,
                    &spec_lib,
                );
                let mut attached = false;
                for outcome in outcomes {
                    if let ImportOutcome::Spectrum(bundle) = outcome {
                        match spectrum_mgr.import_spectrum_as_background(&target_name, bundle.into()) {
                            Ok(()) => {
                                io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                                    "Attached background to {target_name}"
                                )));
                                attached = true;
                            }
                            Err(e) => {
                                io_mgr.emit(IoManagerEvent::Error {
                                    title: "Background Import Error".into(),
                                    message: format!(
                                        "Failed to attach background to {target_name}: {e}"
                                    ),
                                });
                                attached = true;
                            }
                        }
                        break;
                    }
                }
                if !attached {
                    io_mgr.emit(IoManagerEvent::Error {
                        title: "Background Import Error".into(),
                        message: format!(
                            "Could not import a spectrum from {}",
                            path.display()
                        ),
                    });
                }
            }
            AppCommand::SaveSpectrumToLibrary { name } => {
                let Some(mut spec) = spectrum_mgr.get_spectrum(&name).cloned() else {
                    tracing::warn!(
                        spectrum = %name,
                        "Save spectrum to library failed: spectrum not found"
                    );
                    io_mgr.emit(IoManagerEvent::Error {
                        title: "Save Spectrum Error".into(),
                        message: format!("Spectrum {name:?} not found"),
                    });
                    return;
                };
                spec.name.clone_from(&name);
                match io_mgr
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
                        io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                            "Saved spectrum {name} to library"
                        )));
                    }
                    Err(e) => {
                        tracing::warn!(
                            spectrum = %name,
                            error = %e,
                            "Save spectrum to library failed"
                        );
                        io_mgr.emit(IoManagerEvent::Error {
                            title: "Save Spectrum Error".into(),
                            message: format!("Failed to save spectrum {name}: {e}"),
                        });
                    }
                }
            }
            AppCommand::SaveRoisToLibrary {
                name,
                owner_spectrum,
            } => {
                if name.trim().is_empty() {
                    tracing::warn!("Save ROIs to library failed: empty name");
                    io_mgr.emit(IoManagerEvent::Error {
                        title: "Save ROIs Error".into(),
                        message: "ROI library file name cannot be empty".into(),
                    });
                    return;
                }
                let mut rois: Vec<luracs_domain::Roi> = roi_mgr
                    .registry()
                    .values()
                    .filter(|r| {
                        owner_spectrum
                            .as_deref()
                            .is_none_or(|owner| r.owner_spectrum.as_deref() == Some(owner))
                    })
                    .cloned()
                    .map(|mut r| {
                        // Reference ROIs store bounds, fit/background config, and nuclide
                        // assignment without per-spectrum evaluation results, fits, or counts.
                        r.fit = None;
                        r.roi_counts = 0.0;
                        r.live_time = 0.0;
                        r.spectrum.clear();
                        r.owner_spectrum = None;
                        r
                    })
                    .collect();
                rois.sort_by(|a, b| {
                    a.roi_bound
                        .0
                        .total_cmp(&b.roi_bound.0)
                        .then_with(|| a.tag.cmp(&b.tag))
                });
                match io_mgr.file_index.roi.save_file(SaveInput::Rois {
                    rois: &rois,
                    name: &name,
                }) {
                    Ok(path) => {
                        tracing::info!(
                            name = %name,
                            count = rois.len(),
                            path = %path.display(),
                            "Saved ROIs to library"
                        );
                        io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                            "Saved {} ROI(s) to library as {name}",
                            rois.len()
                        )));
                    }
                    Err(e) => {
                        tracing::warn!(name = %name, error = %e, "Save ROIs to library failed");
                        io_mgr.emit(IoManagerEvent::Error {
                            title: "Save ROIs Error".into(),
                            message: format!("Failed to save ROIs {name}: {e}"),
                        });
                    }
                }
            }
            AppCommand::SetSpectrumBackground {
                target_spectrum,
                background,
            } => match spectrum_mgr.set_background_spectrum(&target_spectrum, background) {
                Ok(()) => {
                    if roi_mgr.spectrum_is_bkg_sub() {
                        roi_mgr.update_roi(
                            &mut spectrum_mgr.spectrum_registry,
                            Some(&target_spectrum),
                            None,
                            use_chi2,
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        spectrum = %target_spectrum,
                        error = %e,
                        "set_background_spectrum failed"
                    );
                    io_mgr.emit(IoManagerEvent::Error {
                        title: "Set Background Error".into(),
                        message: format!("Failed to set background for {target_spectrum}: {e}"),
                    });
                }
            },
            AppCommand::EstimateContinuumBackground {
                target_spectrum,
                method,
                config,
            } => {
                let Some(spec) = spectrum_mgr.get_spectrum(&target_spectrum) else {
                    io_mgr.emit(IoManagerEvent::Error {
                        title: "Continuum Baseline Error".into(),
                        message: format!("Spectrum {target_spectrum:?} not found"),
                    });
                    return;
                };
                let Some(fg) = spec.foreground.clone() else {
                    io_mgr.emit(IoManagerEvent::Error {
                        title: "Continuum Baseline Error".into(),
                        message: format!("Spectrum {target_spectrum:?} has no foreground data"),
                    });
                    return;
                };
                match estimate_spectrum_continuum(spec, method, &config) {
                    Ok(baseline) => {
                        let total: f64 = baseline.iter().sum();
                        let avg_cps = (fg.live_time > 0.0).then(|| total / fg.live_time);
                        let bg_data = luracs_domain::SpectrumData {
                            y_axis: ndarray::Array1::from_vec(baseline),
                            channels: fg.channels,
                            total_counts: total.max(0.0).round() as u64,
                            live_time: fg.live_time,
                            real_time: fg.real_time,
                            avg_dose_rate: None,
                            avg_cps,
                            start_date: fg.start_date.clone(),
                            end_date: fg.end_date.clone(),
                            spectrum_name: Some(format!("{target_spectrum} ({method} continuum)")),
                            instrument: fg.instrument,
                        };
                        match spectrum_mgr.set_background_spectrum(&target_spectrum, bg_data) {
                            Ok(()) => {
                                if roi_mgr.spectrum_is_bkg_sub() {
                                    roi_mgr.update_roi(
                                        &mut spectrum_mgr.spectrum_registry,
                                        Some(&target_spectrum),
                                        None,
                                        use_chi2,
                                    );
                                }
                                io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                                    "Estimated {method} continuum background for {target_spectrum}"
                                )));
                            }
                            Err(e) => {
                                io_mgr.emit(IoManagerEvent::Error {
                                    title: "Continuum Baseline Error".into(),
                                    message: format!(
                                        "Failed to attach {method} continuum to {target_spectrum}: {e}"
                                    ),
                                });
                            }
                        }
                    }
                    Err(e) => {
                        io_mgr.emit(IoManagerEvent::Error {
                            title: "Continuum Baseline Error".into(),
                            message: format!(
                                "Failed to estimate {method} continuum for {target_spectrum}: {e}"
                            ),
                        });
                    }
                }
            }
            AppCommand::ExportSpectrogramToSpectrum {
                db_name,
                spectrum_name,
                remark,
                row_range,
            } => {
                export_spectrogram_to_spectrum(
                    &db_name,
                    &spectrum_name,
                    &remark,
                    row_range,
                    spectrogram_mgr,
                    spectrum_mgr,
                    roi_mgr,
                    io_mgr,
                    use_chi2,
                );
            }
            AppCommand::StartSpectrogram {
                db_name,
                device,
                interval,
                channel_truncation,
            } => {
                let Some(device_obj) = run_mgr.get_device(&device) else {
                    tracing::warn!(device = %device, "spectrogram start: device not connected");
                    return;
                };
                let channels = device_obj.channels;

                let mut calibration = Vec::new();
                let mut device_id = device.clone();
                for spectrum in spectrum_mgr.get_spectra_dict().values() {
                    if spectrum.connection.as_deref() == Some(device.as_str()) {
                        calibration = spectrum
                            .calibration_coefficients
                            .clone()
                            .unwrap_or_default();
                        if let Some(instr) = &spectrum.instrument {
                            device_id = instr.name.clone();
                        }
                        break;
                    }
                }

                let (config, library_dir) = {
                    let s = settings.read_settings();
                    (
                        SpectrogramConfig {
                            deque_length: s.spectrogram.history_length,
                            map_save_extra_gps_data: s.gps.save_extra_gps_data,
                            map_save_extra_measurement_time_data: s
                                .gps
                                .save_extra_measurement_time_data,
                        },
                        s.paths.spectrogram_library.clone(),
                    )
                };

                let mode = SpectrogramMode::New {
                    save_interval: interval,
                    spect_channels: channels,
                    device_id,
                    calibration_coeff: calibration,
                    concat_factor: channel_truncation,
                    header_meta: serde_json::json!({"version": 1, "gps_version": 1}),
                };

                match Spectrogram::open(&db_name, &library_dir, config, mode) {
                    Ok(mut sp) => {
                        sp.set_connection_key(device);
                        spectrogram_mgr.add_spectrogram(db_name.clone(), sp);
                        tracing::info!(name = %db_name, "spectrogram started");
                    }
                    Err(e) => {
                        tracing::error!(name = %db_name, "spectrogram open failed: {e}");
                    }
                }
            }
            AppCommand::ExportDataLibrary { zip_path } => {
                let appdata = settings.read_settings().paths.appdata.clone();
                io_mgr.export_data_library(&appdata, &zip_path);
            }
            AppCommand::ImportDataLibrary { zip_path } => {
                let appdata = settings.read_settings().paths.appdata.clone();
                io_mgr.import_data_library(&zip_path, &appdata);
            }
            AppCommand::ImportDriverFiles { files } => {
                let library = settings
                    .read_settings()
                    .paths
                    .third_party_drivers_library
                    .clone();
                io_mgr.import_driver_files(&files, &library);
            }
            AppCommand::ImportPaths { paths } => {
                if paths.is_empty() {
                    return;
                }
                if let Some(parent) = paths[0].parent() {
                    io_mgr.importer.set_last_opened_dir(parent.to_path_buf());
                    settings.write_settings().paths.last_opened_dir = parent.to_path_buf();
                }
                {
                    let mut s = settings.write_settings();
                    for p in &paths {
                        s.session.record_recent_file(p);
                    }
                }
                let spec_lib = settings.read_settings().paths.spectrogram_library.clone();
                let outcomes = io_mgr
                    .importer
                    .import_paths(&paths, ImportFilter::All, &spec_lib);
                let total = outcomes.len();
                let mut had_toast = false;

                for outcome in outcomes {
                    if Self::apply_import_outcome(
                        outcome,
                        spectrum_mgr,
                        roi_mgr,
                        spectrogram_mgr,
                        io_mgr,
                        settings,
                        use_chi2,
                    ) {
                        had_toast = true;
                    }
                }
                if total > 0 && !had_toast {
                    io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                        "Imported {total} item(s)"
                    )));
                }
            }
            _ => {}
        }
    }

    /// Constructs an empty [`EventDispatcher`] with no queued commands or events.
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
    pub fn send_event(&mut self, event: impl Into<AppEvent>) {
        self.event_inbox.push_back(event.into());
    }
    /// Enqueues a batch of [`AppEvent`]s for the next dispatch cycle.
    pub fn send_events<I: IntoIterator<Item = AppEvent>>(&mut self, events: I) {
        self.event_inbox.extend(events);
    }
}

impl Default for EventDispatcher {
    fn default() -> Self {
        Self::new()
    }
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
    use luracs_clients::{PollConfig, WrappedSpectrumPackage};

    #[test]
    fn calibrate_spectrum_remaps_owned_and_unowned_roi_bounds_only() {
        let mut roi_mgr = RoiManager::new();
        let mut r_unowned = NewRoi::new(10.0, 20.0);
        r_unowned.owner_spectrum = None;
        let t_unowned = roi_mgr.add_roi(r_unowned);

        let mut r_s1 = NewRoi::new(30.0, 40.0);
        r_s1.owner_spectrum = Some("s1".into());
        let t_s1 = roi_mgr.add_roi(r_s1);

        let mut r_s2 = NewRoi::new(30.0, 40.0);
        r_s2.owner_spectrum = Some("s2".into());
        let t_s2 = roi_mgr.add_roi(r_s2);

        let old_x: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let new_x: Vec<f64> = (0..100).map(|i| (i as f64).mul_add(2.0, 5.0)).collect();

        remap_rois_after_calibration(&mut roi_mgr, "s1", &old_x, &new_x);

        assert_eq!(roi_mgr.get_roi(&t_unowned).unwrap().roi_bound, (25.0, 45.0));
        assert_eq!(roi_mgr.get_roi(&t_s1).unwrap().roi_bound, (65.0, 85.0));
        // ROI owned by s2 must remain untouched.
        assert_eq!(roi_mgr.get_roi(&t_s2).unwrap().roi_bound, (30.0, 40.0));
    }

    #[test]
    fn dispatcher_propagates_live_scanning_poll_config_to_run_manager() {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_disp_poll_cfg_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut dispatcher = EventDispatcher::new();
        let mut spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let mut roi_mgr = RoiManager::new();
        let mut sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io_mgr = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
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
        let mut run_mgr = RunManager::from_settings(&settings.read_settings()).unwrap();

        {
            let mut s = settings.write_settings();
            s.update(
                Category::Scanning,
                "update_loop_delay_s",
                serde_json::json!(0.25),
            )
            .unwrap();
            s.update(
                Category::Scanning,
                "spectrum_update_delay_s",
                serde_json::json!(2.5),
            )
            .unwrap();
        }

        dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            None,
            &settings,
        );

        let cfg = run_mgr.poll_config_get();
        assert!(
            (cfg.update_loop_delay - 0.25).abs() < 1e-9,
            "expected update_loop_delay 0.25, got {}",
            cfg.update_loop_delay
        );
        assert!(
            (cfg.spectrum_update_delay - 2.5).abs() < 1e-9,
            "expected spectrum_update_delay 2.5, got {}",
            cfg.spectrum_update_delay
        );

        run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_event_dispatcher_queue() {
        let mut dispatcher = EventDispatcher::default();

        dispatcher.send_command(AppCommand::RemoveSpectrum {
            name: "test".to_string(),
        });
        dispatcher.send_commands([AppCommand::CreateSpectrum {
            name: "s1".to_string(),
            channels: 8,
            connection: None,
            load_calibration: false,
        }]);
        assert_eq!(dispatcher.command_inbox.len(), 2);

        let dir = std::env::temp_dir().join("luracs_test_dispatcher");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let mut run_mgr = RunManager::new(8, PollConfig::default()).unwrap();
        let mut sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io_mgr = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());

        // Populate file_index with a UniqueInstrument XML and Spectrum XML before dispatch
        let ui_dir = dir.join("unique_instrument_library");
        let sp_dir = dir.join("spectrum_library");
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::create_dir_all(&sp_dir).unwrap();
        let mut tmp_spec = luracs_domain::Spectrum::new(4, "IdxSpec");
        tmp_spec.set_foreground(
            luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
                channels: 4,
                total_counts: 10,
                live_time: 1.0,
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
        let mut u = luracs_domain::UniqueInstrument::from_template(
            "IdxDet",
            &luracs_domain::GenericInstrument::default(),
        );
        u.name = "IdxDet".to_string();
        tmp_spec.set_instrument(u);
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

        // Queue a SpectrogramManagerEvent and a ThemeManagerEvent
        sg_mgr.resize_spectrogram_deque(8);
        let mut theme_mgr = ThemeManager::new(&dir, Some("dark-catppuccin"));
        drop(theme_mgr.set_theme_by_name("light-catppuccin"));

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

        let mut roi_mgr = RoiManager::new();
        dispatcher.send_command(AppCommand::CalibrateSpectrum {
            name: "s1".to_string(),
            coefficients: vec![2.0, 0.0],
        });
        dispatcher.send_command(AppCommand::AddRoi(Box::new(NewRoi::new(2.0, 6.0))));
        let frame_events = dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );

        assert!(!frame_events.is_empty());
        assert!(spec_mgr.get_spectrum("s1").is_some());
        assert_eq!(roi_mgr.registry().len(), 1);

        // Exercise From<...> impls, ThemeChanged persistence, and remaining AppCommands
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
        dispatcher.send_event(ThemeManagerEvent::ThemeChanged {
            name: "light-catppuccin".into(),
        });
        dispatcher.send_command(AppCommand::UpdateForeground {
            name: "s1".into(),
            package: WrappedSpectrumPackage {
                y_axis: ndarray::Array1::from_vec(vec![1.0; 8]),
                live_time: 2.0,
                real_time: Some(2.0),
                calib_coeff: None,
                timestamp: 1.0,
            },
        });
        dispatcher.send_command(AppCommand::RemoveRoi {
            tag: "ROI_0".into(),
        });
        dispatcher.send_command(AppCommand::RemoveSpectrum { name: "s1".into() });
        dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            None,
            &settings,
        );
        assert!(spec_mgr.get_spectrum("s1").is_none());

        // Direct manager mutations (with empty inbox) must still be harvested and dispatched.
        let direct_tag = roi_mgr.add_roi(NewRoi::new(1.0, 3.0));
        let direct_events = dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );
        assert!(direct_events.iter().any(|e| matches!(
            e,
            AppEvent::Roi(RoiManagerEvent::Created { tag }) if tag == &direct_tag
        )));

        // AppCommand::SetTheme updates ThemeManager and persists ThemeChanged in the same frame.
        dispatcher.send_command(AppCommand::SetTheme {
            name: "catppuccin-mocha".into(),
        });
        dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );
        assert_eq!(settings.read_settings().theme.name, "catppuccin-mocha");

        // Extra commands passed to dispatch_with_commands execute and emit events.
        let cmd_events = dispatcher.dispatch_with_commands(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
            [AppCommand::AddRoi(Box::new(NewRoi::new(4.0, 5.0)))],
        );
        assert!(
            cmd_events
                .iter()
                .any(|e| matches!(e, AppEvent::Roi(RoiManagerEvent::Created { .. })))
        );

        run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_import_outcome_spectrum_as_background_attaches_to_target_spectrum() {
        let dir = std::env::temp_dir().join(format!("luracs_test_disp_bkg_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let mut roi_mgr = RoiManager::new();
        let mut sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io_mgr = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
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

        spec_mgr
            .create_spectrum("ActiveSpec", 4, None, false)
            .unwrap();
        let parsed = luracs_io::ParsedData {
            name: "ImportedBkg".into(),
            foreground: Some(luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_vec(vec![3.0, 4.0, 5.0, 6.0]),
                channels: 4,
                total_counts: 18,
                live_time: 2.0,
                real_time: Some(2.0),
                avg_dose_rate: None,
                avg_cps: Some(9.0),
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

        EventDispatcher::apply_import_outcome(
            ImportOutcome::SpectrumAsBackground(parsed),
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut io_mgr,
            &settings,
            false,
        );

        let attached = spec_mgr
            .get_spectrum("ActiveSpec")
            .unwrap()
            .background
            .as_ref()
            .expect("ActiveSpec should receive imported background");
        assert_eq!(attached.y_axis.as_slice().unwrap(), &[3.0, 4.0, 5.0, 6.0]);

        // Mismatched channel count emits IoManagerEvent::Error and returns had_toast = true.
        let bad_parsed = luracs_io::ParsedData {
            name: "BadBkg".into(),
            foreground: Some(luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::zeros(16),
                channels: 16,
                total_counts: 0,
                live_time: 1.0,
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
            ImportOutcome::SpectrumAsBackground(bad_parsed),
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut io_mgr,
            &settings,
            false,
        ));
        assert!(
            io_mgr
                .drain_events()
                .iter()
                .any(|ev| matches!(ev, IoManagerEvent::Error { .. }))
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn estimate_continuum_background_accepts_full_snip_and_adaptive_snip_config() {
        let dir = std::env::temp_dir().join(format!("luracs_disp_snip_{}", std::process::id()));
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
        assert!(!settings.read_settings().temp.spectrum_view_show_uncertainty_band);

        let mut spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let mut roi_mgr = RoiManager::new();
        let mut sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io_mgr = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let mut run_mgr = RunManager::from_settings(&settings.read_settings()).unwrap();
        let mut dispatcher = EventDispatcher::new();

        // Synthetic spectrum: smooth continuum + Gaussian peak at ch 64.
        let n = 128;
        let y: Vec<f64> = (0..n)
            .map(|i| {
                let x = i as f64;
                500.0f64.mul_add(
                    (-0.5 * ((x - 64.0) / 3.0).powi(2)).exp(),
                    100.0 * (-x / 80.0).exp(),
                )
            })
            .collect();
        let fg = luracs_domain::SpectrumData {
            y_axis: ndarray::Array1::from_vec(y),
            channels: n,
            total_counts: 10_000,
            live_time: 60.0,
            real_time: Some(60.0),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        spec_mgr.create_spectrum("HpgeSpec", n, None, false).unwrap();
        spec_mgr
            .set_foreground_spectrum("HpgeSpec", crate::core::spectrum_manager::ForegroundInput::Raw(fg))
            .unwrap();

        for method in [
            luracs_numerics::ContinuumMethod::Snip,
            luracs_numerics::ContinuumMethod::AdaptiveSnip,
        ] {
            let config = luracs_numerics::ContinuumBaselineConfig {
                max_half_window: Some(16),
                snip_decreasing: true,
                snip_lls_transform: true,
                adaptive_snip_fwhm_mult: 1.5,
                ..Default::default()
            };
            dispatcher.send_command(AppCommand::EstimateContinuumBackground {
                target_spectrum: "HpgeSpec".into(),
                method,
                config,
            });
            dispatcher.dispatch(
                &mut spec_mgr,
                &mut roi_mgr,
                &mut sg_mgr,
                &mut run_mgr,
                &mut io_mgr,
                None,
                &settings,
            );
            let bg = spec_mgr
                .get_spectrum("HpgeSpec")
                .unwrap()
                .background
                .as_ref()
                .expect("continuum background must be attached");
            assert_eq!(bg.channels, n);
            assert!(bg.y_axis.iter().all(|v| v.is_finite() && *v >= 0.0));
            // Peak at ch 64 should be stripped well below raw foreground (~545).
            assert!(bg.y_axis[64] < 150.0, "method={method} bg[64]={}", bg.y_axis[64]);
        }

        // With an instrument resolution curve + energy calibration, Adaptive SNIP uses
        // `estimate_adaptive_snip_with_fwhm` instead of the uncalibrated fallback.
        {
            let spec = spec_mgr.spectrum_registry.get_mut("HpgeSpec").unwrap();
            spec.apply_calibration(vec![2.0, 0.0]);
            let mut inst = luracs_domain::UniqueInstrument::default();
            inst.generic.resolution_fn = Some(luracs_numerics::ResolutionSignature::KOverSqrtE);
            // Synthetic peak at ch 64 (E=128 keV) has sigma=3 ch -> FWHM≈7.06 ch (14.13 keV),
            // so k = (FWHM/E)*sqrt(E) ≈ 1.25.
            inst.generic.resolution_params = Some(vec![1.25]);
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
            assert_eq!(with_res.len(), n);
            assert!(with_res[64] < 150.0);
        }

        drop(std::fs::remove_dir_all(&dir));
    }
}
