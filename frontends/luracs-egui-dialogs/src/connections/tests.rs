use std::sync::mpsc;
use std::time::Instant;

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use luracs_egui_kit::chrome::{StatusMessage, render_footer_bar, render_status_strip};
use luracs_egui_kit::events::{
    BleDeviceKind, ConnectionCommand, NetworkDeviceKind, SerialDeviceKind, UsbDeviceKind,
};

use super::ble::BleScanMessage;
use super::*;

#[test]
fn ble_device_kind_resolve() {
    assert_eq!(
        BleDeviceKind::Auto.resolve("RadiaCode-102 #1234"),
        Some(BleDeviceKind::Radiacode)
    );
    assert_eq!(
        BleDeviceKind::Auto.resolve("RaySID_55"),
        Some(BleDeviceKind::Raysid)
    );
    assert_eq!(BleDeviceKind::Auto.resolve("Unknown BLE"), None);
    assert_eq!(
        BleDeviceKind::Raysid.resolve("CustomName"),
        Some(BleDeviceKind::Raysid)
    );
}

#[test]
fn ble_priority_sorting() {
    let devs = vec![
        BleScannedDevice {
            name: "Alpha".into(),
            address: "00:01".into(),
            rssi: Some(-70),
            is_priority: false,
        },
        BleScannedDevice {
            name: "RaySID".into(),
            address: "00:02".into(),
            rssi: Some(-60),
            is_priority: true,
        },
        BleScannedDevice {
            name: "RadiaCode-102".into(),
            address: "00:03".into(),
            rssi: Some(-50),
            is_priority: true,
        },
    ];

    let sorted = sort_ble_devices(devs);
    assert_eq!(
        sorted.first().map(|dev| dev.name.as_str()),
        Some("RadiaCode-102")
    );
    assert_eq!(sorted.get(1).map(|dev| dev.name.as_str()), Some("RaySID"));
    assert_eq!(sorted.get(2).map(|dev| dev.name.as_str()), Some("Alpha"));
}

#[test]
fn connection_dialogs_use_standardized_footer_order() {
    let width = 480.0_f32;
    let height = 360.0_f32;

    // 1. USB: Rescan left, [Cancel | Connect] right
    let usb = UsbWindow::new();
    let mut usb_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(width, height))
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, win: &mut UsbWindow| {
                drop(win.render_body(ui));
                render_footer_bar(
                    ui,
                    |left_ui| {
                        let _ = win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let _ = win.render_footer_right(right_ui);
                    },
                );
            },
            usb,
        );
    usb_harness.run();
    assert_three_button_footer_order(&usb_harness, "USB", width);

    // 2. BLE: Rescan left, [Cancel | Connect] right
    let ble = BluetoothWindow::new();
    let mut ble_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(width, height))
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, win: &mut BluetoothWindow| {
                drop(win.render_body(ui));
                render_footer_bar(
                    ui,
                    |left_ui| {
                        let _ = win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let _ = win.render_footer_right(right_ui);
                    },
                );
            },
            ble,
        );
    ble_harness.run();
    assert_three_button_footer_order(&ble_harness, "BLE", width);

    // 3. Network: [Cancel | Connect] right
    let net = NetworkWindow::new();
    let mut net_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(380.0_f32, 200.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, win: &mut NetworkWindow| {
                drop(win.render_body(ui));
                render_footer_bar(
                    ui,
                    |left_ui| {
                        let _ = win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let _ = win.render_footer_right(right_ui);
                    },
                );
            },
            net,
        );
    net_harness.run();
    let net_cancel = net_harness.get_by_label("Cancel").rect();
    let net_connect = net_harness.get_by_label("Connect").rect();
    assert!(
        net_cancel.max.x < net_connect.min.x,
        "Network footer must order Cancel < Connect: {net_cancel:?} {net_connect:?}"
    );
    assert!(
        net_cancel.min.x > 380.0_f32 * 0.4_f32,
        "Network [Cancel | Connect] must be right-aligned: cancel={net_cancel:?}"
    );

    // 4. Serial GPS: Rescan left, [Cancel | Connect] right
    let gps = SerialGpsWindow::new();
    let mut gps_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(width, height))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, win: &mut SerialGpsWindow| {
                drop(win.render_body(ui));
                render_footer_bar(
                    ui,
                    |left_ui| {
                        let _ = win.render_footer_left(left_ui, false);
                    },
                    |right_ui| {
                        let _ = win.render_footer_right(right_ui);
                    },
                );
            },
            gps,
        );
    gps_harness.run();
    assert_three_button_footer_order(&gps_harness, "Serial GPS", width);
}

