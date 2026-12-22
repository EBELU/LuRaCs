//! Instrument telemetry cluster (detector status badge, live CPS / dose-rate readout, and GPS
//! status pill) for the workbench options bar.

use craft_theme::variant::Tone;
use eframe::egui;

use super::chrome::{render_status_pill, render_status_readout, vertical_divider};
use super::{RibbonAction, RibbonTelemetry};
use crate::theme_egui::tokens_from_ctx;

pub(super) fn device_badge_tone(telemetry: &RibbonTelemetry) -> Option<Tone> {
    use luracs_clients::DeviceState;

    if telemetry.device_states.is_empty() {
        return (!telemetry.connected_devices.is_empty()).then_some(Tone::Good);
    }

    let mut any_connected = false;
    let mut any_bad = false;
    let mut any_transitional = false;

    for (_, state) in &telemetry.device_states {
        match state {
            DeviceState::Connected => any_connected = true,
            DeviceState::ConnectionLost | DeviceState::ConnectionFailed | DeviceState::Error => {
                any_bad = true;
            }
            DeviceState::Connecting | DeviceState::Stopping | DeviceState::Uninitialized => {
                any_transitional = true;
            }
            DeviceState::Stopped => {}
        }
    }

    if any_connected && any_bad {
        Some(Tone::Warn)
    } else if any_connected {
        Some(Tone::Good)
    } else if any_bad {
        Some(Tone::Bad)
    } else if any_transitional {
        Some(Tone::Warn)
    } else {
        None
    }
}

pub(super) fn render_telemetry_cluster(
    bar_ui: &mut egui::Ui,
    telemetry: &RibbonTelemetry,
    compact: bool,
    ctrl_h: f32,
    actions: &mut Vec<RibbonAction>,
) {
    let tokens = tokens_from_ctx(bar_ui.ctx());
    let has_active_device = has_active_connected_device(telemetry);
    let badge_tone = device_badge_tone(telemetry);
    let (dev_label, dev_tip) = format_device_badge_with_states(telemetry, compact);
    let dev_resp = if let Some(tone) = badge_tone {
        render_status_pill(bar_ui, &dev_label, None, Some(tone), true)
    } else {
        render_status_pill(
            bar_ui,
            &dev_label,
            Some(tokens.colors.text.disabled),
            None,
            true,
        )
    };
    if dev_resp.on_hover_text(dev_tip).clicked() {
        actions.push(RibbonAction::ToggleConnectionsHub);
    }

    if has_active_device
        && let Some((display_text, full_text)) = format_telemetry_readout(telemetry, compact)
    {
        vertical_divider(bar_ui, ctrl_h - 6.0);
        render_status_readout(bar_ui, "", &display_text).on_hover_text(full_text);
    }

    vertical_divider(bar_ui, ctrl_h - 6.0);
    let (gps_label, gps_color, gps_tip) = format_gps_pill(
        telemetry.gps_connected,
        telemetry.latest_gps.as_ref(),
        compact,
        tokens.colors.text.disabled,
        tokens.colors.status.warning,
        tokens.colors.status.success,
    );
    if render_status_pill(bar_ui, &gps_label, Some(gps_color), None, true)
        .on_hover_text(gps_tip)
        .clicked()
    {
        actions.push(RibbonAction::GpsStatusClicked);
    }
}

fn format_device_badge(devices: &[String], compact: bool) -> (String, String) {
    match devices {
        [] => {
            let label = if compact { "0 dev" } else { "No device" };
            (
                label.to_owned(),
                "No detectors connected — click to open Connections".to_owned(),
            )
        }
        [name] => {
            let label = if compact {
                "1 dev".to_owned()
            } else if name.chars().count() > 16 {
                let truncated: String = name.chars().take(15).collect();
                format!("{truncated}…")
            } else {
                name.clone()
            };
            (label, format!("Connected: {name}"))
        }
        _ => {
            let count = devices.len();
            let label = if compact {
                format!("{count} dev")
            } else {
                format!("{count} devices")
            };
            (label, format!("Connected: {}", devices.join(", ")))
        }
    }
}

fn format_device_badge_with_states(telemetry: &RibbonTelemetry, compact: bool) -> (String, String) {
    if telemetry.device_states.is_empty() {
        return format_device_badge(&telemetry.connected_devices, compact);
    }
    let names: Vec<String> = telemetry
        .device_states
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    let (label, _) = format_device_badge(&names, compact);
    let summary = telemetry
        .device_states
        .iter()
        .map(|(name, st)| format!("{name} ({st:?})"))
        .collect::<Vec<_>>()
        .join(", ");
    (label, format!("{summary} — click to open Connections"))
}

fn format_gps_pill(
    connected: bool,
    latest_gps: Option<&luracs_clients::GpsData>,
    compact: bool,
    disabled_color: egui::Color32,
    warning_color: egui::Color32,
    success_color: egui::Color32,
) -> (String, egui::Color32, String) {
    if !connected && latest_gps.is_none() {
        return (
            "GPS".to_owned(),
            disabled_color,
            "GPS disconnected — click to configure Serial GPS".to_owned(),
        );
    }
    let Some(gps) = latest_gps else {
        return (
            "GPS".to_owned(),
            warning_color,
            "GPS connected — waiting for NMEA data (check baud rate if no data arrives)\nClick to open Map"
                .to_owned(),
        );
    };
    let details = luracs_clients::format_gps(gps);
    if gps.valid
        && let (Some(lat), Some(lon)) = (gps.latitude, gps.longitude)
    {
        let label = if compact {
            "GPS Fix".to_owned()
        } else if gps.satellites > 0 {
            format!("GPS {lat:.4}, {lon:.4} ({} sat)", gps.satellites)
        } else {
            format!("GPS {lat:.4}, {lon:.4}")
        };
        (
            label,
            success_color,
            format!("{details}\nClick to open Map"),
        )
    } else {
        let label = if compact {
            "GPS".to_owned()
        } else if gps.satellites_in_view > 0 {
            format!("GPS (No fix · {} in view)", gps.satellites_in_view)
        } else {
            "GPS (No fix)".to_owned()
        };
        (
            label,
            warning_color,
            format!("{details}\nClick to open Map"),
        )
    }
}

fn format_telemetry_readout(
    telemetry: &RibbonTelemetry,
    compact: bool,
) -> Option<(String, String)> {
    let cps = telemetry.cps.filter(|val| val.is_finite());
    let dr = telemetry.dose_rate_usv_h.filter(|val| val.is_finite());
    match (cps, dr) {
        (Some(cps_val), Some(dose_val)) => {
            let full = format!("{cps_val:.1} CPS · {dose_val:.2} μSv/h");
            let display = if compact {
                format!("{cps_val:.0} CPS")
            } else {
                full.clone()
            };
            Some((display, full))
        }
        (Some(cps_val), None) => {
            let full = format!("{cps_val:.1} CPS");
            let display = if compact {
                format!("{cps_val:.0} CPS")
            } else {
                full.clone()
            };
            Some((display, full))
        }
        (None, Some(dose_val)) => {
            let full = format!("{dose_val:.2} μSv/h");
            Some((full.clone(), full))
        }
        (None, None) => None,
    }
}

fn has_active_connected_device(telemetry: &RibbonTelemetry) -> bool {
    if telemetry.device_states.is_empty() {
        !telemetry.connected_devices.is_empty()
    } else {
        telemetry
            .device_states
            .iter()
            .any(|(_, st)| *st == luracs_clients::DeviceState::Connected)
    }
}
