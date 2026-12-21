//! Async unit tests for [`DigiBaseDriver`] across USB (`digiBASE` & `digiBASE-RH`)
//! and Ethernet (`digiBASE-E`) mock transports.

use std::time::Duration;

use digibase::{
    DigiBase, DigiBaseE, DigiBaseUsb, DigiBaseUsbVariant, MockEthernetTransport, MockUsbTransport,
};

use super::{
    DEFAULT_ETHERNET_PORT, DigiBaseDriver, PRODUCT_ID_RH, PRODUCT_ID_STD, VENDOR_ID,
    parse_ethernet_target,
};
use crate::device_wrapper_base::{ConnectionType, SettingValue};
use crate::devices::ortec_common::ORTEC_RBF_DIR_ENV;
use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};

#[test]
fn exported_usb_and_ethernet_constants_match_ortec_spec() {
    assert_eq!(VENDOR_ID, 0x0A2D);
    assert_eq!(PRODUCT_ID_STD, 0x000F);
    assert_eq!(PRODUCT_ID_RH, 0x001F);
    assert_eq!(DEFAULT_ETHERNET_PORT, 41_598);

    assert_eq!(
        parse_ethernet_target("192.168.1.50").unwrap(),
        "192.168.1.50:41598"
    );
    assert_eq!(
        parse_ethernet_target("NET:192.168.1.50:50000").unwrap(),
        "192.168.1.50:50000"
    );
    assert_eq!(
        parse_ethernet_target("http://10.0.0.2/status").unwrap(),
        "10.0.0.2:41598"
    );
    assert_eq!(parse_ethernet_target("::1").unwrap(), "[::1]:41598");
    assert_eq!(
        parse_ethernet_target("[2001:db8::1]:42000").unwrap(),
        "[2001:db8::1]:42000"
    );
    assert!(parse_ethernet_target("   ").is_err());
}

#[tokio::test]
async fn usb_standard_and_rh_non_destructive_attach_preserves_running_spectrum() {
    for variant in [
        DigiBaseUsbVariant::Standard,
        DigiBaseUsbVariant::RadiationHardened,
    ] {
        let mut mock = MockUsbTransport::new(variant).with_serial("SN-DB-1");
        mock.set_pha_channel(100, 420);
        mock.set_pha_channel(200, 880);
        let usb = DigiBaseUsb::from_transport(mock, variant);
        usb.acquisition().start().await.unwrap();

        let driver = DigiBaseDriver::from_client(
            DigiBase::from(usb),
            format!("{}-SN-DB-1", variant.model_name()),
            format!("USB:0a2d:{:04x}:SN-DB-1", variant.pid()),
            ReconnectPolicy::never(),
        );
        assert_eq!(driver.info().connection_type, ConnectionType::Usb);
        assert_eq!(driver.info().model, variant.model_name());
        assert_eq!(driver.info().channels, 1024);

        // Non-destructive attach must keep the existing spectrum intact!
        driver.on_reconnect().await.unwrap();

        let spec = driver.read_spectrum().await.unwrap();
        assert_eq!(spec.y_axis.len(), 1024);
        assert!((spec.y_axis[100] - 420.0).abs() < f64::EPSILON);
        assert!((spec.y_axis[200] - 880.0).abs() < f64::EPSILON);

        // Explicit reset clears the spectrum.
        driver.reset_spectrum().await.unwrap();
        let cleared = driver.read_spectrum().await.unwrap();
        assert!((cleared.y_axis[100] - 0.0).abs() < f64::EPSILON);
    }
}

