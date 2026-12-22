//! Async unit tests for [`DigiDartDriver`] across USB classic, USB `digiDART-LF`,
//! and RS-232 serial mock transports.

use digidart::protocol::opcodes;
use digidart::transport::mock::MockTransport;
use digidart::{DigiDartModel, TransportKind};

use super::{DEFAULT_SERIAL_BAUD_RATE, DigiDartDriver, PRODUCT_ID, PRODUCT_ID_LF, VENDOR_ID};
use crate::device_wrapper_base::{ConnectionType, SettingValue};
use crate::driver::{DeviceDriver as _, DeviceError};
use crate::link::{DeviceLink as _, LinkError, LinkStatus};

fn u32_be(val: u32) -> Vec<u8> {
    val.to_be_bytes().to_vec()
}

fn u32x2_be(first: u32, second: u32) -> Vec<u8> {
    [first.to_be_bytes(), second.to_be_bytes()].concat()
}

fn u32x4_be(w0: u32, w1: u32, w2: u32, w3: u32) -> Vec<u8> {
    [
        w0.to_be_bytes(),
        w1.to_be_bytes(),
        w2.to_be_bytes(),
        w3.to_be_bytes(),
    ]
    .concat()
}

fn padded_str(text: &str, len: usize) -> Vec<u8> {
    let mut buf = vec![0_u8; len];
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(len);
    if let (Some(dst), Some(src)) = (buf.get_mut(..copy_len), bytes.get(..copy_len)) {
        dst.copy_from_slice(src);
    }
    buf
}

#[test]
fn exported_constants_match_digidart_crate() {
    assert_eq!(VENDOR_ID, 0x0A2D);
    assert_eq!(PRODUCT_ID, 0x0005);
    assert_eq!(PRODUCT_ID_LF, 0x0021);
    assert_eq!(DEFAULT_SERIAL_BAUD_RATE, 38_400);
}

#[tokio::test]
async fn usb_classic_non_destructive_attach_does_not_clear_or_restart_running_unit() {
    let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
    let handle = mock.handle();

    // on_reconnect sequence:
    // 1. SHOW_GAIN_CONVERSION -> 16384
    handle.push_exchange_raw(0, 0, u32_be(0x4000));
    // 2. SHOW_NAI -> 0 (Ge, 5000 V limit)
    handle.push_exchange_raw(0, 0, u32_be(0));
    // 3. SHOW_CGAIN_SPECIAL -> 1 (up to 32768)
    handle.push_exchange_raw(0, 0, u32_be(1));
    // 4. SHOW_VERSION -> "DART-2.1"
    handle.push_exchange_raw(0, 0, padded_str("DART-2.1", 128));
    // 5. SHOW_STATUS -> active_mask = 1 (already running!)
    handle.push_exchange_raw(0, 0, u32x4_be(500, 520, 1, 0x0004));

    let driver = DigiDartDriver::from_transport(
        mock,
        "digiDART-SN1",
        "USB:0a2d:0005:SN1",
        ConnectionType::Usb,
    );
    driver.on_reconnect().await.unwrap();

    assert_eq!(driver.info().channels, 0x4000);
    assert_eq!(driver.info().model, "digiDART");
    assert_eq!(driver.info().connection_type, ConnectionType::Usb);

    let log = handle.recorded_exchanges();
    assert_eq!(log.len(), 5);
    assert!(
        log.iter().all(|ex| ex.opcode != opcodes::CLEAR
            && ex.opcode != opcodes::CLEAR_ALL
            && ex.opcode != opcodes::START),
        "non-destructive attach on running unit must never send CLEAR or START"
    );
}

