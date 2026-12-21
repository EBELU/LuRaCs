//! Contextual Inspector panel driven by [`SelectionContext`].
//!
//! Renders properties, display toggles, telemetry, and quick actions for the
//! currently selected workbench entity inside `PanelId::Inspector`.

use std::collections::HashMap;
use std::sync::Arc;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing};
use craft_ui_panels::sections::Section;
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::{Checkbox, Segmented, SegmentedLayout};
use craft_ui_widgets::display::{Badge, Divider, Shade, Text};
use craft_ui_widgets::notices::{Notice, NoticeLayout};
use craft_ui_widgets::text::TextField;
use eframe::egui;
use luracs_clients::{DeviceCommand, DeviceState};
use luracs_core::settings::SharedSettingsExt;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::{AppCommand, AppCore};
use luracs_domain::{CountField, Roi};
use crate::gui::widgets::{IconButton, IconId};

use crate::gui::{DetectorsTab, GuiAction, MapScreen, PlotMode, SpectrogramScreen, SpectrumScreen};

use super::PanelId;

/// Borrowed application state required by [`render_inspector`].
pub struct InspectorContext<'a> {
    /// Core managers and shared settings.
    pub core: &'a AppCore,
    /// Spectrum screen state for display mode toggles.
    pub spectrum_screen: &'a mut SpectrumScreen,
    /// Spectrogram screen state for LUT and overlay toggles.
    pub spectrogram_screen: &'a mut SpectrogramScreen,
    /// Map screen state for GPS tracking and navigation controls.
    pub map_screen: &'a mut MapScreen,
    /// Detectors tab providing latest per-device telemetry snapshots.
    pub devices_tab: &'a DetectorsTab,
    /// Latest immutable spectrogram payloads keyed by logger name.
    pub spectrogram_data: &'a HashMap<String, Arc<WrappedSpectrogramData>>,
}

pub use luracs_egui_kit::SelectionContext;

fn format_matched_nuclide(roi: &Roi) -> String {
    let Some(em) = &roi.emission else {
        return "-".to_owned();
    };
    let name = em
        .parent_nuclide
        .as_ref()
        .map_or_else(|| "Annihilation".to_owned(), |id| id.to_name());
    if let Some(e) = &em.energy_kev {
        format!("{name} ({:.2} keV)", e.value.mean())
    } else {
        name
    }
}

fn format_opt_val_err(val: Option<f64>, err: Option<f64>) -> String {
    match (val, err) {
        (Some(v), Some(e)) => format!("{v:.0} +/- {e:.0}"),
        (Some(v), None) => format!("{v:.0}"),
        _ => "-".to_owned(),
    }
}

fn format_roi_summary(spectrum_name: &str, roi: &Roi) -> String {
    let gross = roi
        .get_count_data(CountField::RoiCounts, false)
        .unwrap_or(roi.roi_counts);
    let mut lines = vec![
        format!("ROI: {} ({})", roi.alias, roi.tag),
        format!("Spectrum: {spectrum_name}"),
        format!(
            "Bounds: {:.2} - {:.2} keV",
            roi.roi_bound.0, roi.roi_bound.1
        ),
        format!("Gross Counts: {gross:.0}"),
    ];
    if let Some(fit) = &roi.fit {
        lines.push(format!(
            "Centroid: {:.2} +/- {:.2} keV",
            fit.mu(),
            fit.mu_err()
        ));
        lines.push(format!(
            "FWHM: {:.2} +/- {:.2} keV",
            fit.fwhm(),
            fit.fwhm_err()
        ));
        lines.push(format!(
            "Net Counts: {}",
            format_opt_val_err(
                roi.get_count_data(CountField::N, false),
                roi.get_count_data(CountField::NErr, false),
            )
        ));
        lines.push(format!(
            "Background Counts: {}",
            format_opt_val_err(
                roi.get_count_data(CountField::B, false),
                roi.get_count_data(CountField::BErr, false),
            )
        ));
    } else {
        lines.push("Fit: None".to_owned());
    }
    lines.push(format!("Nuclide: {}", format_matched_nuclide(roi)));
    lines.join("\n")
}

fn roi_photofraction_pct(
    roi: &luracs_domain::Roi,
    spec: Option<&luracs_domain::Spectrum>,
) -> Option<f64> {
    let total_counts: f64 = spec
        .and_then(|s| s.foreground.as_ref())
        .map_or(0.0, |fg| fg.y_axis.iter().copied().sum());
    if !(total_counts.is_finite() && total_counts > 0.0) {
        return None;
    }
    let roi_counts = roi
        .get_count_data(CountField::N, false)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(roi.roi_counts);
    (roi_counts.is_finite() && roi_counts > 0.0).then_some(100.0 * roi_counts / total_counts)
}

fn kv_row(ui: &mut egui::Ui, label: &str, value: &str) {
    Text::new(label.to_owned()).shade(Shade::Muted).show(ui);
    ui.add(egui::Label::new(value).wrap());
    ui.end_row();
}

/// Formats polynomial calibration coefficients (stored highest-degree first) into
/// ascending `a0 = ...`, `a1 = ...`, `a2 = ...` lines.
fn format_calibration_lines(coeffs: Option<&[f64]>) -> String {
    let Some(coeffs) = coeffs else {
        return String::new();
    };
    coeffs
        .iter()
        .rev()
        .enumerate()
        .map(|(power, val)| format!("a{power} = {val:.7}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parses ascending `a0 = ...` / `a1 = ...` / `a2 = ...` (or bare numeric lines)
/// into highest-degree-first polynomial coefficients for [`AppCommand::CalibrateSpectrum`].
fn parse_calibration_lines(text: &str) -> Result<Vec<f64>, String> {
    let mut ascending: Vec<f64> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let val_str = line
            .split_once('=')
            .map_or(line, |(_, rhs)| rhs)
            .trim();
        let val = val_str
            .parse::<f64>()
            .map_err(|_| format!("Invalid coefficient: {val_str:?}"))?;
        if !val.is_finite() {
            return Err("Coefficients must be finite numbers".to_owned());
        }
        ascending.push(val);
    }
    if ascending.len() < 2 {
        return Err("Enter at least a0 and a1 (2 coefficients)".to_owned());
    }
    ascending.reverse();
    Ok(ascending)
}

fn render_detector_inspector(
    ui: &mut egui::Ui,
    name: &str,
    ctx: &InspectorContext<'_>,
    actions: &mut Vec<GuiAction>,
) {
    let Some(dev) = ctx.core.run_manager().get_device(name) else {
        render_empty_state(
            ui,
            "Detector no longer connected",
            "The selected detector was disconnected.",
        );
        return;
    };

    let (tab_state, status) = ctx.devices_tab.device_telemetry(name);
    let state = tab_state
        .or_else(|| ctx.core.run_manager().device_state(name))
        .unwrap_or(DeviceState::Connecting);

    let voltage = status
        .filter(|s| s.voltage.is_finite())
        .map_or_else(|| "-".to_owned(), |s| format!("{:.1} V", s.voltage));
    let temperature = status
        .filter(|s| s.temperature.is_finite())
        .map_or_else(|| "-".to_owned(), |s| format!("{:.1} C", s.temperature));
    let battery = status
        .and_then(|s| s.battery)
        .map_or_else(|| "-".to_owned(), |b| format!("{b}%"));

    let state_tone = match state {
        DeviceState::Connected => Tone::Good,
        DeviceState::Connecting | DeviceState::Stopping => Tone::Warn,
        DeviceState::Error | DeviceState::ConnectionFailed | DeviceState::ConnectionLost => {
            Tone::Bad
        }
        DeviceState::Uninitialized | DeviceState::Stopped => Tone::Neutral,
    };

    ui.add(egui::Label::new(egui::RichText::new(format!("Detector: {name}")).heading()).wrap());
    ui.add_space(2.0);
    Badge::new(format!("{state:?}"))
        .variant(Variant::look(Emphasis::Soft, state_tone))
        .show(ui);
    ui.add_space(4.0);

    ui.push_id("inspector_detector_stack", |ui| {
        Section::new("Telemetry").show(ui, |ui, _| {
            egui::Grid::new("inspector_detector_telemetry")
                .num_columns(2)
                .striped(true)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    kv_row(ui, "State", &format!("{state:?}"));
                    kv_row(ui, "Model", &dev.model);
                    kv_row(ui, "Connection", &format!("{:?}", dev.connection_type));
                    kv_row(ui, "Voltage", &voltage);
                    kv_row(ui, "Temperature", &temperature);
                    kv_row(ui, "Battery", &battery);
                });
        });

        Section::new("Actions").show(ui, |ui, _| {
            ui.horizontal_wrapped(|ui| {
                if IconButton::new(IconId::Play)
                    .label("Start Acquisition")
                    .accent(true)
                    .size(24.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(GuiAction::Command(Box::new(
                        AppCommand::SendDeviceCommand {
                            name: name.to_owned(),
                            command: DeviceCommand::StartAcquisition,
                        },
                    )));
                }
                if IconButton::new(IconId::Stop)
                    .label("Stop Acquisition")
                    .size(24.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(GuiAction::Command(Box::new(
                        AppCommand::SendDeviceCommand {
                            name: name.to_owned(),
                            command: DeviceCommand::StopAcquisition,
                        },
                    )));
                }
                if IconButton::new(IconId::Reset)
                    .label("Reset Spectrum")
                    .size(24.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(GuiAction::Command(Box::new(
                        AppCommand::SendDeviceCommand {
                            name: name.to_owned(),
                            command: DeviceCommand::ResetSpectrum,
                        },
                    )));
                }
                if IconButton::new(IconId::Close)
                    .label("Disconnect")
                    .danger(true)
                    .size(24.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(GuiAction::Command(Box::new(AppCommand::DisconnectDevice {
                        name: name.to_owned(),
                        remove_spectrum: false,
                    })));
                }
            });

            let gap = crate::theme_egui::tokens_from_ctx(ui.ctx()).size.gap_sm;
            ui.add_space(gap);
            Divider::horizontal().show(ui);
            ui.add_space(gap);
            if IconButton::new(IconId::Settings)
                .label("Detector Settings...")
                .size(24.0)
                .show(ui)
                .clicked()
            {
                actions.push(GuiAction::OpenDetectorSettings(name.to_owned()));
            }
        });
    });
}

