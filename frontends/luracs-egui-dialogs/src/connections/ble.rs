//! Bluetooth Low Energy (BLE) device discovery and connection dialog.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use eframe::egui;
use tokio::runtime::Handle;
use tokio::sync::watch;

use luracs_egui_kit::events::{BleDeviceKind, ConnectionCommand};

pub(super) enum BleScanMessage {
    Finished(Result<Vec<BleScannedDevice>, String>),
}

/// BLE peripheral discovered during an asynchronous adapter scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BleScannedDevice {
    /// Platform-specific BLE peripheral address or identifier.
    pub address: String,
    /// `true` for recognized radiation detectors (e.g., `RadiaCode`, `RaySID`) sorted to the top.
    pub is_priority: bool,
    /// Advertised device name (falls back to `address` when unnamed).
    pub name: String,
    /// Received signal strength indicator in dBm, if reported by the adapter.
    pub rssi: Option<i16>,
}

/// Dialog state for scanning and connecting to BLE radiation detectors.
#[derive(Debug)]
pub struct BluetoothWindow {
    cancel_tx: Option<watch::Sender<bool>>,
    pub(super) devices: Vec<BleScannedDevice>,
    pub(super) error_message: Option<String>,
    pub(super) rx: Option<mpsc::Receiver<BleScanMessage>>,
    scan_duration: Duration,
    pub(super) scan_started_at: Option<Instant>,
    pub(super) scanning: bool,
    selected_idx: Option<usize>,
    selected_kind: BleDeviceKind,
}

impl BluetoothWindow {
    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn can_connect(&self) -> bool {
        self.selected_idx
            .and_then(|idx| self.devices.get(idx))
            .is_some()
    }

    /// Cancels any active BLE scan and discards its result channel.
    pub fn cancel_scan(&mut self) {
        // INVARIANT: signaling `cancel_tx` and dropping `self.rx` prevents a
        // late result from an earlier scan from racing with and overwriting a
        // newly started scan's device list.
        if let Some(tx) = self.cancel_tx.take()
            && let Err(err) = tx.send(true)
        {
            tracing::debug!(error = %err, "BLE scan already finished before cancel");
        }
        self.scanning = false;
        self.scan_started_at = None;
        self.rx = None;
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub const fn is_scanning(&self) -> bool {
        self.scanning
    }

    /// Creates an idle BLE connection dialog with a 5-second default scan window.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cancel_tx: None,
            devices: Vec::new(),
            error_message: None,
            rx: None,
            scan_duration: Duration::from_secs(5),
            scan_started_at: None,
            scanning: false,
            selected_idx: None,
            selected_kind: BleDeviceKind::Auto,
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn poll_scan(&mut self) {
        if let Some(rx) = &self.rx
            && let Ok(BleScanMessage::Finished(res)) = rx.try_recv()
        {
            self.scanning = false;
            self.scan_started_at = None;
            self.cancel_tx = None;
            self.rx = None;
            match res {
                Ok(devs) => {
                    tracing::debug!(count = devs.len(), "BLE scan UI updated");
                    self.devices = sort_ble_devices(devs);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "BLE scan failed");
                    self.error_message = Some(err);
                }
            }
        }
    }