#[tokio::test]
async fn usb_lf_idle_attach_starts_without_clearing_and_reads_crm_status_and_spectrum() {
    let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDartLf);
    let handle = mock.handle();

    // on_reconnect (DigiDartLf does not send SHOW_CGAIN_SPECIAL):
    handle.push_exchange_raw(0, 0, u32_be(1024)); // SHOW_GAIN_CONVERSION
    handle.push_exchange_raw(0, 0, u32_be(1)); // SHOW_NAI -> NaI (1500 V limit!)
    handle.push_exchange_raw(0, 0, padded_str("LF-1.0", 128)); // SHOW_VERSION
    handle.push_exchange_raw(0, 0, u32x4_be(0, 0, 0, 0)); // SHOW_STATUS (idle)
    handle.push_exchange_raw(0, 0, vec![]); // START

    // read_realtime: SHOW_CRM + SHOW_STATUS (dead_time_percent)
    handle.push_exchange_raw(0, 0, 1_540_i32.to_be_bytes().to_vec());
    handle.push_exchange_raw(0, 0, u32x4_be(900, 1000, 1, 0x0004)); // 10% dead time

    // read_status: SHOW_HV_ACTUAL, SHOW_HV_TARGET, SHOW_LLD, SHOW_ULD,
    // SHOW_GAIN_FINE, SHOW_DETECTOR_TEMPERATURE, SHOW_MONITOR_MAXIMUM + label + value
    handle.push_exchange_raw(0, 0, u32x2_be(848, 0x0004));
    handle.push_exchange_raw(0, 0, u32x2_be(850, 0x0004));
    handle.push_exchange_raw(0, 0, u32_be(20));
    handle.push_exchange_raw(0, 0, u32_be(1000)); // real SHOW_ULD!
    handle.push_exchange_raw(0, 0, u32_be(150_000)); // fine gain ~ 0.7629
    handle.push_exchange_raw(0, 0, 23.5_f32.to_be_bytes().to_vec()); // SMART-1 temp C
    handle.push_exchange_raw(0, 0, u32_be(1)); // SHOW_MONITOR_MAXIMUM = 1
    handle.push_exchange_raw(0, 0, padded_str("Battery Capacity", 128));
    handle.push_exchange_raw(0, 0, padded_str("87%", 128));

    // read_spectrum: SHOW_STATUS + read_channels(0..1024)
    handle.push_exchange_raw(0, 0, u32x4_be(1000, 1050, 1, 0x0004)); // 20 s live, 21 s true
    let mut words = vec![0_u32; 1024];
    if let Some(slot) = words.get_mut(42) {
        *slot = 0x0309 | 0x8000_0000; // 777 with ROI bit stripped cleanly!
    }
    handle.push_read_channels(Ok(words));

    // USB-only PUR control
    handle.push_exchange_raw(0, 0, vec![]); // ENABLE_PUR

    let driver = DigiDartDriver::from_transport(
        mock,
        "digiDART-LF-1",
        "USB:0a2d:0021:LF1",
        ConnectionType::Usb,
    );
    driver.on_reconnect().await.unwrap();
    assert_eq!(driver.info().model, "digiDART-LF");
    assert_eq!(driver.info().channels, 1024);

    // Hardware NaI HV limit (1500 V) is enforced!
    assert!(matches!(
        driver
            .apply_setting("hv_volts", SettingValue::Float(2000.0))
            .await,
        Err(DeviceError::Protocol(_))
    ));

    let rt = driver.read_realtime().await.unwrap();
    assert!((rt.cps - 1540.0_f64).abs() < f64::EPSILON);
    assert!((rt.dead_time - 10.0_f64).abs() < 1e-6_f64);

    let st = driver.read_status().await.unwrap();
    assert_eq!(st.connection_type, Some(ConnectionType::Usb));
    assert!((st.voltage - 848.0_f64).abs() < f64::EPSILON);
    assert!((st.desired_voltage - 850.0_f64).abs() < f64::EPSILON);
    assert!((st.lower_level_discriminator - 20.0_f64).abs() < f64::EPSILON);
    assert!((st.upper_level_discriminator - 1000.0_f64).abs() < f64::EPSILON);
    assert!((st.temperature - 23.5_f64).abs() < 1e-4_f64);
    assert_eq!(st.battery, Some(87));

    let spec = driver.read_spectrum().await.unwrap();
    assert_eq!(spec.y_axis.len(), 1024);
    assert!((spec.y_axis.get(42).copied().unwrap() - 777.0_f64).abs() < f64::EPSILON);
    assert!((spec.live_time - 20.0_f64).abs() < 1e-6_f64);
    assert!((spec.real_time.unwrap() - 21.0_f64).abs() < 1e-6_f64);

    driver
        .apply_setting("pur_enabled", SettingValue::Bool(true))
        .await
        .unwrap();
}