#[test]
fn driver_library_delete_requires_destructive_confirmation() {
    use craft_theme::{
        Variant,
        variant::{Emphasis, Tone},
    };
    use craft_ui_contract::contract::{Props as _, Show as _};
    use craft_ui_widgets::buttons::Button;

    let dir = std::env::temp_dir().join("luracs_test_driver_lib_confirm_delete");
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let driver_path = dir.join("custom_driver.so");
    std::fs::write(&driver_path, b"driver bytes").unwrap();

    let mut dlg = DriverLibraryDialog::new();
    dlg.prepare_for_open();

    let dir_clone = dir.clone();
    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(420.0_f32, 320.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, dlg: &mut DriverLibraryDialog| {
                dlg.ensure_loaded(&dir_clone);
                dlg.render_body_list(ui);
                dlg.render_confirm_modal(ui, &dir_clone);
                let modal_open = dlg.has_open_modal();
                let can_delete = dlg.can_delete();
                let mut delete_requested = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        if Button::new("Delete Selected")
                            .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                            .enabled(!modal_open && can_delete)
                            .show(left_ui)
                            .clicked()
                        {
                            delete_requested = true;
                        }
                    },
                    |_| {},
                );
                if delete_requested {
                    dlg.request_delete_selected();
                }
            },
            dlg,
        );
    harness.run();

    harness.get_by_label("custom_driver.so").click();
    harness.run();
    harness.get_by_label("Delete Selected").click();
    harness.run();

    // File must NOT be deleted immediately.
    assert!(
        driver_path.exists(),
        "clicking Delete Selected must open confirmation without deleting immediately"
    );

    // Pressing Enter must NOT confirm a destructive modal.
    harness.key_press(egui::Key::Enter);
    harness.step();
    assert!(
        driver_path.exists(),
        "pressing Enter must not confirm destructive driver deletion"
    );

    // Clicking the confirm button ("Delete") deletes the file.
    harness.get_by_label("Delete").click();
    harness.run();
    assert!(
        !driver_path.exists(),
        "clicking Delete in confirmation modal must delete the driver file"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn driver_library_dialog_reload() {
    let mut dialog = DriverLibraryDialog::new();
    assert_eq!(dialog.drivers, Vec::<std::path::PathBuf>::new());

    dialog.prepare_for_open();

    let dir = std::env::temp_dir().join("luracs_test_driver_library");
    let _res = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("zebra.so"), b"").unwrap();
    std::fs::write(dir.join("alpha.py"), b"").unwrap();
    std::fs::create_dir_all(dir.join("subdir")).unwrap();

    dialog.reload(&dir);
    assert_eq!(dialog.drivers.len(), 2);
    assert_eq!(
        dialog.drivers.first().and_then(|path| path.file_name()),
        Some(std::ffi::OsStr::new("alpha.py"))
    );
    assert_eq!(
        dialog.drivers.get(1).and_then(|path| path.file_name()),
        Some(std::ffi::OsStr::new("zebra.so"))
    );
    assert_eq!(dialog.last_dir.as_deref(), Some(dir.as_path()));

    let missing = dir.join("missing");
    dialog.reload(&missing);
    assert_eq!(dialog.drivers, Vec::<std::path::PathBuf>::new());
    assert_eq!(dialog.last_dir.as_deref(), Some(missing.as_path()));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn kittest_bluetooth_window() {
    struct State {
        close: bool,
        last_req: Option<ConnectionCommand>,
        rescan: bool,
        win: BluetoothWindow,
    }

    let mut win = BluetoothWindow::new();
    let (tx, rx) = mpsc::channel();
    drop(tx.send(BleScanMessage::Finished(Ok(vec![
        BleScannedDevice {
            name: "Other".into(),
            address: "11:22".into(),
            rssi: None,
            is_priority: false,
        },
        BleScannedDevice {
            name: "RadiaCode-102".into(),
            address: "AA:BB".into(),
            rssi: Some(-55),
            is_priority: true,
        },
    ]))));
    win.scanning = true;
    win.rx = Some(rx);
    win.poll_scan();
    assert!(!win.scanning);
    assert_eq!(
        win.devices.first().map(|dev| dev.name.as_str()),
        Some("RadiaCode-102")
    );

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(460.0_f32, 380.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let (body_req, body_close) = state.win.render_body(ui);
                if let Some(err) = state.win.error_message().map(str::to_owned) {
                    render_status_strip(ui, StatusMessage::error(&err));
                }
                let mut rescan = false;
                let mut cancel = false;
                let mut connect = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        rescan = state.win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let (cancel_hit, connect_hit) = state.win.render_footer_right(right_ui);
                        cancel = cancel_hit;
                        connect = connect_hit;
                    },
                );
                let (req, close) = if connect && let Some(cmd) = state.win.selected_command() {
                    (Some(cmd), true)
                } else {
                    (body_req, body_close || cancel)
                };
                if req.is_some() {
                    state.last_req = req;
                }
                state.rescan |= rescan;
                state.close |= close;
            },
            State {
                close: false,
                last_req: None,
                rescan: false,
                win,
            },
        );
    harness.run();

    harness
        .get_by_label("☢ RadiaCode-102 [AA:BB] (-55 dBm)")
        .click();
    harness.run();
    harness.get_by_label("Connect").click();
    harness.run();
    assert_eq!(
        harness.state().last_req,
        Some(ConnectionCommand::Ble {
            name: "RadiaCode-102".into(),
            address: "AA:BB".into(),
            kind: BleDeviceKind::Auto,
        })
    );
    assert!(harness.state().close);

    harness.get_by_label("Rescan").click();
    harness.run();
    assert!(harness.state().rescan);

    // Error message + scanning state coverage.
    harness.state_mut().win.error_message = Some("BLE adapter off".into());
    harness.state_mut().win.scanning = true;
    harness.state_mut().win.scan_started_at = Some(Instant::now());
    harness.run();
    assert!(harness.query_by_label("BLE adapter off").is_some());
}