fn render_empty_state(ui: &mut egui::Ui, title: &'static str, subtitle: &'static str) {
    ui.add_space(crate::theme_egui::tokens_from_ctx(ui.ctx()).size.gap_md);
    Notice::new(Tone::Neutral, subtitle)
        .layout(NoticeLayout::Centred)
        .title(title)
        .sizing(Sizing::FillWidth)
        .show(ui);
}

/// Renders the contextual Inspector panel for `selection`, returning any
/// [`GuiAction`]s triggered by user interaction.
pub fn render_inspector(
    ui: &mut egui::Ui,
    selection: &SelectionContext,
    ctx: &mut InspectorContext<'_>,
) -> Vec<GuiAction> {
    let mut actions = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("workbench_inspector_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let inner_w = ui.available_width();
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            match selection {
                SelectionContext::None => render_empty_state(
                    ui,
                    "No selection",
                    "Select a spectrum, ROI, spectrogram, map, or detector to inspect its properties and actions.",
                ),
                SelectionContext::Spectrum(name) => {
                    render_spectrum_inspector(ui, name, ctx, &mut actions);
                }
                SelectionContext::CombinedSpectra => {
                    render_combined_spectra_inspector(ui, ctx, &mut actions);
                }
                SelectionContext::Roi { spectrum, roi_tag } => {
                    render_roi_inspector(ui, spectrum, roi_tag, ctx, &mut actions);
                }
                SelectionContext::Spectrogram(name) => {
                    render_spectrogram_inspector(ui, name, ctx);
                }
                SelectionContext::Map => {
                    render_map_inspector(ui, ctx);
                }
                SelectionContext::Detector(name) => {
                    render_detector_inspector(ui, name, ctx, &mut actions);
                }
            }
        });
    actions
}

fn render_map_inspector(ui: &mut egui::Ui, ctx: &mut InspectorContext<'_>) {
    let latest_gps = ctx.map_screen.latest_gps().cloned();
    let has_valid_fix = latest_gps.as_ref().is_some_and(|g| g.valid);

    ui.horizontal(|ui| {
        ui.heading("Map");
        if has_valid_fix {
            Badge::new("GPS Fix")
                .variant(Variant::look(Emphasis::Soft, Tone::Good))
                .show(ui);
        } else if ctx.map_screen.gps_connected() {
            Badge::new("GPS Searching")
                .variant(Variant::look(Emphasis::Soft, Tone::Warn))
                .show(ui);
        } else {
            Badge::new("GPS Offline")
                .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                .show(ui);
        }
    });
    ui.add_space(4.0);

    ui.push_id("inspector_map_stack", |ui| {
        Section::new("Navigation").show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut ctx.map_screen.track_current_location))
                .label("Track Current Location")
                .show(ui);
            ui.horizontal_wrapped(|ui| {
                if Button::new("Move to Current")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    ctx.map_screen.move_to_current();
                }
                if Button::new("Track Start")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    ctx.map_screen.move_to_start();
                }
                if Button::new("Track End")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    ctx.map_screen.move_to_end();
                }
            });
        });

        Section::new("Map & GPS Status").show(ui, |ui, _| {
            let map_name = ctx.map_screen.loaded_map_name();
            let map_label = if map_name.is_empty() {
                "None"
            } else {
                map_name
            };
            let track_name = ctx.map_screen.selected_track();
            let track_label = if track_name.is_empty() {
                "None"
            } else {
                track_name
            };
            let gps_status = if has_valid_fix {
                "Fix Locked"
            } else if ctx.map_screen.gps_connected() {
                "Waiting for fix"
            } else {
                "Disconnected"
            };
            let gps_fix = latest_gps
                .as_ref()
                .filter(|g| g.valid)
                .and_then(|g| Some((g.latitude?, g.longitude?)))
                .map_or_else(
                    || "-".to_owned(),
                    |(lat, lon)| format!("{lat:.5}, {lon:.5}"),
                );

            egui::Grid::new("inspector_map_status")
                .num_columns(2)
                .striped(true)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    kv_row(ui, "Loaded Map", map_label);
                    kv_row(ui, "Selected Track", track_label);
                    kv_row(ui, "Tracks", &ctx.map_screen.track_count().to_string());
                    kv_row(ui, "GPS", gps_status);
                    kv_row(ui, "Position", &gps_fix);
                    if let Some(gps) = latest_gps.as_ref() {
                        kv_row(
                            ui,
                            "Satellites",
                            &format!("{} / {}", gps.satellites, gps.satellites_in_view),
                        );
                        let alt = gps
                            .altitude
                            .map_or_else(|| "-".to_owned(), |a| format!("{a:.1} m"));
                        kv_row(ui, "Altitude", &alt);
                        let speed = gps
                            .speed
                            .map_or_else(|| "-".to_owned(), |s| format!("{s:.2} m/s"));
                        kv_row(ui, "Speed", &speed);
                        let hdop = gps
                            .hdop
                            .map_or_else(|| "-".to_owned(), |h| format!("{h:.1}"));
                        kv_row(ui, "HDOP", &hdop);
                        kv_row(ui, "Rate", &format!("{:.1} Hz", gps.update_rate));
                    }
                });
        });
    });
}