#[tokio::test]
async fn usb_idle_attach_starts_acquisition_and_roundtrips_hv_amp_settings() {
    let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard).with_serial("SN-IDLE");
    mock.set_pha_channel(10, 50);
    let usb = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);
    let driver = DigiBaseDriver::from_client(
        DigiBase::from(usb),
        "digiBASE-SN-IDLE",
        "USB:0a2d:000f:SN-IDLE",
        ReconnectPolicy::never(),
    );

    // Idle device starts acquisition without wiping pre-existing channel counts.
    driver.on_reconnect().await.unwrap();
    let spec = driver.read_spectrum().await.unwrap();
    assert!((spec.y_axis[10] - 50.0).abs() < f64::EPSILON);

    // Stop so preset updates are accepted (hardware rejects preset changes while running).
    driver.stop_acquisition().await.unwrap();

    // Round-trip HV, amp, shaping, stabilizer, gate, and presets.
    driver
        .apply_setting("hv_volts", SettingValue::Float(750.0))
        .await
        .unwrap();
    driver
        .apply_setting("hv_enabled", SettingValue::Bool(true))
        .await
        .unwrap();
    driver
        .apply_setting("fine_gain", SettingValue::Float(0.85))
        .await
        .unwrap();
    driver
        .apply_setting("lld", SettingValue::Int(24))
        .await
        .unwrap();
    driver
        .apply_setting("uld", SettingValue::Int(980))
        .await
        .unwrap();
    driver
        .apply_setting("ext_gate_mode", SettingValue::Choice("Coincidence".into()))
        .await
        .unwrap();
    driver
        .apply_setting("pulse_width_us", SettingValue::Float(1.5))
        .await
        .unwrap();
    driver
        .apply_setting("zero_offset", SettingValue::Int(-120))
        .await
        .unwrap();
    driver
        .apply_setting("pur_enabled", SettingValue::Bool(true))
        .await
        .unwrap();
    driver
        .apply_setting("gain_stabilizer", SettingValue::Bool(true))
        .await
        .unwrap();
    driver
        .apply_setting("zero_stabilizer", SettingValue::Bool(true))
        .await
        .unwrap();
    driver
        .apply_setting("live_preset", SettingValue::Float(15.0))
        .await
        .unwrap();
    driver
        .apply_setting("real_preset", SettingValue::Float(30.0))
        .await
        .unwrap();

    let settings = driver.read_settings().await.unwrap();
    assert_eq!(settings.get("hv_enabled"), Some(&SettingValue::Bool(true)));
    match settings.get("hv_volts") {
        Some(SettingValue::Float(v)) => assert!((*v - 750.0).abs() < 2.0),
        other => panic!("unexpected hv_volts: {other:?}"),
    }
    match settings.get("fine_gain") {
        Some(SettingValue::Float(g)) => assert!((*g - 0.85).abs() < 0.01),
        other => panic!("unexpected fine_gain: {other:?}"),
    }
    assert_eq!(settings.get("lld"), Some(&SettingValue::Int(24)));
    assert_eq!(settings.get("uld"), Some(&SettingValue::Int(980)));
    assert_eq!(
        settings.get("ext_gate_mode"),
        Some(&SettingValue::Choice("Coincidence".into()))
    );
    assert_eq!(settings.get("zero_offset"), Some(&SettingValue::Int(-120)));
    assert_eq!(settings.get("pur_enabled"), Some(&SettingValue::Bool(true)));
    assert_eq!(
        settings.get("gain_stabilizer"),
        Some(&SettingValue::Bool(true))
    );
    assert_eq!(
        settings.get("zero_stabilizer"),
        Some(&SettingValue::Bool(true))
    );
    assert_eq!(
        settings.get("live_preset"),
        Some(&SettingValue::Float(15.0))
    );
    assert_eq!(
        settings.get("real_preset"),
        Some(&SettingValue::Float(30.0))
    );

    let st = driver.read_status().await.unwrap();
    assert_eq!(st.connection_type, Some(ConnectionType::Usb));
    assert!((st.desired_voltage - 750.0).abs() < 2.0);
    assert!((st.lower_level_discriminator - 24.0).abs() < f64::EPSILON);
    assert!((st.upper_level_discriminator - 980.0).abs() < f64::EPSILON);
    assert!(st.temperature.is_nan());

    let rt = driver.read_realtime().await.unwrap();
    assert!(rt.cps.is_finite());
    assert!(rt.dr.is_nan());
}

#[tokio::test]
async fn usb_unconfigured_fpga_maps_to_actionable_hardware_error() {
    let mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::Standard);
    let usb = DigiBaseUsb::connect_transport(mock, None).await.unwrap();
    let driver = DigiBaseDriver::from_client(
        DigiBase::from(usb),
        "digiBASE-cold",
        "USB:0a2d:000f",
        ReconnectPolicy::never(),
    );

    let err = driver.on_reconnect().await.unwrap_err();
    match err {
        DeviceError::Hardware(msg) => {
            assert!(msg.contains("digiBase.rbf"));
            assert!(msg.contains(ORTEC_RBF_DIR_ENV));
        }
        other => panic!("expected actionable Hardware error, got {other:?}"),
    }
}