#[test]
fn kittest_driver_library_dialog() {
    use craft_theme::{
        Variant,
        variant::{Emphasis, Tone},
    };
    use craft_ui_contract::contract::{Props as _, Show as _};
    use craft_ui_widgets::buttons::Button;

    struct State {
        closed: bool,
        dlg: DriverLibraryDialog,
    }

    let dir = std::env::temp_dir().join("luracs_test_driver_lib_ui");
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("drv_one.so"), b"").unwrap();

    let mut dlg = DriverLibraryDialog::new();
    dlg.prepare_for_open();

    let dir_clone = dir.clone();
    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(420.0_f32, 320.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, state: &mut State| {
                if state.closed {
                    return;
                }
                state.dlg.ensure_loaded(&dir_clone);
                state.dlg.render_body_list(ui);
                state.dlg.render_confirm_modal(ui, &dir_clone);
                let modal_open = state.dlg.has_open_modal();
                let can_delete = state.dlg.can_delete();
                let mut delete_requested = false;
                let mut close_requested = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        if Button::new("Delete Selected")
                            .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                            .enabled(!modal_open && can_delete)
                            .show(left_ui)
                            .clicked()
                        {
                            delete_requested = true;
                        }
                    },
                    |right_ui| {
                        if Button::new("Close")
                            .variant(Variant::SECONDARY)
                            .enabled(!modal_open)
                            .show(right_ui)
                            .clicked()
                        {
                            close_requested = true;
                        }
                    },
                );
                if delete_requested {
                    state.dlg.request_delete_selected();
                }
                if close_requested {
                    state.closed = true;
                }
            },
            State { closed: false, dlg },
        );
    harness.run();
    harness.get_by_label("drv_one.so").click();
    harness.run();
    harness.get_by_label("Delete Selected").click();
    harness.run();
    assert!(dir.join("drv_one.so").exists());
    harness.get_by_label("Cancel").click();
    harness.run();
    assert!(dir.join("drv_one.so").exists());
    harness.get_by_label("Close").click();
    harness.run();
    assert!(harness.state().closed);
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn kittest_network_and_serial_gps_windows() {
    run_network_window_kittest();
    run_serial_gps_window_kittest();
}