fn render_roi_inspector(
    ui: &mut egui::Ui,
    spectrum_name: &str,
    roi_tag: &str,
    ctx: &InspectorContext<'_>,
    actions: &mut Vec<GuiAction>,
) {
    let base_roi = ctx.core.roi_manager().get_roi(roi_tag);
    let spec = ctx
        .core
        .spectrum_manager()
        .spectrum_registry
        .get(spectrum_name);

    // INVARIANT: Prefer the spectrum's per-spectrum ROI copy (which carries
    // spectrum-specific fit and net-count results) over the global `RoiManager` template.
    let Some(roi) = spec
        .zip(base_roi)
        .map(|(s, base)| s.rois.get(roi_tag).unwrap_or(base))
    else {
        render_empty_state(
            ui,
            "ROI no longer available",
            "The selected ROI or its parent spectrum was removed.",
        );
        return;
    };

    ui.add(
        egui::Label::new(egui::RichText::new(format!("ROI: {}", roi.alias)).heading()).wrap(),
    );
    ui.add_space(2.0);
    if roi.fit.is_some() {
        Badge::new("Fitted")
            .variant(Variant::look(Emphasis::Soft, Tone::Good))
            .show(ui);
    } else {
        Badge::new("Unfitted")
            .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
            .show(ui);
    }
    ui.label(egui::RichText::new(format!("Spectrum: {spectrum_name}")).weak());
    ui.add_space(4.0);

    ui.push_id("inspector_roi_stack", |ui| {
        Section::new("Fit Metrics").show(ui, |ui, _| {
            egui::Grid::new("inspector_roi_metrics")
                .num_columns(2)
                .striped(true)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    kv_row(
                        ui,
                        "Bounds",
                        &format!("{:.1} - {:.1} keV", roi.roi_bound.0, roi.roi_bound.1),
                    );
                    let gross = roi
                        .get_count_data(CountField::RoiCounts, false)
                        .unwrap_or(roi.roi_counts);
                    kv_row(ui, "Gross Counts", &format!("{gross:.0}"));

                    if let Some(fit) = &roi.fit {
                        kv_row(
                            ui,
                            "Centroid",
                            &format!("{:.2} +/- {:.2} keV", fit.mu(), fit.mu_err()),
                        );
                        kv_row(
                            ui,
                            "FWHM",
                            &format!("{:.2} +/- {:.2} keV", fit.fwhm(), fit.fwhm_err()),
                        );
                        let net_str = format_opt_val_err(
                            roi.get_count_data(CountField::N, false),
                            roi.get_count_data(CountField::NErr, false),
                        );
                        kv_row(ui, "Net Counts", &net_str);
                        let bkg_str = format_opt_val_err(
                            roi.get_count_data(CountField::B, false),
                            roi.get_count_data(CountField::BErr, false),
                        );
                        kv_row(ui, "Background Counts", &bkg_str);
                    } else {
                        kv_row(ui, "Centroid", "Not fitted");
                        kv_row(ui, "FWHM", "-");
                        kv_row(ui, "Net Counts", "-");
                        kv_row(ui, "Background Counts", "-");
                    }

                    let pf_str = roi_photofraction_pct(roi, spec)
                        .map_or_else(|| "-".to_owned(), |pct| format!("{pct:.2}%"));
                    kv_row(ui, "Photofraction", &pf_str);

                    let nuclide = format_matched_nuclide(roi);
                    kv_row(ui, "Matched Nuclide", &nuclide);
                });
        });

        Section::new("Actions").show(ui, |ui, _| {
            ui.horizontal_wrapped(|ui| {
                if Button::new("Copy")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    ui.ctx().copy_text(format_roi_summary(spectrum_name, roi));
                }
                if Button::new("Edit")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    actions.push(GuiAction::EditRoi {
                        spectrum: spectrum_name.to_owned(),
                        roi_tag: roi_tag.to_owned(),
                    });
                }
                if IconButton::new(IconId::Reset)
                    .label("Refit")
                    .size(24.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(GuiAction::Command(Box::new(AppCommand::FitRoi {
                        tag: roi_tag.to_owned(),
                        update_all: true,
                    })));
                }
                if IconButton::new(IconId::Close)
                    .label("Delete")
                    .danger(true)
                    .size(24.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(GuiAction::Command(Box::new(AppCommand::RemoveRoi {
                        tag: roi_tag.to_owned(),
                    })));
                }
            });
        });
    });
}

fn render_spectrogram_inspector(ui: &mut egui::Ui, name: &str, ctx: &mut InspectorContext<'_>) {
    let exists = ctx
        .core
        .spectrogram_manager()
        .spectrogram_registry
        .contains(name)
        || ctx.spectrogram_data.contains_key(name);
    if !exists {
        render_empty_state(
            ui,
            "Spectrogram no longer available",
            "The selected spectrogram was closed.",
        );
        return;
    }

    ui.heading(format!("Spectrogram: {name}"));
    ui.add_space(4.0);

    ui.push_id("inspector_spectrogram_stack", |ui| {
        Section::new("Display & LUT").show(ui, |ui, _| {
            let mut lut_auto = ctx.spectrogram_screen.lut_auto();
            if Checkbox::new(Bind::bound(&mut lut_auto))
                .label("Auto")
                .show(ui)
                .value()
                .is_some()
            {
                ctx.spectrogram_screen.set_lut_auto(lut_auto);
            }
            Checkbox::new(Bind::bound(&mut ctx.spectrogram_screen.time_selector_enabled))
                .label("Time Selector")
                .show(ui);
            Checkbox::new(Bind::bound(&mut ctx.spectrogram_screen.show_break_lines))
                .label("Show Break Lines")
                .show(ui);
            Checkbox::new(Bind::bound(&mut ctx.spectrogram_screen.show_date_on_y))
                .label("Show Date on Y")
                .show(ui);
            Checkbox::new(Bind::bound(&mut ctx.spectrogram_screen.z_score_in_time))
                .label("Z-Score in Time")
                .show(ui);
            Checkbox::new(Bind::bound(&mut ctx.spectrogram_screen.pause_visual))
                .label("Pause Visual Updates")
                .show(ui);
        });

        Section::new("Run Summary").show(ui, |ui, _| {
            if let Some(data) = ctx.spectrogram_data.get(name) {
                egui::Grid::new("inspector_spectrogram_summary")
                    .num_columns(2)
                    .striped(true)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        kv_row(ui, "Status", &format!("{:?}", data.status));
                        kv_row(ui, "Instrument", &data.instrument);
                        kv_row(ui, "Rows", &data.spectrogram.len().to_string());
                        kv_row(ui, "Channels", &data.spect_channels.to_string());
                        kv_row(ui, "Interval", &format!("{:.1} s", data.save_interval));
                        kv_row(ui, "Duration", &format!("{:.1} s", data.duration));
                        kv_row(ui, "Est. Dose", &format!("{:.3} uSv", data.estimated_dose));
                    });
            } else {
                Text::new("Waiting for spectrogram data...")
                    .shade(Shade::Muted)
                    .show(ui);
            }
        });
    });
}

fn render_spectrum_display_section(
    ui: &mut egui::Ui,
    ctx: &mut InspectorContext<'_>,
    actions: &mut Vec<GuiAction>,
) {
    Section::new("Display").show(ui, |ui, _| {
        ui.push_id("inspector_sec_display", |ui| {
            ui.add_space(4.0);
            let (
                mut show_cursor_emissions,
                mut show_roi_labels,
                mut show_uncertainty_band,
                mut tabbed,
            ) = {
                let s = ctx.core.settings.read_settings();
                (
                    s.temp.spectrum_view_emission_lines_to_cursor,
                    s.temp.spectrum_view_show_roi_labels,
                    s.temp.spectrum_view_show_uncertainty_band,
                    s.plotting.tabbed_spectrum_view,
                )
            };
            let cursor_changed = Checkbox::new(Bind::bound(&mut show_cursor_emissions))
                .label("Show Cursor Emissions")
                .show(ui)
                .value()
                .is_some();
            let labels_changed = Checkbox::new(Bind::bound(&mut show_roi_labels))
                .label("Show ROI Labels")
                .show(ui)
                .value()
                .is_some();
            let band_changed = Checkbox::new(Bind::bound(&mut show_uncertainty_band))
                .label("Show Uncertainty Band")
                .show(ui)
                .value()
                .is_some();
            if cursor_changed || labels_changed || band_changed {
                let mut s = ctx.core.settings.write_settings();
                s.temp.spectrum_view_emission_lines_to_cursor = show_cursor_emissions;
                s.temp.spectrum_view_show_roi_labels = show_roi_labels;
                s.temp.spectrum_view_show_uncertainty_band = show_uncertainty_band;
            }

            ui.add_space(4.0);
            let prev_tabbed = tabbed;
            ui.horizontal_wrapped(|ui| {
                Text::new("View Mode:").shade(Shade::Muted).show(ui);
                ui.push_id("inspector_spectrum_mode", |ui| {
                    let entries = [Entry::new(false, "Combined"), Entry::new(true, "Tabbed")];
                    Segmented::new("View Mode", Bind::bound(&mut tabbed), &entries)
                        .layout(SegmentedLayout::Row)
                        .show(ui);
                });
            });
            if tabbed != prev_tabbed {
                ctx.core
                    .settings
                    .write_settings()
                    .plotting
                    .tabbed_spectrum_view = tabbed;
                actions.push(GuiAction::Command(Box::new(
                    AppCommand::SetTabbedSpectrumView(tabbed),
                )));
                ctx.spectrum_screen.set_mode(if tabbed {
                    PlotMode::Tabbed
                } else {
                    PlotMode::Combined
                });
            }
        });
    });
}