    /// Removes any already-connected devices from the scanned list and preserves
    /// the current selection if it remains available.
    pub fn prune_connected(&mut self, connected: &[(String, luracs_clients::DeviceAddress)]) {
        if connected.is_empty() || self.devices.is_empty() {
            return;
        }
        let selected = self
            .selected_idx
            .and_then(|idx| self.devices.get(idx).cloned());
        self.devices
            .retain(|dev| !is_ble_device_connected(dev, connected));
        self.selected_idx =
            selected.and_then(|sel| self.devices.iter().position(|dev| dev == &sel));
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_body(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut body_request = None;
        let mut body_close = false;

        ui.horizontal(|ui| {
            ui.label("Device Type:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "ble_device_kind",
                &mut self.selected_kind,
                BleDeviceKind::ALL.iter().map(|&kind| (kind, kind.label())),
            )
            .a11y_label("Device Type")
            .show(ui);
        });

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        if self.scanning {
            let remaining = self.scan_started_at.map_or(0, |started| {
                let rem = self.scan_duration.saturating_sub(started.elapsed());
                rem.as_secs()
                    .saturating_add(u64::from(rem.subsec_nanos() > 0))
            });
            if remaining > 0 {
                ui.label(format!("Scanning... {remaining}s"));
            } else {
                ui.label("Finishing scan...");
            }
        } else if self.devices.is_empty() {
            ui.weak("No Bluetooth devices found.");
        } else {
            for (idx, dev) in self.devices.iter().enumerate() {
                let prefix = if dev.is_priority { "☢ " } else { "" };
                let rssi_str = dev
                    .rssi
                    .map_or_else(String::new, |rssi| format!(" ({rssi} dBm)"));
                let label = format!("{prefix}{} [{}]{rssi_str}", dev.name, dev.address);
                let resp = Button::new(label)
                    .variant(if self.selected_idx == Some(idx) {
                        Variant::look(Emphasis::Soft, Tone::Accent)
                    } else {
                        Variant::GHOST
                    })
                    .show(ui);
                if resp.clicked() {
                    self.selected_idx = Some(idx);
                }
                if resp.double_clicked() {
                    self.selected_idx = Some(idx);
                    body_request = Some(ConnectionCommand::Ble {
                        name: dev.name.clone(),
                        address: dev.address.clone(),
                        kind: self.selected_kind,
                    });
                    body_close = true;
                }
            }
        }

        (body_request, body_close)
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_footer_left(&self, ui: &mut egui::Ui) -> bool {
        Button::new("Rescan")
            .variant(Variant::SECONDARY)
            .enabled(!self.scanning)
            .show(ui)
            .clicked()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_footer_right(&self, ui: &mut egui::Ui) -> (bool, bool) {
        let cancel_clicked = Button::new("Cancel")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked();
        let connect_clicked = Button::new("Connect")
            .variant(Variant::PRIMARY)
            .enabled(self.can_connect())
            .show(ui)
            .clicked();
        (cancel_clicked, connect_clicked)
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn selected_command(&self) -> Option<ConnectionCommand> {
        self.selected_idx
            .and_then(|idx| self.devices.get(idx))
            .map(|dev| ConnectionCommand::Ble {
                name: dev.name.clone(),
                address: dev.address.clone(),
                kind: self.selected_kind,
            })
    }

    /// Cancels any in-flight scan and spawns a new asynchronous BLE discovery task.
    pub fn start_scan(&mut self, handle: &Handle, ctx: &egui::Context) {
        self.cancel_scan();
        self.devices.clear();
        self.selected_idx = None;
        self.error_message = None;
        self.scanning = true;
        self.scan_started_at = Some(Instant::now());

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.cancel_tx = Some(cancel_tx);

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);

        let duration = self.scan_duration;
        let ctx_clone = ctx.clone();

        handle.spawn(async move {
            let result = scan_ble_devices(duration, cancel_rx).await;
            drop(tx.send(BleScanMessage::Finished(result)));
            ctx_clone.request_repaint();
        });
    }
}

impl Default for BluetoothWindow {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns `true` if `dev` matches any currently connected detector address.
fn is_ble_device_connected(
    dev: &BleScannedDevice,
    connected: &[(String, luracs_clients::DeviceAddress)],
) -> bool {
    connected.iter().any(|(dev_name, addr)| {
        let addr_match = match addr {
            luracs_clients::DeviceAddress::Ble { name, address } => {
                address.as_deref().is_some_and(|addr_str| {
                    !addr_str.is_empty() && addr_str.eq_ignore_ascii_case(&dev.address)
                }) || (!name.is_empty() && name.eq_ignore_ascii_case(&dev.name))
            }
            luracs_clients::DeviceAddress::Usb { .. }
            | luracs_clients::DeviceAddress::Network { .. }
            | luracs_clients::DeviceAddress::Serial { .. }
            | luracs_clients::DeviceAddress::Other(_) => false,
        };
        addr_match || (!dev_name.is_empty() && dev_name.eq_ignore_ascii_case(&dev.name))
    })
}

async fn scan_ble_devices(
    duration: Duration,
    cancel: watch::Receiver<bool>,
) -> Result<Vec<BleScannedDevice>, String> {
    let peripherals = luracs_core::scan_ble_peripherals(duration, cancel).await?;
    Ok(peripherals
        .into_iter()
        .map(|dev| {
            let name = dev.name.unwrap_or_else(|| dev.address.clone());
            let lower = name.to_ascii_lowercase();
            let is_priority = lower.contains("radiacode") || lower.contains("raysid");
            BleScannedDevice {
                name,
                address: dev.address,
                rssi: dev.rssi,
                is_priority,
            }
        })
        .collect())
}

/// Sorts scanned BLE devices with priority detectors first, then by name
/// case-insensitively.
#[must_use]
pub fn sort_ble_devices(mut devices: Vec<BleScannedDevice>) -> Vec<BleScannedDevice> {
    devices.sort_by(|lhs, rhs| {
        rhs.is_priority.cmp(&lhs.is_priority).then_with(|| {
            lhs.name
                .to_ascii_lowercase()
                .cmp(&rhs.name.to_ascii_lowercase())
        })
    });
    devices
}