#[test]
fn kittest_network_digibase_e_discovery_and_serial_detector_window() {
    run_network_digibase_e_discovery_kittest();
    run_serial_detector_window_kittest();
}

#[test]
fn kittest_usb_window() {
    struct State {
        close: bool,
        last_req: Option<ConnectionCommand>,
        rescan: bool,
        win: UsbWindow,
    }

    let mut win = UsbWindow::new();
    let (tx, rx) = mpsc::channel();
    drop(tx.send(Ok(vec![UsbScannedDevice {
        vendor_id: 0x0483,
        product_id: 0xF123,
        serial: Some("RC102".into()),
        product: "RadiaCode".into(),
        bus_id: "1".into(),
        device_address: 3,
        is_priority: true,
    }])));
    win.scanning = true;
    win.rx = Some(rx);
    win.poll_scan();
    assert!(!win.scanning);

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(480.0_f32, 380.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let (body_req, body_close) = state.win.render_body(ui);
                let mut rescan = false;
                let mut cancel = false;
                let mut connect = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        rescan = state.win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let (cancel_hit, connect_hit) = state.win.render_footer_right(right_ui);
                        cancel = cancel_hit;
                        connect = connect_hit;
                    },
                );
                let (req, close) = if connect && let Some(cmd) = state.win.selected_command() {
                    (Some(cmd), true)
                } else {
                    (body_req, body_close || cancel)
                };
                if req.is_some() {
                    state.last_req = req;
                }
                state.rescan |= rescan;
                state.close |= close;
            },
            State {
                close: false,
                last_req: None,
                rescan: false,
                win,
            },
        );
    harness.run();

    harness
        .get_by_label("☢ RadiaCode (0483:f123, RC102)")
        .click();
    harness.run();
    assert!(
        harness.query_by_label("Use for GPS").is_none(),
        "RadiaCode USB selection must hide the Use for GPS checkbox"
    );
    harness.get_by_label("Connect").click();
    harness.run();
    assert_eq!(
        harness.state().last_req,
        Some(ConnectionCommand::Usb {
            vendor_id: 0x0483,
            product_id: 0xF123,
            serial: Some("RC102".into()),
            product: "RadiaCode".into(),
            kind: UsbDeviceKind::Auto,
            use_gps: false,
        })
    );
    assert!(harness.state().close);
}