fn render_combined_spectra_inspector(
    ui: &mut egui::Ui,
    ctx: &mut InspectorContext<'_>,
    actions: &mut Vec<GuiAction>,
) {
    let sm = ctx.core.spectrum_manager();
    let total = sm.spectrum_registry.len();
    if total == 0 {
        render_empty_state(
            ui,
            "No spectra loaded",
            "Import a spectrum or connect a detector to inspect properties.",
        );
        return;
    }

    let visible = sm
        .spectrum_registry
        .values()
        .filter(|s| s.show_in_plot)
        .count();
    let calibrated = sm
        .spectrum_registry
        .values()
        .filter(|s| s.calibrated)
        .count();
    let total_rois: usize = sm.spectrum_registry.values().map(|s| s.rois.len()).sum();
    let mut names: Vec<String> = sm.spectrum_registry.keys().cloned().collect();
    names.sort();

    ui.add(egui::Label::new(egui::RichText::new("Combined Spectra").heading()).wrap());
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        Badge::new(format!("{total} loaded"))
            .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
            .show(ui);
        if visible < total {
            Badge::new(format!("{visible} visible"))
                .variant(Variant::look(Emphasis::Soft, Tone::Warn))
                .show(ui);
        }
    });
    ui.add_space(4.0);

    ui.push_id("inspector_combined_spectra_stack", |ui| {
        render_spectrum_display_section(ui, ctx, actions);

        Section::new("Overview").show(ui, |ui, _| {
            ui.add_space(4.0);
            egui::Grid::new("inspector_combined_spectra_meta")
                .num_columns(2)
                .striped(true)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    kv_row(ui, "Loaded Spectra", &total.to_string());
                    kv_row(ui, "Visible", &format!("{visible} / {total}"));
                    kv_row(ui, "Calibrated", &format!("{calibrated} / {total}"));
                    kv_row(ui, "Total ROIs", &total_rois.to_string());
                });
        });

        Section::new("Inspect Spectrum").show(ui, |ui, _| {
            ui.add_space(4.0);
            for name in &names {
                if Button::new(name.clone())
                    .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                    .sizing(Sizing::Fill)
                    .show(ui)
                    .clicked()
                {
                    actions.push(GuiAction::SetSelection(SelectionContext::Spectrum(
                        name.clone(),
                    )));
                }
            }
        });
    });
}