fn push_serial_read_settings_responses(handle: &digidart::transport::mock::MockHandle) {
    // read_settings sequence (serial string lengths = 32 bytes for SHOW_GATE):
    handle.push_exchange_raw(0, 0, u32x2_be(1200, 0x0004)); // SHOW_HV_TARGET (enabled)
    handle.push_exchange_raw(0, 0, u32_be(0)); // SHOW_HV_POLARITY = Negative
    handle.push_exchange_raw(0, 0, u32_be(196_607)); // SHOW_GAIN_FINE
    handle.push_exchange_raw(0, 0, u32_be(4)); // SHOW_GAIN_COARSE
    handle.push_exchange_raw(0, 0, u32_be(4096)); // SHOW_GAIN_CONVERSION
    handle.push_exchange_raw(0, 0, u32_be(12)); // SHOW_LLD
    handle.push_exchange_raw(0, 0, u32_be(4000)); // SHOW_ULD
    handle.push_exchange_raw(0, 0, u32_be(10)); // SHOW_SHAPING_RISETIME -> 2.0 us
    handle.push_exchange_raw(0, 0, u32_be(8)); // SHOW_SHAPING_FLATTOP -> 0.8 us
    handle.push_exchange_raw(0, 0, padded_str("3INH", 32)); // SHOW_GATE
    handle.push_exchange_raw(0, 0, u32_be(1)); // SHOW_BLR_AUTO
    handle.push_exchange_raw(0, 0, u32_be(1)); // SHOW_GAIN_STABILIZATION
    handle.push_exchange_raw(0, 0, u32_be(0)); // SHOW_ZERO_STABILIZATION
    handle.push_exchange_raw(0, 0, u32_be(500)); // SHOW_LIVE_PRESET = 10 s
    handle.push_exchange_raw(0, 0, u32_be(1000)); // SHOW_TRUE_PRESET = 20 s
    // Note: SHOW_PUR is USB-only and skipped without wire I/O on RS-232.
    handle.push_exchange_raw(0, 0, u32_be(0)); // SHOW_ZDT
}

#[tokio::test]
async fn serial_transport_conversion_gain_updates_channels_settings_roundtrip_and_close() {
    let mock = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
    let handle = mock.handle();

    // apply_setting("conversion_gain", "4096")
    handle.push_exchange_raw(0, 0, vec![]);
    // apply_setting("hv_polarity", "Negative")
    handle.push_exchange_raw(0, 0, vec![]);
    // apply_setting("gate_mode", "Inhibit") -> RS-232 uses 0x0122!
    handle.push_exchange_raw(0, 0, vec![]);
    // apply_setting("auto_pz", Action)
    handle.push_exchange_raw(0, 0, vec![]);

    push_serial_read_settings_responses(&handle);

    let driver = DigiDartDriver::from_transport(
        mock,
        "digiDART-/dev/ttyUSB0",
        "SER:/dev/ttyUSB0@38400",
        ConnectionType::Serial,
    );
    assert_eq!(driver.info().connection_type, ConnectionType::Serial);
    assert!(
        !driver
            .info()
            .settings_schema
            .iter()
            .any(|desc| desc.id == "zdt_enabled"),
        "read-only zdt_enabled must not appear in writable settings_schema"
    );

    driver
        .apply_setting("conversion_gain", SettingValue::Choice("4096".into()))
        .await
        .unwrap();
    assert_eq!(driver.info().channels, 4096);

    driver
        .apply_setting("hv_polarity", SettingValue::Choice("Negative".into()))
        .await
        .unwrap();
    driver
        .apply_setting("gate_mode", SettingValue::Choice("Inhibit".into()))
        .await
        .unwrap();
    driver
        .apply_setting("auto_pz", SettingValue::Action)
        .await
        .unwrap();
    assert!(matches!(
        driver
            .apply_setting("zdt_enabled", SettingValue::Bool(true))
            .await,
        Err(DeviceError::NotSupported(_))
    ));

    let settings = driver.read_settings().await.unwrap();
    for (id, expected) in [
        ("hv_enabled", SettingValue::Bool(true)),
        ("hv_volts", SettingValue::Float(1200.0)),
        ("hv_polarity", SettingValue::Choice("Negative".into())),
        ("coarse_gain", SettingValue::Choice("4".into())),
        ("conversion_gain", SettingValue::Choice("4096".into())),
        ("lld", SettingValue::Int(12)),
        ("uld", SettingValue::Int(4000)),
        ("gate_mode", SettingValue::Choice("Inhibit".into())),
        ("blr_auto", SettingValue::Bool(true)),
        ("zdt_enabled", SettingValue::Bool(false)),
        ("live_preset", SettingValue::Float(10.0)),
        ("real_preset", SettingValue::Float(20.0)),
    ] {
        assert_eq!(settings.get(id), Some(&expected), "mismatch for {id}");
    }
    assert_eq!(settings.get("pur_enabled"), None);

    let log = handle.recorded_exchanges();
    assert_eq!(
        log.get(2).expect("gate_mode exchange missing").opcode,
        opcodes::SET_GATE_INHIBIT_SERIAL
    );

    // Close lifecycle link drops underlying transport cleanly.
    driver.link().close().await.unwrap();
    assert_eq!(driver.link().status(), LinkStatus::Disconnected);
    assert!(matches!(
        driver.read_realtime().await,
        Err(DeviceError::Link(LinkError::Disconnected(_)))
    ));
}
