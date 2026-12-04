use std::sync::mpsc;
use std::time::Instant;
use super::ble::BleScanMessage;
use crate::gui::events::{BleDeviceKind, ConnectionCommand, NetworkDeviceKind, UsbDeviceKind};
use super::*;

#[test]
fn test_ble_device_kind_resolve() {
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
fn test_usb_device_kind_resolve() {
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
        UsbDeviceKind::Auto.resolve(0x1234, 0x5678, "RadiaCode 103"),
        Some(UsbDeviceKind::Radiacode)
    );
    assert_eq!(UsbDeviceKind::Auto.resolve(0x1234, 0x5678, "Mouse"), None);
}

#[test]
fn test_ble_priority_sorting() {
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
    assert_eq!(sorted[0].name, "RadiaCode-102");
    assert_eq!(sorted[1].name, "RaySID");
    assert_eq!(sorted[2].name, "Alpha");
}

#[test]
fn test_usb_priority_sorting() {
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
    assert_eq!(sorted[0].product, "RadiaCode");
    assert_eq!(sorted[1].product, "Keyboard");
}

#[test]
fn test_driver_library_dialog_reload() {
    let mut dialog = DriverLibraryDialog::new();
    assert!(!dialog.open);
    assert!(dialog.drivers.is_empty());

    dialog.open();
    assert!(dialog.open);

    let dir = std::env::temp_dir().join("luracs_test_driver_library");
    let _res = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("zebra.so"), b"").unwrap();
    std::fs::write(dir.join("alpha.py"), b"").unwrap();
    std::fs::create_dir_all(dir.join("subdir")).unwrap();

    dialog.reload(&dir);
    assert_eq!(dialog.drivers.len(), 2);
    assert_eq!(dialog.drivers[0].file_name().unwrap(), "alpha.py");
    assert_eq!(dialog.drivers[1].file_name().unwrap(), "zebra.so");
    assert_eq!(dialog.last_dir.as_deref(), Some(dir.as_path()));

    let missing = dir.join("missing");
    dialog.reload(&missing);
    assert!(dialog.drivers.is_empty());
    assert_eq!(dialog.last_dir.as_deref(), Some(missing.as_path()));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_kittest_bluetooth_window() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut win = BluetoothWindow::new();
    let mut closed_harness = Harness::builder().build_ui(|ui| {
        win.render(ui, rt.handle());
        assert!(win.gui_actions.is_empty());
    });
    closed_harness.run();
    drop(closed_harness);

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
    win.open = true;
    win.scanning = true;
    win.rx = Some(rx);
    win.poll_scan();
    assert!(!win.scanning);
    assert_eq!(win.devices[0].name, "RadiaCode-102");

    struct State {
        win: BluetoothWindow,
        last_req: Option<ConnectionCommand>,
        rescan: bool,
        close: bool,
    }
    let mut harness = Harness::builder()
        .with_size(egui::vec2(460.0, 380.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let (req, rescan, close) = st.win.render_contents(ui);
                if req.is_some() {
                    st.last_req = req;
                }
                st.rescan |= rescan;
                st.close |= close;
            },
            State {
                win,
                last_req: None,
                rescan: false,
                close: false,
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
fn test_kittest_usb_window() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut win = UsbWindow::new();
    let mut closed_harness = Harness::builder().build_ui(|ui| {
        win.render(ui, rt.handle());
        assert!(win.gui_actions.is_empty());
    });
    closed_harness.run();
    drop(closed_harness);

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
    win.open = true;
    win.scanning = true;
    win.rx = Some(rx);
    win.poll_scan();
    assert!(!win.scanning);

    struct State {
        win: UsbWindow,
        last_req: Option<ConnectionCommand>,
        rescan: bool,
        close: bool,
    }
    let mut harness = Harness::builder()
        .with_size(egui::vec2(480.0, 380.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let (req, rescan, close) = st.win.render_contents(ui);
                if req.is_some() {
                    st.last_req = req;
                }
                st.rescan |= rescan;
                st.close |= close;
            },
            State {
                win,
                last_req: None,
                rescan: false,
                close: false,
            },
        );
    harness.run();

    harness
        .get_by_label("☢ RadiaCode (0483:f123, RC102)")
        .click();
    harness.run();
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
        })
    );
    assert!(harness.state().close);
}

#[test]
fn test_kittest_network_and_serial_gps_windows() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    // NetworkWindow
    let mut net = NetworkWindow::new();
    let mut closed = Harness::builder().build_ui(|ui| {
        net.render(ui);
        assert!(net.gui_actions.is_empty());
    });
    closed.run();
    drop(closed);

    net.open_with_last_ip("10.0.0.42");
    assert!(net.open);
    struct NetState {
        win: NetworkWindow,
        req: Option<ConnectionCommand>,
        closed: bool,
    }
    let mut net_harness = Harness::builder()
        .with_size(egui::vec2(400.0, 220.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut NetState| {
                let (r, c) = st.win.render_contents(ui);
                if r.is_some() {
                    st.req = r;
                }
                st.closed |= c;
            },
            NetState {
                win: net,
                req: None,
                closed: false,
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

    // SerialGpsWindow
    let mut gps = SerialGpsWindow::new();
    let mut gps_closed = Harness::builder().build_ui(|ui| {
        gps.render(ui, false);
        assert!(gps.gui_actions.is_empty());
    });
    gps_closed.run();
    drop(gps_closed);

    gps.open = true;
    gps.ports = vec![SerialPortEntry {
        port_name: "/dev/ttyUSB0".into(),
        description: "GPS Receiver".into(),
    }];
    struct GpsState {
        win: SerialGpsWindow,
        req: Option<ConnectionCommand>,
        closed: bool,
    }
    let mut gps_harness = Harness::builder()
        .with_size(egui::vec2(460.0, 340.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut GpsState| {
                let (r, c) = st.win.render_contents(ui, true);
                if r.is_some() {
                    st.req = r;
                }
                st.closed |= c;
            },
            GpsState {
                win: gps,
                req: None,
                closed: false,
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
            baud_rate: 4800,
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

#[test]
fn test_kittest_driver_library_dialog() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    let dir = std::env::temp_dir().join("luracs_test_driver_lib_ui");
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("drv_one.so"), b"").unwrap();

    let mut dlg = DriverLibraryDialog::new();
    dlg.open();
    dlg.reload(&dir);

    struct State {
        dlg: DriverLibraryDialog,
        del: bool,
        closed: bool,
    }
    let mut harness = Harness::builder()
        .with_size(egui::vec2(420.0, 320.0))
        .build_ui_state(
            |ui, st: &mut State| {
                let (d, c) = st.dlg.render_contents(ui);
                st.del |= d;
                st.closed |= c;
            },
            State {
                dlg,
                del: false,
                closed: false,
            },
        );
    harness.run();
    harness.get_by_label("drv_one.so").click();
    harness.run();
    harness.get_by_label("Delete Selected").click();
    harness.run();
    assert!(harness.state().del);
    harness.get_by_label("Close").click();
    harness.run();
    assert!(harness.state().closed);
    drop(std::fs::remove_dir_all(&dir));
}