fn render_spectrum_inspector(
    ui: &mut egui::Ui,
    name: &str,
    ctx: &mut InspectorContext<'_>,
    actions: &mut Vec<GuiAction>,
) {
    let show_combined_back = !ctx.core.settings.read_settings().plotting.tabbed_spectrum_view
        && ctx.core.spectrum_manager().spectrum_registry.len() > 1;
    let Some(spec) = ctx.core.spectrum_manager().spectrum_registry.get(name) else {
        render_empty_state(
            ui,
            "Spectrum no longer available",
            "The selected spectrum was removed or closed.",
        );
        return;
    };

    if show_combined_back {
        if Button::new("← All Spectra")
            .variant(Variant::look(Emphasis::Ghost, Tone::Neutral))
            .show(ui)
            .clicked()
        {
            actions.push(GuiAction::SetSelection(SelectionContext::CombinedSpectra));
        }
        ui.add_space(2.0);
    }

    ui.add(egui::Label::new(egui::RichText::new(format!("Spectrum: {name}")).heading()).wrap());
    ui.add_space(2.0);
    if spec.calibrated {
        Badge::new("Calibrated")
            .variant(Variant::look(Emphasis::Soft, Tone::Good))
            .show(ui);
    } else {
        Badge::new("Uncalibrated")
            .variant(Variant::look(Emphasis::Soft, Tone::Warn))
            .show(ui);
    }
    ui.add_space(4.0);

    let fg_counts: f64 = spec
        .foreground
        .as_ref()
        .map_or(0.0, |d| d.y_axis.iter().sum());
    let live_time = spec
        .foreground
        .as_ref()
        .map_or_else(|| "-".to_owned(), |d| format!("{:.1} s", d.live_time));
    let cal_summary = if spec.calibrated {
        spec.calibration_coefficients.as_ref().map_or_else(
            || "Calibrated".to_owned(),
            |c| format!("Calibrated ({} coeffs)", c.len()),
        )
    } else {
        "Uncalibrated".to_owned()
    };

    let cal_coeffs = spec.calibration_coefficients.clone();
    let spec_remark = spec.remark.clone();
    let spec_channels = spec.channels;
    let has_background = spec.background.is_some();
    let background_label = spec.background.as_ref().map_or_else(
        || "None".to_owned(),
        |b| {
            b.spectrum_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Loaded")
                .to_owned()
        },
    );
    let current_instrument_key = spec
        .instrument
        .as_ref()
        .map(|i| i.name.clone())
        .or_else(|| spec.instrument_model.clone());
    let loaded_bkg_candidates: Vec<String> = {
        let mut list: Vec<String> = ctx
            .core
            .spectrum_manager()
            .spectrum_registry
            .iter()
            .filter(|(k, s)| {
                k.as_str() != name && s.channels == spec_channels && s.foreground.is_some()
            })
            .map(|(k, _)| k.clone())
            .collect();
        list.sort();
        list
    };
    let library_bkg_candidates: Vec<(String, std::path::PathBuf)> = {
        let mut list: Vec<(String, std::path::PathBuf)> = ctx
            .core
            .io_manager()
            .file_index
            .spectrum
            .paths()
            .filter_map(|p| {
                let stem = p.file_stem()?.to_string_lossy().into_owned();
                Some((stem, p.clone()))
            })
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    };
    let mut library_instruments = ctx
        .core
        .io_manager()
        .unique_instrument_library
        .get_instrument_names();
    library_instruments.sort();
    let all_spectrum_names: Vec<String> = ctx
        .core
        .spectrum_manager()
        .spectrum_registry
        .keys()
        .cloned()
        .collect();

    ui.push_id("inspector_spectrum_stack", |ui| {
        render_spectrum_display_section(ui, ctx, actions);

        Section::new("Metadata & Calibration").show(ui, |ui, _| {
            ui.add_space(4.0);
            egui::Grid::new("inspector_spectrum_meta")
                .num_columns(2)
                .striped(true)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    kv_row(ui, "Channels", &spec.channels.to_string());
                    kv_row(ui, "Total Counts", &format!("{fg_counts:.0}"));
                    kv_row(ui, "Live Time", &live_time);
                    kv_row(ui, "Background", &background_label);
                    kv_row(ui, "Calibration", &cal_summary);
                    kv_row(ui, "ROIs", &spec.rois.len().to_string());
                    if let Some(model) = &spec.instrument_model {
                        kv_row(ui, "Instrument", model);
                    }
                });

            ui.add_space(6.0);
            Divider::horizontal().show(ui);
            ui.add_space(6.0);

            // Inline Spectrum Name editing (right-to-left keeps Rename button inside panel bounds)
            let name_draft_id = ui.scope_id().with(("inspector_spec_name", name));
            let mut name_draft: String = ui
                .data(|d| d.get_temp::<String>(name_draft_id))
                .unwrap_or_else(|| name.to_owned());
            Text::new("Spectrum Name").shade(Shade::Muted).show(ui);
            let trimmed_name = name_draft.trim().to_owned();
            let can_rename = !trimmed_name.is_empty()
                && trimmed_name != name
                && !all_spectrum_names.iter().any(|k| k == &trimmed_name);
            let mut do_rename = false;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if Button::new("Rename")
                    .variant(Variant::SECONDARY)
                    .enabled(can_rename)
                    .show(ui)
                    .clicked()
                {
                    do_rename = true;
                }
                let name_resp = TextField::new("Spectrum Name", Bind::bound(&mut name_draft))
                    .sizing(Sizing::FillWidth)
                    .show(ui);
                if can_rename
                    && name_resp.response.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    do_rename = true;
                }
            });
            if do_rename {
                let new_name = name_draft.trim().to_owned();
                actions.push(GuiAction::Command(Box::new(AppCommand::RenameSpectrum {
                    current_name: name.to_owned(),
                    new_name: new_name.clone(),
                })));
                actions.push(GuiAction::SetSelection(SelectionContext::Spectrum(new_name)));
            }
            ui.data_mut(|d| d.insert_temp(name_draft_id, name_draft));

            ui.add_space(6.0);
            // Multiline Remark editing
            let remark_draft_id = ui.scope_id().with(("inspector_spec_remark", name));
            let remark_synced_id = ui.scope_id().with(("inspector_spec_remark_synced", name));
            let last_synced: Option<String> = ui.data(|d| d.get_temp(remark_synced_id));
            let mut remark_draft: String = if last_synced.as_deref() == Some(spec_remark.as_str()) {
                ui.data(|d| d.get_temp::<String>(remark_draft_id))
                    .unwrap_or_else(|| spec_remark.clone())
            } else {
                ui.data_mut(|d| d.insert_temp(remark_synced_id, spec_remark.clone()));
                spec_remark.clone()
            };
            Text::new("Remark").shade(Shade::Muted).show(ui);
            ui.add(
                egui::TextEdit::multiline(&mut remark_draft)
                    .id_salt(("inspector_remark_multiline", name))
                    .desired_rows(3)
                    .desired_width(ui.available_width())
                    .hint_text("Add remark..."),
            );
            let remark_dirty = remark_draft != spec_remark;
            if remark_dirty
                && Button::new("Save Remark")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
            {
                actions.push(GuiAction::Command(Box::new(
                    AppCommand::SetSpectrumRemark {
                        name: name.to_owned(),
                        remark: remark_draft.clone(),
                    },
                )));
                ui.data_mut(|d| d.insert_temp(remark_synced_id, remark_draft.clone()));
            }
            ui.data_mut(|d| d.insert_temp(remark_draft_id, remark_draft));

            // Inline editable Calibration coefficients (a0, a1, a2, ... ascending power order)
            ui.add_space(6.0);
            let cal_formatted = format_calibration_lines(cal_coeffs.as_deref());
            let cal_draft_id = ui.scope_id().with(("inspector_cal_draft", name));
            let cal_synced_id = ui.scope_id().with(("inspector_cal_synced", name));
            let cal_err_id = ui.scope_id().with(("inspector_cal_err", name));
            let last_cal_synced: Option<String> = ui.data(|d| d.get_temp(cal_synced_id));
            let mut cal_draft: String = if last_cal_synced.as_deref() == Some(cal_formatted.as_str())
            {
                ui.data(|d| d.get_temp::<String>(cal_draft_id))
                    .unwrap_or_else(|| cal_formatted.clone())
            } else {
                ui.data_mut(|d| {
                    d.insert_temp(cal_synced_id, cal_formatted.clone());
                    d.insert_temp(cal_err_id, Option::<String>::None);
                });
                cal_formatted.clone()
            };
            Text::new("Calibration Coefficients")
                .shade(Shade::Muted)
                .show(ui);
            ui.add(
                egui::TextEdit::multiline(&mut cal_draft)
                    .id_salt(("inspector_cal_multiline", name))
                    .code_editor()
                    .desired_rows(3)
                    .desired_width(ui.available_width())
                    .hint_text("a0 = 0.0\na1 = 1.0"),
            );
            let cal_dirty = cal_draft != cal_formatted;
            if cal_dirty {
                if Button::new("Apply Calibration")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    match parse_calibration_lines(&cal_draft) {
                        Ok(coeffs) => {
                            actions.push(GuiAction::Command(Box::new(
                                AppCommand::CalibrateSpectrum {
                                    name: name.to_owned(),
                                    coefficients: coeffs,
                                },
                            )));
                            ui.data_mut(|d| {
                                d.insert_temp(cal_err_id, Option::<String>::None);
                                d.insert_temp(cal_synced_id, cal_draft.clone());
                            });
                        }
                        Err(err) => {
                            ui.data_mut(|d| d.insert_temp(cal_err_id, Some(err)));
                        }
                    }
                }
            }
            if let Some(err) = ui.data(|d| d.get_temp::<Option<String>>(cal_err_id)).flatten() {
                Text::new(err).shade(Shade::Muted).show(ui);
            }
            ui.data_mut(|d| d.insert_temp(cal_draft_id, cal_draft));

            // Instrument selector (clamped to available width so it never clips)
            ui.add_space(6.0);
            Text::new("Instrument").shade(Shade::Muted).show(ui);
            let mut selected_instr = current_instrument_key.clone();
            let mut instr_options: Vec<(Option<String>, String)> =
                vec![(None, "None".to_owned())];
            for key in &library_instruments {
                instr_options.push((Some(key.clone()), key.clone()));
            }
            if let Some(cur) = &current_instrument_key
                && !library_instruments.iter().any(|k| k == cur)
            {
                instr_options.push((Some(cur.clone()), cur.clone()));
            }
            let instr_w = ui.available_width().max(96.0);
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "inspector_spectrum_instrument",
                &mut selected_instr,
                instr_options.iter().map(|(k, l)| (k.clone(), l.as_str())),
            )
            .a11y_label("Spectrum instrument")
            .width(instr_w)
            .show(ui);
            if current_instrument_key.is_some()
                && Button::new("Clear Instrument")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
            {
                selected_instr = None;
            }
            if selected_instr != current_instrument_key {
                actions.push(GuiAction::Command(Box::new(
                    AppCommand::SetSpectrumInstrumentFromLibrary {
                        spectrum_name: name.to_owned(),
                        instrument_key: selected_instr,
                    },
                )));
            }
        });

        Section::new("Background").show(ui, |ui, _| {
            ui.push_id("inspector_sec_bkg_continuum", |ui| {
                if has_background {
                    Text::new(format!("Attached: {background_label}"))
                        .shade(Shade::Muted)
                        .show(ui);
                    ui.add_space(2.0);
                }

                // Background source assignment: loaded spectra, Data Library spectra, Import, Clear
                let full_w = ui.available_width().max(96.0);
                if !loaded_bkg_candidates.is_empty() {
                    let mut picked_bkg: Option<String> = None;
                    let mut bkg_options: Vec<(Option<String>, String)> =
                        vec![(None, "Attach loaded spectrum...".to_owned())];
                    for cand in &loaded_bkg_candidates {
                        bkg_options.push((Some(cand.clone()), cand.clone()));
                    }
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "inspector_bkg_select_loaded",
                        &mut picked_bkg,
                        bkg_options.iter().map(|(k, l)| (k.clone(), l.as_str())),
                    )
                    .a11y_label("Select loaded spectrum as background")
                    .width(full_w)
                    .show(ui);
                    if let Some(source_name) = picked_bkg {
                        actions.push(GuiAction::Command(Box::new(
                            AppCommand::SetSpectrumBackgroundFromLoaded {
                                target_name: name.to_owned(),
                                source_name,
                            },
                        )));
                    }
                }
                if !library_bkg_candidates.is_empty() {
                    let mut picked_lib: Option<usize> = None;
                    let mut lib_options: Vec<(Option<usize>, String)> =
                        vec![(None, "Attach from Data Library...".to_owned())];
                    for (idx, (stem, _)) in library_bkg_candidates.iter().enumerate() {
                        lib_options.push((Some(idx), stem.clone()));
                    }
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "inspector_bkg_select_library",
                        &mut picked_lib,
                        lib_options.iter().map(|(k, l)| (*k, l.as_str())),
                    )
                    .a11y_label("Select Data Library spectrum as background")
                    .width(full_w)
                    .show(ui);
                    if let Some(idx) = picked_lib
                        && let Some((_, path)) = library_bkg_candidates.get(idx)
                    {
                        actions.push(GuiAction::Command(Box::new(
                            AppCommand::ImportSpectrumBackgroundFile {
                                target_name: name.to_owned(),
                                path: path.clone(),
                            },
                        )));
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    if Button::new("Import Bkg...")
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        actions.push(GuiAction::OpenImportBackgroundDialog(name.to_owned()));
                    }
                    if Button::new("Clear Bkg")
                        .variant(Variant::SECONDARY)
                        .enabled(has_background)
                        .show(ui)
                        .clicked()
                    {
                        actions.push(GuiAction::Command(Box::new(
                            AppCommand::ClearSpectrumBackground {
                                name: name.to_owned(),
                            },
                        )));
                    }
                });
                ui.add_space(4.0);
                Divider::horizontal().show(ui);
                ui.add_space(4.0);

                let plot_state = match ctx.spectrum_screen.mode {
                    PlotMode::Combined => &mut ctx.spectrum_screen.combined,
                    PlotMode::Tabbed => ctx
                        .spectrum_screen
                        .tabs
                        .get_mut(name)
                        .unwrap_or(&mut ctx.spectrum_screen.combined),
                };
                let mut new_mode = plot_state.bkg_mode;
                ui.horizontal_wrapped(|ui| {
                    Text::new("Mode:").shade(Shade::Muted).show(ui);
                    let mode_w = ui.available_width().clamp(96.0, 200.0);
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "inspector_bkg_mode",
                        &mut new_mode,
                        luracs_egui_kit::spectrum_plot::BkgDisplayMode::ALL
                            .into_iter()
                            .map(|m| (m, m.label())),
                    )
                    .a11y_label("Background mode")
                    .width(mode_w)
                    .show(ui);
                });
                if new_mode != plot_state.bkg_mode {
                    let mut cmds = Vec::new();
                    luracs_egui_kit::spectrum_plot::set_bkg_mode(
                        plot_state,
                        ctx.core.spectrum_manager(),
                        Some(ctx.core.roi_manager()),
                        new_mode,
                        &mut cmds,
                    );
                    for cmd in cmds {
                        actions.push(GuiAction::Command(Box::new(cmd)));
                    }
                }

                let mode = plot_state.bkg_mode;
                let last_eval = plot_state.last_bkg_eval(name);
                let can_create_net = mode != luracs_egui_kit::spectrum_plot::BkgDisplayMode::None;
                let prev_signed = plot_state.bkg_options.signed_subtract;
                let create_net =
                    luracs_egui_kit::widgets::spectrum_bkg_options::render_bkg_options_controls(
                        ui,
                        mode,
                        &mut plot_state.bkg_options,
                        last_eval.as_ref(),
                        can_create_net,
                    );
                if plot_state.bkg_options.signed_subtract != prev_signed {
                    plot_state.request_reset();
                }
                if create_net {
                    let mut cmds = Vec::new();
                    luracs_egui_kit::spectrum_plot::emit_hard_background_subtraction(
                        plot_state,
                        ctx.core.spectrum_manager(),
                        name,
                        &mut cmds,
                    );
                    for cmd in cmds {
                        actions.push(GuiAction::Command(Box::new(cmd)));
                    }
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_clients::link::MockLink;
    use luracs_clients::{
        ConnectedDriver, ConnectionType, DeviceAddress, DeviceDriver, DeviceError, DeviceInfo,
        DeviceKind, PollConfig, WrappedRealTimePackage, WrappedSpectrumPackage,
        WrappedStatusPackage, register_driver,
    };
    use luracs_core::logging::LogBuffer;
    use luracs_core::settings::{PathOverrides, Paths, Settings};
    use luracs_core::spectrogram::SpectrogramState;
    use luracs_core::theme::ColorScheme;
    use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};

    use super::*;
    use crate::app::EguiApp;

    struct InspectorMockDriver(DeviceInfo);

    struct TempDirGuard(PathBuf);

    #[test]
    fn inspector_renders_all_selection_variants_and_handles_deleted_entities() {
        let dir = TempDirGuard::new("all_variants");

        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.0.join("cfg"))
                .appdata(dir.0.join("app"))
                .last_opened_dir(dir.0.clone()),
        )
        .expect("build test paths");
        let settings = Arc::new(std::sync::RwLock::new(
            Settings::builder()
                .paths(paths)
                .build()
                .expect("build settings"),
        ));
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.0.join("app").join("unique_instrument_library"),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .expect("spectrum manager");
        sm.create_spectrum("SpecA", 1024, None, false)
            .expect("create SpecA");

        let io = IoManager::from_settings(&settings.read_settings());
        let mut rm = RunManager::new(8, PollConfig::default()).expect("run manager");

        register_driver("InspectorDummy", |addr, conn| {
            let name = match addr {
                DeviceAddress::Other(s) => s,
                _ => "DetA".to_owned(),
            };
            Ok(ConnectedDriver {
                driver: Box::new(InspectorMockDriver(DeviceInfo {
                    name,
                    model: "InspectorDummy".to_owned(),
                    kind: DeviceKind::Mock,
                    channels: 1024,
                    connection_type: conn,
                    supported_settings: Vec::new(),
                    settings_schema: Vec::new(),
                })),
                link: Box::new(MockLink::usb_mock("MOCK:InspectorDet")),
            })
        });
        let jh = rm.add_device(
            DeviceAddress::Other("DetA".to_owned()),
            DeviceKind::Custom("InspectorDummy".to_owned()),
            ConnectionType::Usb,
        );
        rm.runtime_handle().block_on(jh).expect("join add_device");
        let det_name = rm
            .list_devices()
            .into_iter()
            .next()
            .expect("connected mock detector");

        let mut sg = SpectrogramManager::new();
        sg.spectrogram_registry.insert("SgA".to_owned());

        let log_buffer = Arc::new(LogBuffer::new(100));
        let mut app = EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer);

        app.gui
            .pending_commands
            .push(AppCommand::AddAndFitRoi(Box::new(
                luracs_core::NewRoi::new(100.0, 200.0),
            )));
        app.core.tick(&mut app.gui);
        let roi_tag = app
            .core
            .roi_manager()
            .registry()
            .keys()
            .next()
            .expect("seeded ROI")
            .clone();

        app.gui.spectrogram_data.insert(
            "SgA".to_owned(),
            Arc::new(WrappedSpectrogramData {
                db_name: "SgA".to_owned(),
                instrument: "MockDet".to_owned(),
                calibration_coefficients: vec![0.0, 1.0],
                start_date: 0.0,
                duration: 42.0,
                concat: 1,
                spect_channels: 1024,
                save_interval: 1.0,
                latest_spectrum: None,
                spectrogram: Vec::new(),
                timestamp_deque: Vec::new(),
                time_delta: 0.0,
                estimated_dose: 0.12,
                status: SpectrogramState::Active,
                gps_queue: Vec::new(),
                count_rate_queue: Vec::new(),
                dose_rate_queue: Vec::new(),
            }),
        );
        app.gui.devices_tab.on_device_connected(&det_name);
        app.gui.devices_tab.on_status_updated(
            &det_name,
            &WrappedStatusPackage {
                temperature: 23.4,
                battery: Some(91),
                charging: false,
                voltage: 12.1,
                device_state: Some(DeviceState::Connected),
                ..Default::default()
            },
        );

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );

        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Inspector);
        harness.run();

        // 1. None
        harness.state_mut().gui.workbench.selection = SelectionContext::None;
        harness.run();
        assert!(harness.query_by_label("No selection").is_some());

        // 2. Spectrum (existing)
        harness.state_mut().gui.workbench.selection = SelectionContext::Spectrum("SpecA".into());
        harness.run();
        assert!(harness.query_by_label("Show Cursor Emissions").is_some());
        assert!(harness.query_by_label("Show ROI Labels").is_some());
        assert!(harness.query_all_by_label("Calibration").next().is_some());
        assert!(harness.query_by_label("Derivatives").is_none());

        // 3. ROI (existing)
        harness.state_mut().gui.workbench.selection = SelectionContext::Roi {
            spectrum: "SpecA".into(),
            roi_tag,
        };
        harness.run();
        assert!(harness.query_by_label("Copy").is_some());
        assert!(harness.query_by_label("Edit").is_some());
        assert!(harness.query_by_label("Refit").is_some());
        assert!(harness.query_by_label("Delete").is_some());

        // 4. Spectrogram (existing)
        harness.state_mut().gui.workbench.selection = SelectionContext::Spectrogram("SgA".into());
        harness.run();
        assert!(harness.query_by_label("Auto").is_some());
        assert!(harness.query_by_label("Time Selector").is_some());
        assert!(harness.query_by_label("Show Break Lines").is_some());
        assert!(harness.query_by_label("Show Date on Y").is_some());
        assert!(harness.query_by_label("Pause Visual Updates").is_some());

        // 5. Map
        harness.state_mut().gui.workbench.selection = SelectionContext::Map;
        harness.run();
        assert!(harness.query_by_label("Track Current Location").is_some());
        assert!(harness.query_by_label("Move to Current").is_some());
        assert!(harness.query_by_label("Track Start").is_some());
        assert!(harness.query_by_label("Track End").is_some());

        // 6. Detector (existing)
        harness.state_mut().gui.workbench.selection = SelectionContext::Detector(det_name);
        harness.run();
        assert!(harness.query_by_label("Start Acquisition").is_some());
        assert!(harness.query_by_label("Stop Acquisition").is_some());
        assert!(harness.query_by_label("Reset Spectrum").is_some());
        assert!(harness.query_by_label("Disconnect").is_some());
        assert!(harness.query_by_label("Detector Settings...").is_some());

        // 7-10. Deleted / missing entities must render graceful empty states without panicking.
        let missing_cases = [
            (
                SelectionContext::Spectrum("MissingSpec".into()),
                "Spectrum no longer available",
            ),
            (
                SelectionContext::Roi {
                    spectrum: "SpecA".into(),
                    roi_tag: "MissingRoi".into(),
                },
                "ROI no longer available",
            ),
            (
                SelectionContext::Roi {
                    spectrum: "MissingSpec".into(),
                    roi_tag: "MissingRoi".into(),
                },
                "ROI no longer available",
            ),
            (
                SelectionContext::Spectrogram("MissingSg".into()),
                "Spectrogram no longer available",
            ),
            (
                SelectionContext::Detector("MissingDet".into()),
                "Detector no longer connected",
            ),
        ];

        for (selection, expected_msg) in missing_cases {
            harness.state_mut().gui.workbench.selection = selection;
            harness.run();
            assert!(
                harness.query_by_label(expected_msg).is_some(),
                "expected graceful empty-state label {expected_msg:?}"
            );
        }
    }

    #[test]
    fn roi_lifecycle_combined_row_selection_and_inspector_actions() {
        let dir = TempDirGuard::new("roi_lifecycle_actions");

        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.0.join("cfg"))
                .appdata(dir.0.join("app"))
                .last_opened_dir(dir.0.clone()),
        )
        .expect("build test paths");
        let settings = Arc::new(std::sync::RwLock::new(
            Settings::builder()
                .paths(paths)
                .build()
                .expect("build settings"),
        ));
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.0.join("app").join("unique_instrument_library"),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .expect("spectrum manager");
        sm.create_spectrum("SpecA", 256, None, false)
            .expect("create SpecA");
        sm.create_spectrum("SpecB", 256, None, false)
            .expect("create SpecB");

        let io = IoManager::from_settings(&settings.read_settings());
        let rm = RunManager::new(8, PollConfig::default()).expect("run manager");
        let mut sg = SpectrogramManager::new();
        sg.spectrogram_registry.insert("Sg1".to_owned());
        sg.spectrogram_registry.insert("Sg2".to_owned());
        let log_buffer = Arc::new(LogBuffer::new(100));
        let mut app = EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer);

        app.gui
            .pending_commands
            .push(AppCommand::AddAndFitRoi(Box::new(
                luracs_core::NewRoi::new(50.0, 120.0),
            )));
        app.core.tick(&mut app.gui);
        let roi_tag = app
            .core
            .roi_manager()
            .registry()
            .keys()
            .next()
            .expect("seeded ROI")
            .clone();

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );

        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Inspector);
        harness.run();

        // 1. Select ROI then deselect -> transitions back to SelectionContext::Spectrum("SpecA").
        harness
            .state_mut()
            .gui
            .pending_commands
            .push(AppCommand::SelectRoi(Some(roi_tag.clone())));
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Roi {
                spectrum: "SpecA".to_owned(),
                roi_tag: roi_tag.clone(),
            }
        );

        harness
            .state_mut()
            .gui
            .pending_commands
            .push(AppCommand::SelectRoi(None));
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::CombinedSpectra
        );

        // 2. Combined-mode ROI row click for non-first spectrum ("SpecB") must NOT be clobbered.
        let ctx = harness.ctx.clone();
        {
            let app = harness.state_mut();
            app.gui.handle_gui_actions(
                &ctx,
                &app.core,
                vec![
                    GuiAction::Command(Box::new(AppCommand::SelectRoi(Some(roi_tag.clone())))),
                    GuiAction::SetSelection(SelectionContext::Roi {
                        spectrum: "SpecB".to_owned(),
                        roi_tag: roi_tag.clone(),
                    }),
                ],
            );
        }
        harness.run();
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Roi {
                spectrum: "SpecB".to_owned(),
                roi_tag: roi_tag.clone(),
            }
        );

        // 3. Clicking Inspector "Refit" runs without panic and keeps ROI selected.
        harness.get_by_label("Refit").click();
        harness.run();
        assert!(
            harness
                .state()
                .core
                .roi_manager()
                .get_roi(&roi_tag)
                .is_some()
        );

        // 4. Clicking Inspector "Edit" opens RoiEditDraft on SpectrumScreen and focuses Spectrum.
        harness.get_by_label("Edit").click();
        harness.run();
        assert!(
            harness.state().gui.spectrum_screen.has_open_modal(),
            "clicking Inspector Edit must open RoiEditDraft on SpectrumScreen"
        );
        assert_eq!(
            harness
                .state()
                .gui
                .spectrum_screen
                .combined
                .roi_view
                .edit_draft
                .as_ref()
                .map(|d| d.tag.as_str()),
            Some(roi_tag.as_str())
        );
        // Clear the draft (headless mode has no wgpu Plot1D to render the modal) so Inspector is interactive again.
        harness
            .state_mut()
            .gui
            .spectrum_screen
            .combined
            .roi_view
            .edit_draft = None;
        harness.run();
        assert!(!harness.state().gui.spectrum_screen.has_open_modal());

        // 5. Clicking Inspector "Delete" removes the ROI and transitions back to Spectrum("SpecA").
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Inspector);
        harness.run();
        harness.get_by_label("Delete").click();
        harness.run();
        harness.run();
        assert!(
            harness
                .state()
                .core
                .roi_manager()
                .get_roi(&roi_tag)
                .is_none(),
            "clicking Inspector Delete must remove the ROI"
        );
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::CombinedSpectra,
            "deleting the inspected ROI in Combined mode with multiple spectra must fall back to CombinedSpectra"
        );

        // 6. Switching selected_spectrogram inside an already-focused Spectrogram updates selection.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Spectrogram);
        harness.run();
        harness
            .state_mut()
            .gui
            .spectrogram_screen
            .selected_spectrogram = Some("Sg2".to_owned());
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Spectrogram("Sg2".to_owned())
        );

        // 7. DetectorsTab row highlight clears when SelectionContext leaves Detector.
        harness.state_mut().gui.workbench.selection = SelectionContext::Detector("DetX".into());
        harness.run();
        assert_eq!(
            harness.state().gui.devices_tab.selected_device(),
            Some("DetX")
        );
        harness.state_mut().gui.workbench.selection = SelectionContext::Map;
        harness.run();
        assert_eq!(harness.state().gui.devices_tab.selected_device(), None);
    }

    #[test]
    fn selection_context_updates_on_roi_and_panel_focus_without_clobbering_roi() {
        let dir = TempDirGuard::new("selection_sync");

        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.0.join("cfg"))
                .appdata(dir.0.join("app"))
                .last_opened_dir(dir.0.clone()),
        )
        .expect("build test paths");
        let settings = Arc::new(std::sync::RwLock::new(
            Settings::builder()
                .paths(paths)
                .build()
                .expect("build settings"),
        ));
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.0.join("app").join("unique_instrument_library"),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .expect("spectrum manager");
        sm.create_spectrum("SpecSync", 1024, None, false)
            .expect("create SpecSync");

        let io = IoManager::from_settings(&settings.read_settings());
        let rm = RunManager::new(8, PollConfig::default()).expect("run manager");
        let sg = SpectrogramManager::new();
        let log_buffer = Arc::new(LogBuffer::new(100));
        let mut app = EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer);

        app.gui
            .pending_commands
            .push(AppCommand::AddAndFitRoi(Box::new(
                luracs_core::NewRoi::new(100.0, 200.0),
            )));
        app.core.tick(&mut app.gui);
        let roi_tag = app
            .core
            .roi_manager()
            .registry()
            .keys()
            .next()
            .expect("seeded ROI")
            .clone();

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        // Focusing Map sets SelectionContext::Map.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Map);
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Map
        );

        // Selecting an ROI via AppCommand sets SelectionContext::Roi.
        harness
            .state_mut()
            .gui
            .pending_commands
            .push(AppCommand::SelectRoi(Some(roi_tag.clone())));
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Roi {
                spectrum: "SpecSync".to_owned(),
                roi_tag: roi_tag.clone(),
            }
        );

        // Focusing Spectrum while inspecting an ROI must NOT clobber the active ROI selection.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Spectrum);
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Roi {
                spectrum: "SpecSync".to_owned(),
                roi_tag,
            }
        );

        // Clearing selection and focusing Map -> Spectrum selects SpecSync.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Map);
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Map
        );

        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Spectrum);
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Spectrum("SpecSync".to_owned())
        );
    }

    #[test]
    fn spectrum_created_renamed_and_removed_events_keep_inspector_selection_synced() {
        let dir = TempDirGuard::new("inspector_spectrum_events");
        let app = crate::app::tests::make_headless_app(&dir.0);
        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        // Focus Deconvolution (not Spectrum) while selection is None.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Deconvolution);
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::None
        );

        // Creating a spectrum via AppCommand immediately updates Inspector selection even though Deconvolution is focused.
        let x_axis = ndarray::Array1::from_iter((0..64).map(|i| i as f64 * 10.0));
        let y_axis = ndarray::Array1::from_elem(64, 5.0);
        harness
            .state_mut()
            .gui
            .pending_commands
            .push(AppCommand::CreateDeconvolvedSpectrum {
                name: "Raysid-Eu152".into(),
                source_name: None,
                channels: 64,
                x_axis,
                data: luracs_domain::SpectrumData {
                    y_axis,
                    channels: 64,
                    total_counts: 320,
                    live_time: 1.0,
                    real_time: None,
                    avg_dose_rate: None,
                    avg_cps: None,
                    start_date: None,
                    end_date: None,
                    spectrum_name: Some("Raysid-Eu152".into()),
                    instrument: None,
                },
            });
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Spectrum("Raysid-Eu152".into())
        );

        // Removing the spectrum via AppCommand clears Inspector selection cleanly.
        harness
            .state_mut()
            .gui
            .pending_commands
            .push(AppCommand::RemoveSpectrum {
                name: "Raysid-Eu152".into(),
            });
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::None
        );
    }

    #[test]
    fn test_kittest_combined_mode_shows_overview_and_spectrum_picker() {
        let dir = TempDirGuard::new("combined_overview");
        let app = crate::app::tests::make_headless_app(&dir.0);
        // Ensure Combined mode (tabbed_spectrum_view = false) before adding spectra.
        app.core
            .settings
            .write_settings()
            .plotting
            .tabbed_spectrum_view = false;

        let mut harness = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        // Add two spectra via AppCommand so SpectrumCreated events drive selection.
        for name in ["AlphaSpec", "BetaSpec"] {
            let x_axis = ndarray::Array1::from_iter((0..16).map(|i| f64::from(i) * 10.0));
            let y_axis = ndarray::Array1::from_elem(16, 5.0);
            harness
                .state_mut()
                .gui
                .pending_commands
                .push(AppCommand::CreateDeconvolvedSpectrum {
                    name: name.into(),
                    source_name: None,
                    channels: 16,
                    x_axis,
                    data: luracs_domain::SpectrumData {
                        y_axis,
                        channels: 16,
                        total_counts: 80,
                        live_time: 10.0,
                        real_time: Some(10.0),
                        avg_dose_rate: None,
                        avg_cps: None,
                        start_date: None,
                        end_date: None,
                        spectrum_name: Some(name.into()),
                        instrument: None,
                    },
                });
        }
        harness.run();

        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::CombinedSpectra
        );
        assert!(harness.query_by_label("Combined Spectra").is_some());
        assert!(harness.query_by_label("2 loaded").is_some());
        assert!(harness.query_by_label("BetaSpec").is_some());

        // Clicking a spectrum in the Combined overview inspects that single spectrum.
        harness.get_by_label("BetaSpec").click();
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Spectrum("BetaSpec".into())
        );
        assert!(harness.query_by_label("Spectrum: BetaSpec").is_some());
        assert!(harness.query_by_label("← All Spectra").is_some());

        // Clicking "← All Spectra" returns to the Combined overview.
        harness.get_by_label("← All Spectra").click();
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::CombinedSpectra
        );

        // Switching to Tabbed mode selects an individual spectrum; switching back to Combined restores CombinedSpectra.
        harness
            .state_mut()
            .core
            .settings
            .write_settings()
            .plotting
            .tabbed_spectrum_view = true;
        harness.run();
        assert!(matches!(
            harness.state().gui.workbench.selection,
            SelectionContext::Spectrum(_)
        ));

        harness
            .state_mut()
            .core
            .settings
            .write_settings()
            .plotting
            .tabbed_spectrum_view = false;
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::CombinedSpectra
        );

        // Removing one spectrum leaves a single spectrum -> transitions to SelectionContext::Spectrum.
        harness
            .state_mut()
            .gui
            .pending_commands
            .push(AppCommand::RemoveSpectrum {
                name: "BetaSpec".into(),
            });
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.selection,
            SelectionContext::Spectrum("AlphaSpec".into())
        );
    }

    #[async_trait::async_trait]
    impl DeviceDriver for InspectorMockDriver {
        fn info(&self) -> DeviceInfo {
            self.0.clone()
        }

        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Ok(WrappedRealTimePackage::default())
        }

        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: ndarray::Array1::zeros(self.0.channels),
                ..Default::default()
            })
        }

        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "luracs_workbench_inspector_{label}_{}",
                std::process::id()
            ));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).expect("create temp test directory");
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }
}

#[cfg(test)]
mod calibration_edit_tests {
    use super::*;

    #[test]
    fn calibration_lines_roundtrip_highest_degree_first() {
        // Highest-degree first: a2*x^2 + a1*x + a0
        let coeffs = [0.000_370_5, 2.369_497_5, 4.258_308_9];
        let text = format_calibration_lines(Some(&coeffs));
        assert!(text.contains("a0 = 4.2583089"));
        assert!(text.contains("a1 = 2.3694975"));
        assert!(text.contains("a2 = 0.0003705"));

        let parsed = parse_calibration_lines(&text).expect("valid calibration lines");
        assert_eq!(parsed.len(), 3);
        for (a, b) in parsed.iter().zip(coeffs.iter()) {
            assert!((a - b).abs() < 1e-9);
        }

        // Rejects fewer than 2 coefficients or invalid text
        assert!(parse_calibration_lines("a0 = 1.0").is_err());
        assert!(parse_calibration_lines("a0 = nope\na1 = 1.0").is_err());
    }
}
