//! Async unit tests for [`DetectiveXDriver`] across HTTP (`/remote/v1/...`) and USB
//! (`Detective-X` + legacy `Detective` family) mock transports.

use detective_x::transport::MockHttpDoseChannel;
use detective_x::{
    DetectiveUsbVariant, DetectiveX, DetectiveXHttp, DetectiveXUsb, GpsFix, MockHttpTransport,
    MockUsbTransport,
};

use super::{
    DEFAULT_PORT, DetectiveXDriver, PRODUCT_ID_DETECTIVE_X, USB_PRODUCT_IDS, VENDOR_ID,
};
use crate::device_wrapper_base::{ConnectionType, SettingValue};
use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{DeviceLink, LinkError, LinkStatus};

#[test]
fn exported_constants_cover_all_seven_detective_usb_pids() {
    assert_eq!(DEFAULT_PORT, 80);
    assert_eq!(VENDOR_ID, 0x0A2D);
    assert_eq!(PRODUCT_ID_DETECTIVE_X, 0x003F);
    assert_eq!(
        USB_PRODUCT_IDS,
        &[0x0010, 0x001A, 0x0022, 0x0023, 0x0031, 0x003E, 0x003F]
    );
}

#[tokio::test]
async fn http_parity_calibration_descending_gps_409_423_non_destructive_and_close() {
    for already_status in [409_u16, 423_u16] {
        let mock = MockHttpTransport::new("192.168.1.50");
        mock.set_already_acquiring_status(already_status);
        mock.set_acquiring(true); // Already running on connect!
        mock.set_battery_pct(88.4);
        mock.set_crystal_temp_k(85.15); // -188.0 C
        mock.set_gps(Some(GpsFix {
            latitude: 48.1351,
            longitude: 11.5820,
        }));
        // Ascending [a0, a1, a2] -> LuRaCs expects descending [a2, a1, a0].
        mock.set_calibration_coefficients(Some(vec![0.5, 0.25, 0.001]));
        mock.set_spectrum(vec![10.0, 20.0, 30.0, 40.0], "PT9S", "PT10S");
        mock.set_dose_count_rate(
            MockHttpDoseChannel {
                detector_type: "Gamma".to_owned(),
                remark: "Current".to_owned(),
                dose_unit: "uSv/h".to_owned(),
                dose_value: 0.42,
                count_unit: "cps".to_owned(),
                count_value: 215.0,
            },
            None,
        );

        let http = DetectiveXHttp::connect_transport(mock).await.unwrap();
        let driver = DetectiveXDriver::from_client(DetectiveX::from(http), "DetectiveX-lab", true);

        assert_eq!(driver.info().connection_type, ConnectionType::Network);
        assert_eq!(driver.base_url(), Some("http://192.168.1.50"));
        assert!(driver.hv_control().is_none());

        // Non-destructive attach tolerates 409 / 423 without clearing spectrum.
        driver.on_reconnect().await.unwrap();

        let spec = driver.read_spectrum().await.unwrap();
        assert_eq!(spec.y_axis.len(), 4);
        assert!((spec.y_axis[3] - 40.0).abs() < f64::EPSILON);
        assert!((spec.live_time - 9.0).abs() < 1e-6);
        assert!((spec.real_time.unwrap() - 10.0).abs() < 1e-6);
        assert_eq!(spec.calib_coeff, Some(vec![0.001, 0.25, 0.5]));
        assert_eq!(driver.info().channels, 4);

        let rt = driver.read_realtime().await.unwrap();
        assert!((rt.cps - 215.0).abs() < f64::EPSILON);
        assert!((rt.dr - 0.42).abs() < 1e-9);
        assert!((rt.dead_time - 10.0).abs() < 1e-6);

        let st = driver.read_status().await.unwrap();
        assert_eq!(st.battery, Some(88));
        assert!((st.temperature - (-188.0)).abs() < 1e-2);
        assert_eq!(st.connection_type, Some(ConnectionType::Network));

        let gps = driver.read_gps().await.expect("GPS should be populated");
        assert_eq!(gps.source, "DetectiveX");
        assert!(gps.valid);
        assert!((gps.latitude.unwrap() - 48.1351).abs() < 1e-4);
        assert!((gps.longitude.unwrap() - 11.5820).abs() < 1e-4);

        // start_acquisition also handles already-acquiring cleanly.
        driver.start_acquisition().await.unwrap();
        driver.stop_acquisition().await.unwrap();
        driver.reset_spectrum().await.unwrap();

        // Lifecycle close drops HTTP client cleanly.
        driver.link().close().await.unwrap();
        assert_eq!(driver.link().status(), LinkStatus::Disconnected);
        assert!(matches!(
            driver.read_status().await,
            Err(DeviceError::Link(LinkError::Disconnected(_)))
        ));
    }
}

