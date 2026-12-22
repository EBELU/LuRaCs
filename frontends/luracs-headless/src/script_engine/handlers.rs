use luracs_core::command_registry::{CommandCategory, CommandRegistry};
use luracs_core::{AppCommand, AppCore, NewRoi};

use super::ScriptOutput;
use super::cli::{GpsCmd, RoiCmd, SpectrogramCmd, ToggleState};

pub(super) fn dispatch_baseline(
    spectrum: &str,
    method: &str,
    window: Option<usize>,
    clear: bool,
    out: &mut ScriptOutput,
) {
    if clear {
        out.commands.push(AppCommand::ClearSpectrumBackground {
            name: spectrum.to_owned(),
        });
        out.line(format!("Cleared background for '{spectrum}'."));
        return;
    }
    match method.parse::<luracs_core::ContinuumMethod>() {
        Ok(parsed_method) => {
            out.commands.push(AppCommand::EstimateContinuumBackground {
                target_spectrum: spectrum.to_owned(),
                method: parsed_method,
                config: luracs_core::ContinuumBaselineConfig {
                    max_half_window: window,
                    ..Default::default()
                },
            });
            out.line(format!(
                "Queued {parsed_method} continuum baseline for '{spectrum}'."
            ));
        }
        Err(_) => {
            out.line(format!(
                "Unknown baseline method '{method}' (expected 'snip' or 'arpls')."
            ));
        }
    }
}

pub(super) fn handle_gps(action: GpsCmd, out: &mut ScriptOutput) {
    match action {
        GpsCmd::Mock => {
            out.commands.push(AppCommand::ConnectMockGps);
            out.line("Connecting mock GPS…");
        }
        GpsCmd::Serial { baud, port } => {
            out.commands.push(AppCommand::ConnectSerialGps {
                port: port.clone(),
                baud_rate: baud,
            });
            out.line(format!("Connecting serial GPS on {port} @ {baud}…"));
        }
        GpsCmd::Disconnect => {
            out.commands.push(AppCommand::DisconnectGps);
            out.line("Disconnected GPS.");
        }
    }
}

pub(super) fn handle_roi(action: RoiCmd, out: &mut ScriptOutput) {
    match action {
        RoiCmd::Add { alias, fit, hi, lo } => {
            let (lo, hi) = (lo.min(hi), lo.max(hi));
            let mut spec = NewRoi::new(lo, hi);
            spec.alias = alias;
            if let Some(raw_fit) = fit {
                let parsed = match raw_fit.trim().to_ascii_lowercase().as_str() {
                    "gaussian" | "gauss" => Some(luracs_core::FitType::Gaussian),
                    "skewed" | "skewedgaussian" | "bortel" => {
                        Some(luracs_core::FitType::SkewedGaussian)
                    }
                    "voigt" => Some(luracs_core::FitType::Voigt),
                    "crystalball" | "crystal_ball" | "cb" => {
                        Some(luracs_core::FitType::CrystalBall)
                    }
                    "hypermet" | "hpge" => Some(luracs_core::FitType::Hypermet),
                    "none" => Some(luracs_core::FitType::None),
                    other => {
                        out.line(format!("Unknown ROI fit model '{other}'."));
                        return;
                    }
                };
                if let Some(ft) = parsed {
                    spec.fit_type = ft;
                }
            }
            out.commands.push(AppCommand::AddAndFitRoi(Box::new(spec)));
            out.line(format!("Queued ROI [{lo}, {hi}]."));
        }
        RoiCmd::Remove { tag } => {
            out.commands
                .push(AppCommand::RemoveRoi { tag: tag.clone() });
            out.line(format!("Queued removal of ROI '{tag}'."));
        }
        RoiCmd::Clear => {
            out.commands.push(AppCommand::ClearAllRois);
            out.line("Cleared all ROIs.");
        }
        RoiCmd::Fit { tag } => {
            out.commands.push(AppCommand::FitRoi {
                tag: tag.clone(),
                update_all: true,
            });
            out.line(format!("Queued fit for ROI '{tag}'."));
        }
        RoiCmd::Cps { state } => {
            let enabled = matches!(state, ToggleState::On);
            out.commands.push(AppCommand::SetRoiCps(enabled));
            out.line(if enabled {
                "ROI CPS mode enabled."
            } else {
                "ROI CPS mode disabled."
            });
        }
    }
}