#[test]
fn kittest_usb_window_detective_x_gps_toggle() {
    struct State {
        last_req: Option<ConnectionCommand>,
        win: UsbWindow,
    }

    let mut win = UsbWindow::new();
    win.devices = vec![
        UsbScannedDevice {
            vendor_id: 0x0A2D,
            product_id: 0x003F,
            serial: Some("DX-99".into()),
            product: "Detective X".into(),
            bus_id: "1".into(),
            device_address: 4,
            is_priority: true,
        },
        UsbScannedDevice {
            vendor_id: 0x0483,
            product_id: 0xF123,
            serial: Some("RC102".into()),
            product: "RadiaCode".into(),
            bus_id: "1".into(),
            device_address: 5,
            is_priority: true,
        },
    ];

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(480.0_f32, 380.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let (body_req, _) = state.win.render_body(ui);
                let mut connect = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        let _ = state.win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let (_, connect_hit) = state.win.render_footer_right(right_ui);
                        connect = connect_hit;
                    },
                );
                if connect && let Some(cmd) = state.win.selected_command() {
                    state.last_req = Some(cmd);
                } else if body_req.is_some() {
                    state.last_req = body_req;
                }
            },
            State {
                last_req: None,
                win,
            },
        );
    harness.run();

    // Before selecting a device in Auto mode, Use for GPS is hidden.
    assert!(harness.query_by_label("Use for GPS").is_none());

    // Selecting a USB Detective-X reveals Use for GPS; enabling it flows into ConnectionCommand::Usb.
    harness
        .get_by_label("☢ Detective X (0a2d:003f, DX-99)")
        .click();
    harness.run();
    harness.get_by_label("Use for GPS").click();
    harness.run();
    harness.get_by_label("Connect").click();
    harness.run();
    assert_eq!(
        harness.state().last_req,
        Some(ConnectionCommand::Usb {
            vendor_id: 0x0A2D,
            product_id: 0x003F,
            serial: Some("DX-99".into()),
            product: "Detective X".into(),
            kind: UsbDeviceKind::Auto,
            use_gps: true,
        })
    );

    // Switching selection to RadiaCode hides Use for GPS and resets use_gps to false.
    harness
        .get_by_label("☢ RadiaCode (0483:f123, RC102)")
        .click();
    harness.run();
    assert!(harness.query_by_label("Use for GPS").is_none());
    assert!(!harness.state().win.use_gps);

    // Explicit DetectiveX kind shows Use for GPS even with no device selected.
    harness.state_mut().win.selected_idx = None;
    harness.state_mut().win.selected_kind = UsbDeviceKind::DetectiveX;
    harness.run();
    assert!(harness.query_by_label("Use for GPS").is_some());
}

#[test]
fn usb_and_ble_prune_connected_hides_already_connected_devices() {
    let mut usb = UsbWindow::new();
    usb.devices = vec![
        UsbScannedDevice {
            vendor_id: 0x0483,
            product_id: 0xF123,
            serial: Some("RC-103-A".into()),
            product: "RadiaCode-103".into(),
            bus_id: "1".into(),
            device_address: 1,
            is_priority: true,
        },
        UsbScannedDevice {
            vendor_id: 0x0483,
            product_id: 0xF123,
            serial: Some("RC-103-B".into()),
            product: "RadiaCode-103".into(),
            bus_id: "1".into(),
            device_address: 2,
            is_priority: true,
        },
    ];
    let connected_usb = vec![(
        "RC-103-A".to_owned(),
        luracs_clients::DeviceAddress::Usb {
            vendor_id: 0x0483,
            product_id: 0xF123,
            serial: Some("RC-103-A".into()),
        },
    )];
    usb.prune_connected(&connected_usb);
    assert_eq!(usb.devices.len(), 1);
    assert_eq!(
        usb.devices.first().and_then(|dev| dev.serial.as_deref()),
        Some("RC-103-B")
    );

    let mut ble = BluetoothWindow::new();
    ble.devices = vec![
        BleScannedDevice {
            name: "RadiaCode-110".into(),
            address: "11:22:33:44:55:66".into(),
            rssi: Some(-52),
            is_priority: true,
        },
        BleScannedDevice {
            name: "RaySID-42".into(),
            address: "AA:BB:CC:DD:EE:FF".into(),
            rssi: Some(-61),
            is_priority: true,
        },
    ];
    let connected_ble = vec![(
        "RadiaCode-110".to_owned(),
        luracs_clients::DeviceAddress::Ble {
            name: "RadiaCode-110".into(),
            address: Some("11:22:33:44:55:66".into()),
        },
    )];
    ble.prune_connected(&connected_ble);
    assert_eq!(ble.devices.len(), 1);
    assert_eq!(
        ble.devices.first().map(|dev| dev.name.as_str()),
        Some("RaySID-42")
    );
}