#[tokio::test]
async fn http_tolerates_404_calibration_and_respects_use_gps_false() {
    let mock = MockHttpTransport::new("10.0.0.5");
    mock.set_calibration_coefficients(None); // HTTP 404
    mock.set_gps(Some(GpsFix {
        latitude: 52.5,
        longitude: 13.4,
    }));

    let http = DetectiveXHttp::connect_transport(mock).await.unwrap();
    let driver = DetectiveXDriver::from_client(DetectiveX::from(http), "DetectiveX-nogps", false);
    driver.on_reconnect().await.unwrap();
    let _ = driver.read_status().await.unwrap();
    assert!(driver.read_gps().await.is_none());

    let spec = driver.read_spectrum().await.unwrap();
    assert_eq!(spec.calib_coeff, None);
}

#[tokio::test]
async fn usb_detective_x_and_legacy_detective_non_destructive_hpge_controls_and_close() {
    for variant in [
        DetectiveUsbVariant::DetectiveX,
        DetectiveUsbVariant::MicroDetective,
    ] {
        let mut mock = MockUsbTransport::new(variant).with_serial("DX-USB-7");
        mock.set_pha_view0(&[15, 25, 35, 45]);
        mock.set_timers_ticks(450, 500); // 9 s live, 10 s real
        mock.set_detector_temp_k(86.15); // -187.0 C

        // Pre-configure running acquisition so we verify non-destructive attach.
        let pre = DetectiveXUsb::from_transport(mock);
        pre.acquisition().start().await.unwrap();
        let usb = DetectiveXUsb::connect_transport(pre.into_inner())
            .await
            .unwrap();

        let driver = DetectiveXDriver::from_client(
            DetectiveX::from(usb),
            format!("{}-DX-USB-7", variant.model_name()),
            true,
        );
        assert_eq!(driver.info().connection_type, ConnectionType::Usb);
        assert_eq!(driver.info().model, variant.model_name());
        assert!(driver.hv_control().is_some());

        driver.on_reconnect().await.unwrap();

        // Pre-existing spectrum counts remain intact after non-destructive attach.
        let spec = driver.read_spectrum().await.unwrap();
        assert!((spec.y_axis[0] - 15.0).abs() < f64::EPSILON);
        assert!((spec.y_axis[3] - 45.0).abs() < f64::EPSILON);
        assert!((spec.live_time - 9.0).abs() < 1e-6);
        assert!((spec.real_time.unwrap() - 10.0).abs() < 1e-6);

        // Apply rich USB HPGe settings.
        driver
            .apply_setting("hv_volts", SettingValue::Float(3500.0))
            .await
            .unwrap();
        driver
            .apply_setting("hv_enabled", SettingValue::Bool(true))
            .await
            .unwrap();
        driver
            .apply_setting("hv_polarity", SettingValue::Choice("Negative".into()))
            .await
            .unwrap();
        driver
            .apply_setting("fine_gain", SettingValue::Float(0.75))
            .await
            .unwrap();
        driver
            .apply_setting("coarse_gain", SettingValue::Choice("4".into()))
            .await
            .unwrap();
        driver
            .apply_setting("conversion_gain", SettingValue::Choice("4096".into()))
            .await
            .unwrap();
        assert_eq!(driver.info().channels, 4096);

        driver
            .apply_setting("lld", SettingValue::Int(30))
            .await
            .unwrap();
        driver
            .apply_setting("uld", SettingValue::Int(4000))
            .await
            .unwrap();
        driver
            .apply_setting("shaping_risetime_us", SettingValue::Float(4.0))
            .await
            .unwrap();
        driver
            .apply_setting("shaping_flattop_us", SettingValue::Float(1.0))
            .await
            .unwrap();
        driver
            .apply_setting("gate_mode", SettingValue::Choice("Coincident".into()))
            .await
            .unwrap();
        driver
            .apply_setting("cooler_setpoint_k", SettingValue::Int(100))
            .await
            .unwrap();
        driver
            .apply_setting("headphone_volume", SettingValue::Choice("Loud".into()))
            .await
            .unwrap();
        driver
            .apply_setting("speaker_volume", SettingValue::Choice("Soft".into()))
            .await
            .unwrap();
        driver
            .apply_setting("clicker_sensitivity", SettingValue::Choice("High".into()))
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
            .apply_setting("live_preset", SettingValue::Float(30.0))
            .await
            .unwrap();
        driver
            .apply_setting("real_preset", SettingValue::Float(45.0))
            .await
            .unwrap();

        let settings = driver.read_settings().await.unwrap();
        assert_eq!(settings.get("hv_enabled"), Some(&SettingValue::Bool(true)));
        assert_eq!(
            settings.get("hv_volts"),
            Some(&SettingValue::Float(3500.0))
        );
        assert_eq!(
            settings.get("hv_polarity"),
            Some(&SettingValue::Choice("Negative".into()))
        );
        assert_eq!(
            settings.get("coarse_gain"),
            Some(&SettingValue::Choice("4".into()))
        );
        assert_eq!(
            settings.get("conversion_gain"),
            Some(&SettingValue::Choice("4096".into()))
        );
        assert_eq!(settings.get("lld"), Some(&SettingValue::Int(30)));
        assert_eq!(settings.get("uld"), Some(&SettingValue::Int(4000)));
        assert_eq!(
            settings.get("gate_mode"),
            Some(&SettingValue::Choice("Coincident".into()))
        );
        assert_eq!(
            settings.get("cooler_setpoint_k"),
            Some(&SettingValue::Int(100))
        );
        assert_eq!(
            settings.get("headphone_volume"),
            Some(&SettingValue::Choice("Loud".into()))
        );
        assert_eq!(
            settings.get("speaker_volume"),
            Some(&SettingValue::Choice("Soft".into()))
        );
        assert_eq!(
            settings.get("clicker_sensitivity"),
            Some(&SettingValue::Choice("High".into()))
        );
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
            Some(&SettingValue::Float(30.0))
        );
        assert_eq!(
            settings.get("real_preset"),
            Some(&SettingValue::Float(45.0))
        );

        let st = driver.read_status().await.unwrap();
        assert_eq!(st.connection_type, Some(ConnectionType::Usb));
        assert!((st.desired_voltage - 3500.0).abs() < f64::EPSILON);
        assert!((st.lower_level_discriminator - 30.0).abs() < f64::EPSILON);
        assert!((st.upper_level_discriminator - 4000.0).abs() < f64::EPSILON);
        assert!((st.temperature - (-187.0)).abs() < 1e-2);

        let rt = driver.read_realtime().await.unwrap();
        assert!(rt.cps.is_finite());

        // Lifecycle close drops USB handle cleanly.
        driver.link().close().await.unwrap();
        assert_eq!(driver.link().status(), LinkStatus::Disconnected);
        assert!(matches!(
            driver.read_status().await,
            Err(DeviceError::Link(LinkError::Disconnected(_)))
        ));
    }
}