#[tokio::test]
async fn ethernet_digibase_e_supports_crm_temp_shaping_conversion_gain_and_close() {
    let mut mock = MockEthernetTransport::new();
    mock.set_pha_channel(50, 1234);
    mock.set_reg_u32(0x0100, 4321); // REG_CRM
    mock.set_reg_u32(0x3218, 900); // REG_LIVE_TIME = 9.0 s (10 ms ticks)
    mock.set_reg_u32(0x321C, 1000); // REG_REAL_TIME = 10.0 s (10 ms ticks)
    let eth = DigiBaseE::from_transport(mock);
    let driver = DigiBaseDriver::from_client(
        DigiBase::from(eth),
        "digiBASE-E-lab",
        "NET:192.168.1.50:41598",
        ReconnectPolicy::network_default(),
    );

    assert_eq!(driver.info().connection_type, ConnectionType::Network);
    assert_eq!(driver.info().model, "digiBASE-E");

    driver.on_reconnect().await.unwrap();

    // Realtime uses hardware CRM + dead-time computation from 10 ms ticks.
    let rt = driver.read_realtime().await.unwrap();
    assert!((rt.cps - 4321.0).abs() < f64::EPSILON);
    assert!((rt.dead_time - 10.0).abs() < 1e-6);

    // Spectrum preserves counts and durations.
    let spec = driver.read_spectrum().await.unwrap();
    assert_eq!(spec.y_axis.len(), 2048);
    assert!((spec.y_axis[50] - 1234.0).abs() < f64::EPSILON);
    assert!((spec.live_time - 9.0).abs() < 1e-6);
    assert!((spec.real_time.unwrap() - 10.0).abs() < 1e-6);

    // Stop to change conversion gain and presets.
    driver.stop_acquisition().await.unwrap();
    driver
        .apply_setting("conversion_gain", SettingValue::Choice("1024".into()))
        .await
        .unwrap();
    assert_eq!(driver.info().channels, 1024);

    driver
        .apply_setting("shaping_risetime_us", SettingValue::Float(1.20))
        .await
        .unwrap();
    driver
        .apply_setting("shaping_flattop_us", SettingValue::Float(0.80))
        .await
        .unwrap();
    driver
        .apply_setting("ext_gate_mode", SettingValue::Choice("Coincidence".into()))
        .await
        .unwrap();
    driver
        .apply_setting("pur_enabled", SettingValue::Bool(true))
        .await
        .unwrap();
    driver
        .apply_setting("live_preset", SettingValue::Float(60.0))
        .await
        .unwrap();

    let settings = driver.read_settings().await.unwrap();
    assert_eq!(
        settings.get("conversion_gain"),
        Some(&SettingValue::Choice("1024".into()))
    );
    match settings.get("shaping_risetime_us") {
        Some(SettingValue::Float(v)) => assert!((*v - 1.20).abs() < 0.05),
        other => panic!("unexpected shaping_risetime_us: {other:?}"),
    }
    match settings.get("shaping_flattop_us") {
        Some(SettingValue::Float(v)) => assert!((*v - 0.80).abs() < 0.05),
        other => panic!("unexpected shaping_flattop_us: {other:?}"),
    }
    assert_eq!(
        settings.get("ext_gate_mode"),
        Some(&SettingValue::Choice("Coincidence".into()))
    );
    assert_eq!(settings.get("pur_enabled"), Some(&SettingValue::Bool(true)));
    assert_eq!(
        settings.get("live_preset"),
        Some(&SettingValue::Float(60.0))
    );

    let st = driver.read_status().await.unwrap();
    assert_eq!(st.connection_type, Some(ConnectionType::Network));
    assert!(st.temperature.is_finite());

    // Closing OrtecLifecycleLink transitions link to Disconnected and rejects subsequent I/O.
    driver.link().close().await.unwrap();
    assert_eq!(driver.link().status(), LinkStatus::Disconnected);
    assert!(matches!(
        driver.read_status().await,
        Err(DeviceError::Link(LinkError::Disconnected(_)))
    ));
    assert!(matches!(
        driver.link().recv(Duration::from_millis(10)).await,
        Err(LinkError::Fatal(_))
    ));
}

#[tokio::test]
async fn close_seals_client_slot_against_concurrent_reconnect_replacement() {
    use std::sync::Arc;

    let initial = DigiBaseE::from_transport(MockEthernetTransport::new());
    let driver = DigiBaseDriver::from_client(
        DigiBase::from(initial),
        "digiBASE-E-race",
        "NET:192.168.1.50:41598",
        ReconnectPolicy::network_default(),
    );

    // While open, a reconnect replacement swaps the slot cleanly.
    let mut replacement_mock = MockEthernetTransport::new();
    replacement_mock.set_reg_u32(0x0100, 999);
    let replacement_open = Arc::new(DigiBase::from(DigiBaseE::from_transport(replacement_mock)));
    driver
        .try_replace_client(Arc::clone(&replacement_open))
        .expect("open slot should accept client replacement");
    assert_eq!(Arc::strong_count(&replacement_open), 2);
    drop(replacement_open);

    let rt = driver.read_realtime().await.unwrap();
    assert!((rt.cps - 999.0).abs() < f64::EPSILON);

    // Closing seals the slot permanently and drops the live client.
    driver.link().close().await.unwrap();

    // A late reconnect racing with close() must be rejected and must not install its client.
    let late_client = Arc::new(DigiBase::from(DigiBaseE::from_transport(
        MockEthernetTransport::new(),
    )));
    let late_weak = Arc::downgrade(&late_client);
    let err = driver.try_replace_client(late_client).unwrap_err();
    assert!(matches!(err, LinkError::Disconnected(_)));
    assert!(
        late_weak.upgrade().is_none(),
        "rejected replacement client must be dropped immediately"
    );

    // Subsequent I/O remains disconnected.
    assert!(matches!(
        driver.read_status().await,
        Err(DeviceError::Link(LinkError::Disconnected(_)))
    ));
}