#[test]
fn usb_device_kind_resolve() {
    assert_eq!(
        UsbDeviceKind::Auto.resolve(0x0483, 0xF123, "Any"),
        Some(UsbDeviceKind::Radiacode)
    );
    assert_eq!(
        UsbDeviceKind::Auto.resolve(0x0A2D, 0x001F, "Any"),
        Some(UsbDeviceKind::DigiBaseRh)
    );
    assert_eq!(
        UsbDeviceKind::Auto.resolve(0x0A2D, 0x0005, "Any"),
        Some(UsbDeviceKind::DigiDart)
    );
    assert_eq!(
        UsbDeviceKind::Auto.resolve(0x0A2D, 0x000F, "Any"),
        Some(UsbDeviceKind::DigiBase)
    );
    assert_eq!(
        UsbDeviceKind::Auto.resolve(0x0A2D, 0x0021, "Any"),
        Some(UsbDeviceKind::DigiDart)
    );
    assert_eq!(
        UsbDeviceKind::Auto.resolve(0x0A2D, 0x003F, "Any"),
        Some(UsbDeviceKind::DetectiveX)
    );
    assert_eq!(
        UsbDeviceKind::Auto.resolve(0x1234, 0x5678, "RadiaCode 103"),
        Some(UsbDeviceKind::Radiacode)
    );
    assert_eq!(UsbDeviceKind::Auto.resolve(0x1234, 0x5678, "Mouse"), None);
}

#[test]
fn usb_priority_sorting() {
    let devs = vec![
        UsbScannedDevice {
            vendor_id: 0x1111,
            product_id: 0x2222,
            serial: None,
            product: "Keyboard".into(),
            bus_id: "1".into(),
            device_address: 1,
            is_priority: false,
        },
        UsbScannedDevice {
            vendor_id: 0x0483,
            product_id: 0xF123,
            serial: Some("RC-1".into()),
            product: "RadiaCode".into(),
            bus_id: "1".into(),
            device_address: 2,
            is_priority: true,
        },
    ];

    let sorted = sort_usb_devices(devs);
    assert_eq!(
        sorted.first().map(|dev| dev.product.as_str()),
        Some("RadiaCode")
    );
    assert_eq!(
        sorted.get(1).map(|dev| dev.product.as_str()),
        Some("Keyboard")
    );
}

fn assert_three_button_footer_order<State>(harness: &Harness<'_, State>, name: &str, width: f32) {
    let rescan = harness.get_by_label("Rescan").rect();
    let cancel = harness.get_by_label("Cancel").rect();
    let connect = harness.get_by_label("Connect").rect();
    assert!(
        rescan.max.x < cancel.min.x && cancel.max.x < connect.min.x,
        "{name} footer must order Rescan < Cancel < Connect: {rescan:?} {cancel:?} {connect:?}"
    );
    assert!(
        cancel.min.x > width * 0.4_f32,
        "{name} [Cancel | Connect] must be right-aligned: cancel={cancel:?}, width={width}"
    );
}

