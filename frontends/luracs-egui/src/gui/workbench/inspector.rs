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
use eframe::egui;
use luracs_clients::{DeviceCommand, DeviceState};
use luracs_core::settings::SharedSettingsExt;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::{AppCommand, AppCore};
use luracs_domain::{CountField, Roi};
use crate::gui::widgets::{IconButton, IconId};

use crate::gui::{DetectorsTab, GuiAction, MapScreen, PlotMode, SpectrogramScreen, SpectrumScreen};

#[cfg(test)]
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

fn format_calibration_summary(calibrated: bool, coeffs: Option<&[f64]>) -> String {
    if !calibrated {
        return "Uncalibrated".to_owned();
    }
    match coeffs {
        Some(c) if !c.is_empty() => c
            .iter()
            .rev()
            .enumerate()
            .map(|(power, &val)| {
                if val != 0.0 && (val.abs() < 1e-4 || val.abs() >= 1e6) {
                    format!("a{power} = {val:.4e}")
                } else {
                    format!("a{power} = {val:.6}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => "Calibrated".to_owned(),
    }
}

fn kv_table(ui: &mut egui::Ui, rows: &[(&str, String)]) {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    let stripe_fill = if tokens.dark_mode {
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 11)
    } else {
        egui::Color32::from_rgba_unmultiplied(0, 0, 0, 11)
    };
    let full_w = ui.available_width().max(120.0);
    let label_w = (full_w * 0.36).clamp(76.0, 112.0);
    let value_w = (full_w - label_w - 20.0).max(60.0);

    ui.spacing_mut().item_spacing.y = 0.0;
    for (idx, (label, value)) in rows.iter().enumerate() {
        let fill = if idx % 2 == 0 {
            stripe_fill
        } else {
            egui::Color32::TRANSPARENT
        };
        egui::Frame::NONE
            .fill(fill)
            .inner_margin(egui::Margin::symmetric(6, 5))
            .show(ui, |ui| {
                ui.set_min_width((full_w - 12.0).max(100.0));
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(label_w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            Text::new((*label).to_owned()).shade(Shade::Muted).show(ui);
                        },
                    );
                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(value_w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.add(egui::Label::new(value.as_str()).wrap());
                        },
                    );
                });
            });
    }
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
            kv_table(
                ui,
                &[
                    ("State", format!("{state:?}")),
                    ("Model", dev.model.clone()),
                    ("Connection", format!("{:?}", dev.connection_type)),
                    ("Voltage", voltage.clone()),
                    ("Temperature", temperature.clone()),
                    ("Battery", battery.clone()),
                ],
            );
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

            let mut map_rows = vec![
                ("Loaded Map", map_label.to_owned()),
                ("Selected Track", track_label.to_owned()),
                ("Tracks", ctx.map_screen.track_count().to_string()),
                ("GPS", gps_status.to_owned()),
                ("Position", gps_fix),
            ];
            if let Some(gps) = latest_gps.as_ref() {
                map_rows.push((
                    "Satellites",
                    format!("{} / {}", gps.satellites, gps.satellites_in_view),
                ));
                let alt = gps
                    .altitude
                    .map_or_else(|| "-".to_owned(), |a| format!("{a:.1} m"));
                map_rows.push(("Altitude", alt));
                let speed = gps
                    .speed
                    .map_or_else(|| "-".to_owned(), |s| format!("{s:.2} m/s"));
                map_rows.push(("Speed", speed));
                let hdop = gps
                    .hdop
                    .map_or_else(|| "-".to_owned(), |h| format!("{h:.1}"));
                map_rows.push(("HDOP", hdop));
                map_rows.push(("Rate", format!("{:.1} Hz", gps.update_rate)));
            }
            kv_table(ui, &map_rows);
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
            let gross = roi
                .get_count_data(CountField::RoiCounts, false)
                .unwrap_or(roi.roi_counts);
            let mut roi_rows = vec![
                (
                    "Bounds",
                    format!("{:.1} - {:.1} keV", roi.roi_bound.0, roi.roi_bound.1),
                ),
                ("Gross Counts", format!("{gross:.0}")),
            ];
            if let Some(fit) = &roi.fit {
                roi_rows.push((
                    "Centroid",
                    format!("{:.2} +/- {:.2} keV", fit.mu(), fit.mu_err()),
                ));
                roi_rows.push((
                    "FWHM",
                    format!("{:.2} +/- {:.2} keV", fit.fwhm(), fit.fwhm_err()),
                ));
                roi_rows.push((
                    "Net Counts",
                    format_opt_val_err(
                        roi.get_count_data(CountField::N, false),
                        roi.get_count_data(CountField::NErr, false),
                    ),
                ));
                roi_rows.push((
                    "Background Counts",
                    format_opt_val_err(
                        roi.get_count_data(CountField::B, false),
                        roi.get_count_data(CountField::BErr, false),
                    ),
                ));
            } else {
                roi_rows.push(("Centroid", "Not fitted".to_owned()));
                roi_rows.push(("FWHM", "-".to_owned()));
                roi_rows.push(("Net Counts", "-".to_owned()));
                roi_rows.push(("Background Counts", "-".to_owned()));
            }
            let pf_str = roi_photofraction_pct(roi, spec)
                .map_or_else(|| "-".to_owned(), |pct| format!("{pct:.2}%"));
            roi_rows.push(("Photofraction", pf_str));
            roi_rows.push(("Matched Nuclide", format_matched_nuclide(roi)));
            kv_table(ui, &roi_rows);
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
                kv_table(
                    ui,
                    &[
                        ("Status", format!("{:?}", data.status)),
                        ("Instrument", data.instrument.clone()),
                        ("Rows", data.spectrogram.len().to_string()),
                        ("Channels", data.spect_channels.to_string()),
                        ("Interval", format!("{:.1} s", data.save_interval)),
                        ("Duration", format!("{:.1} s", data.duration)),
                        ("Est. Dose", format!("{:.3} uSv", data.estimated_dose)),
                    ],
                );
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
            kv_table(
                ui,
                &[
                    ("Loaded Spectra", total.to_string()),
                    ("Visible", format!("{visible} / {total}")),
                    ("Calibrated", format!("{calibrated} / {total}")),
                    ("Total ROIs", total_rois.to_string()),
                ],
            );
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
    let cal_summary =
        format_calibration_summary(spec.calibrated, spec.calibration_coefficients.as_deref());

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

    ui.push_id("inspector_spectrum_stack", |ui| {
        render_spectrum_display_section(ui, ctx, actions);

        Section::new("Metadata & Calibration").show(ui, |ui, _| {
            ui.add_space(4.0);
            let mut spec_rows = vec![
                ("Channels", spec.channels.to_string()),
                ("Total Counts", format!("{fg_counts:.0}")),
                ("Live Time", live_time.clone()),
                ("Background", background_label.clone()),
                ("Calibration", cal_summary.clone()),
                ("ROIs", spec.rois.len().to_string()),
            ];
            if let Some(model) = spec
                .instrument
                .as_ref()
                .map(|i| i.name.as_str())
                .or(spec.instrument_model.as_deref())
            {
                spec_rows.push(("Instrument", model.to_owned()));
            }
            if !spec.remark.trim().is_empty() {
                spec_rows.push(("Remark", spec.remark.trim().to_owned()));
            }
            kv_table(ui, &spec_rows);
        });

        Section::new("Background").show(ui, |ui, _| {
            ui.push_id("inspector_sec_bkg_continuum", |ui| {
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
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::Button, "BetaSpec")
                .is_some()
        );

        // Clicking a spectrum in the Combined overview inspects that single spectrum.
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "BetaSpec")
            .click();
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