pub(super) fn handle_spectrogram(action: SpectrogramCmd, out: &mut ScriptOutput) {
    match action {
        SpectrogramCmd::Start {
            channel_truncation,
            db_name,
            device,
            interval_s,
        } => {
            out.commands.push(AppCommand::StartSpectrogram {
                db_name: db_name.clone(),
                device: device.clone(),
                interval: interval_s,
                channel_truncation,
            });
            out.line(format!("Starting spectrogram '{db_name}' for '{device}'…"));
        }
        SpectrogramCmd::Pause { db_name } => {
            out.commands.push(AppCommand::SetSpectrogramPaused {
                name: db_name.clone(),
                paused: true,
            });
            out.line(format!("Paused spectrogram '{db_name}'."));
        }
        SpectrogramCmd::Resume { db_name } => {
            out.commands.push(AppCommand::SetSpectrogramPaused {
                name: db_name.clone(),
                paused: false,
            });
            out.line(format!("Resumed spectrogram '{db_name}'."));
        }
        SpectrogramCmd::Close { db_name } => {
            out.commands.push(AppCommand::CloseSpectrogram {
                name: db_name.clone(),
            });
            out.line(format!("Closed spectrogram '{db_name}'."));
        }
    }
}

pub(super) fn list_commands(filter: Option<&str>, out: &mut ScriptOutput) {
    let matches: Vec<_> = filter
        .map(str::trim)
        .filter(|val| !val.is_empty())
        .map_or_else(
            || CommandRegistry::all().iter().collect(),
            |query| {
                CommandCategory::parse(query).map_or_else(
                    || {
                        let needle = query.to_ascii_lowercase();
                        CommandRegistry::all()
                            .iter()
                            .filter(|spec| {
                                spec.id.to_ascii_lowercase().contains(&needle)
                                    || spec.label.to_ascii_lowercase().contains(&needle)
                                    || spec.category.label().to_ascii_lowercase().contains(&needle)
                            })
                            .collect()
                    },
                    |cat| CommandRegistry::by_category(cat).collect(),
                )
            },
        );

    if matches.is_empty() {
        let query = filter.unwrap_or_default().trim();
        out.line(format!("(no matching commands for '{query}')"));
        return;
    }

    for spec in matches {
        let shortcut = spec
            .shortcut
            .map_or_else(String::new, |key| format!(" ({key})"));
        out.line(format!(
            "{:<30} [{:<11}] {}{}",
            spec.id,
            spec.category.label(),
            spec.label,
            shortcut
        ));
    }
}

pub(super) fn list_devices(core: &AppCore, out: &mut ScriptOutput) {
    let devices = core.run_manager().list_devices();
    if devices.is_empty() {
        out.line("(no devices connected)");
    } else {
        out.line(devices.join(", "));
    }
}

pub(super) fn list_rois(core: &AppCore, out: &mut ScriptOutput) {
    let mut tags: Vec<&String> = core.roi_manager().registry().keys().collect();
    tags.sort();
    if tags.is_empty() {
        out.line("(no ROIs defined)");
    } else {
        out.line(
            tags.into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
}

pub(super) fn list_spectra(core: &AppCore, out: &mut ScriptOutput) {
    let mut names: Vec<&String> = core.spectrum_manager().spectrum_registry.keys().collect();
    names.sort();
    if names.is_empty() {
        out.line("(no spectra loaded)");
    } else {
        out.line(
            names
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
}

pub(super) fn list_spectrograms(core: &AppCore, out: &mut ScriptOutput) {
    let mut names: Vec<&String> = core
        .spectrogram_manager()
        .spectrogram_registry
        .iter()
        .collect();
    names.sort();
    if names.is_empty() {
        out.line("(no spectrograms open)");
    } else {
        out.line(
            names
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
}