fn run_network_digibase_e_discovery_kittest() {
    struct NetEState {
        closed: bool,
        req: Option<ConnectionCommand>,
        scan_clicked: bool,
        win: NetworkWindow,
    }

    let mut net = NetworkWindow::new();
    net.kind = NetworkDeviceKind::DigiBaseE;
    net.use_gps = true;
    let (tx, rx) = mpsc::channel();
    drop(tx.send(Ok(vec![DiscoveredNetworkDevice {
        address: "192.168.1.42:41598".into(),
        name: "DIGIBASEE".into(),
        mac: "00:0c:29:12:34:56".into(),
    }])));
    net.scanning = true;
    net.rx = Some(rx);
    net.poll_scan();
    assert!(!net.scanning);

    let mut net_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(480.0_f32, 340.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut NetEState| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let (body_req, body_close) = state.win.render_body(ui);
                let mut scan = false;
                let mut cancel = false;
                let mut connect = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        scan = state.win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let (cancel_hit, connect_hit) = state.win.render_footer_right(right_ui);
                        cancel = cancel_hit;
                        connect = connect_hit;
                    },
                );
                state.scan_clicked |= scan;
                let (req, close) = if connect && let Some(cmd) = state.win.build_command() {
                    (Some(cmd), true)
                } else {
                    (body_req, body_close || cancel)
                };
                if req.is_some() {
                    state.req = req;
                }
                state.closed |= close;
            },
            NetEState {
                closed: false,
                req: None,
                scan_clicked: false,
                win: net,
            },
        );
    net_harness.run();
    assert!(
        net_harness.query_by_label("Use for GPS").is_none(),
        "digiBase-E must hide the Use for GPS checkbox"
    );
    assert!(net_harness.query_by_label("Scan LAN").is_some());
    net_harness
        .get_by_label("☢ DIGIBASEE (192.168.1.42:41598, 00:0c:29:12:34:56)")
        .click();
    net_harness.run();
    assert_eq!(net_harness.state().win.address, "192.168.1.42:41598");
    net_harness.get_by_label("Connect").click();
    net_harness.run();
    assert_eq!(
        net_harness.state().req,
        Some(ConnectionCommand::Network {
            address: "192.168.1.42:41598".into(),
            kind: NetworkDeviceKind::DigiBaseE,
            use_gps: false,
        })
    );
    assert!(net_harness.state().closed);
}

fn run_network_window_kittest() {
    struct NetState {
        closed: bool,
        req: Option<ConnectionCommand>,
        win: NetworkWindow,
    }

    let mut net = NetworkWindow::new();
    net.init_last_ip("10.0.0.42");
    assert_eq!(net.address, "10.0.0.42");

    let mut net_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(400.0_f32, 220.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut NetState| {
                let (body_req, body_close) = state.win.render_body(ui);
                let mut cancel = false;
                let mut connect = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        let _ = state.win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let (cancel_hit, connect_hit) = state.win.render_footer_right(right_ui);
                        cancel = cancel_hit;
                        connect = connect_hit;
                    },
                );
                let (req, close) = if connect && let Some(cmd) = state.win.build_command() {
                    (Some(cmd), true)
                } else {
                    (body_req, body_close || cancel)
                };
                if req.is_some() {
                    state.req = req;
                }
                state.closed |= close;
            },
            NetState {
                closed: false,
                req: None,
                win: net,
            },
        );
    net_harness.run();
    net_harness.get_by_label("Use for GPS").click();
    net_harness.run();
    net_harness.get_by_label("Connect").click();
    net_harness.run();
    assert_eq!(
        net_harness.state().req,
        Some(ConnectionCommand::Network {
            address: "10.0.0.42".into(),
            kind: NetworkDeviceKind::DetectiveX,
            use_gps: true,
        })
    );
    assert!(net_harness.state().closed);
}

fn run_serial_detector_window_kittest() {
    struct SerState {
        closed: bool,
        req: Option<ConnectionCommand>,
        win: SerialDetectorWindow,
    }

    let mut ser = SerialDetectorWindow::new();
    assert_eq!(ser.baud_rate, 38_400);
    assert_eq!(ser.kind, SerialDeviceKind::DigiDart);
    ser.ports = vec![SerialPortEntry {
        port_name: "/dev/ttyUSB0".into(),
        description: "USB-Serial Adapter".into(),
    }];

    let mut ser_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(480.0_f32, 360.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut SerState| {
                let (body_req, body_close) = state.win.render_body(ui);
                let mut cancel = false;
                let mut connect = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        let _ = state.win.render_footer_left(left_ui);
                    },
                    |right_ui| {
                        let (cancel_hit, connect_hit) = state.win.render_footer_right(right_ui);
                        cancel = cancel_hit;
                        connect = connect_hit;
                    },
                );
                let (req, close) = if connect && let Some(cmd) = state.win.build_command() {
                    (Some(cmd), true)
                } else {
                    (body_req, body_close || cancel)
                };
                if req.is_some() {
                    state.req = req;
                }
                state.closed |= close;
            },
            SerState {
                closed: false,
                req: None,
                win: ser,
            },
        );
    ser_harness.run();
    let rescan = ser_harness.get_by_label("Rescan").rect();
    let cancel = ser_harness.get_by_label("Cancel").rect();
    let connect = ser_harness.get_by_label("Connect").rect();
    assert!(rescan.max.x < cancel.min.x && cancel.max.x < connect.min.x);

    ser_harness
        .get_by_label("/dev/ttyUSB0 (USB-Serial Adapter)")
        .click();
    ser_harness.run();
    ser_harness.get_by_label("Connect").click();
    ser_harness.run();
    assert_eq!(
        ser_harness.state().req,
        Some(ConnectionCommand::Serial {
            port: "/dev/ttyUSB0".into(),
            baud_rate: 38_400,
            kind: SerialDeviceKind::DigiDart,
        })
    );
    assert!(ser_harness.state().closed);
}

fn run_serial_gps_window_kittest() {
    struct GpsState {
        closed: bool,
        req: Option<ConnectionCommand>,
        win: SerialGpsWindow,
    }

    let mut gps = SerialGpsWindow::new();
    gps.ports = vec![SerialPortEntry {
        port_name: "/dev/ttyUSB0".into(),
        description: "GPS Receiver".into(),
    }];

    let mut gps_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(460.0_f32, 340.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut GpsState| {
                let (body_req, body_close) = state.win.render_body(ui);
                let mut rescan = false;
                let mut mock_gps = false;
                let mut disconnect = false;
                let mut cancel = false;
                let mut connect = false;
                render_footer_bar(
                    ui,
                    |left_ui| {
                        let (rescan_hit, mock_hit, disc_hit) =
                            state.win.render_footer_left(left_ui, true);
                        rescan = rescan_hit;
                        mock_gps = mock_hit;
                        disconnect = disc_hit;
                    },
                    |right_ui| {
                        let (cancel_hit, connect_hit) = state.win.render_footer_right(right_ui);
                        cancel = cancel_hit;
                        connect = connect_hit;
                    },
                );
                if rescan {
                    state.win.refresh_ports();
                }
                let mut req = body_req;
                let mut close = body_close || cancel;
                if mock_gps {
                    req = Some(ConnectionCommand::MockGps);
                    close = true;
                } else if disconnect {
                    req = Some(ConnectionCommand::DisconnectGps);
                    close = true;
                } else if connect && let Some(cmd) = state.win.build_command() {
                    req = Some(cmd);
                    close = true;
                }
                if req.is_some() {
                    state.req = req;
                }
                state.closed |= close;
            },
            GpsState {
                closed: false,
                req: None,
                win: gps,
            },
        );
    gps_harness.run();
    gps_harness
        .get_by_label("/dev/ttyUSB0 (GPS Receiver)")
        .click();
    gps_harness.run();
    gps_harness.get_by_label("Connect").click();
    gps_harness.run();
    assert_eq!(
        gps_harness.state().req,
        Some(ConnectionCommand::SerialGps {
            port: "/dev/ttyUSB0".into(),
            baud_rate: 0,
        })
    );
    gps_harness.get_by_label("Mock GPS").click();
    gps_harness.run();
    assert_eq!(gps_harness.state().req, Some(ConnectionCommand::MockGps));
    gps_harness.get_by_label("Disconnect").click();
    gps_harness.run();
    assert_eq!(
        gps_harness.state().req,
        Some(ConnectionCommand::DisconnectGps)
    );
}
