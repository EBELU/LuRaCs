use std::sync::Arc;

use super::from_link;
use super::protocol::{Opcode, decode_fine_gain, encode_command, encode_fine_gain};
use crate::driver::DeviceDriver;
use crate::link::MockLink;

fn reply_spectrum(counts: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + counts.len() * 4);
    out.extend_from_slice(&0u32.to_be_bytes()); // status = 0
    for &c in counts {
        out.extend_from_slice(&c.to_le_bytes());
    }
    out
}

fn reply_u32_1(val: u32) -> Vec<u8> {
    let mut out = vec![0u8, 0u8];
    out.extend_from_slice(&val.to_be_bytes());
    out
}

fn reply_u32_2(a: u32, b: u32) -> Vec<u8> {
    let mut out = vec![0u8, 0u8];
    out.extend_from_slice(&a.to_be_bytes());
    out.extend_from_slice(&b.to_be_bytes());
    out
}

#[test]
fn test_digidart_command_and_fine_gain_encoding() {
    let pkt = encode_command(Opcode::Clear as u16, 2, &[0, 0x8000]);
    assert_eq!(
        pkt,
        vec![
            0x02, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00
        ]
    );

    assert!(encode_fine_gain(0.40).is_err());
    assert!(encode_fine_gain(1.05).is_err());

    let raw = encode_fine_gain(0.75).unwrap();
    let decoded = decode_fine_gain(raw);
    assert!((decoded - 0.75).abs() < 1e-5);
}

#[tokio::test]
async fn test_digidart_controls_and_error_replies() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let driver = from_link(mock.clone(), "digiDART-ctrl");
    assert_eq!(driver.link().address_name(), "USB:0a2d:0005");

    // start_acquisition (Start) & stop_acquisition (Stop)
    mock.push_incoming(vec![0, 0]);
    driver.start_acquisition().await.unwrap();
    mock.push_incoming(vec![0, 0]);
    driver.stop_acquisition().await.unwrap();

    // HV controls: set_hv_enabled(true) sends Enable + Clear; set_hv_enabled(false) sends Disable only; then set_uld, set_fine_gain
    let hv = driver.hv_control().unwrap();
    mock.push_incoming(vec![0, 0]);
    mock.push_incoming(vec![0, 0]);
    hv.set_hv_enabled(true).await.unwrap();
    mock.push_incoming(vec![0, 0]);
    hv.set_hv_enabled(false).await.unwrap();
    mock.push_incoming(vec![0, 0]);
    hv.set_uld(900.0).await.unwrap();
    mock.push_incoming(vec![0, 0]);
    hv.set_fine_gain(0.75).await.unwrap();

    // Non-zero macro/micro error reply triggers Hardware error
    mock.push_incoming(vec![0x01, 0x02]);
    assert!(driver.start_acquisition().await.is_err());
}

#[tokio::test]
async fn test_digidart_conv_gain_out_of_bounds_rejected() {
    for bad in [0u32, 128, 1000, 32_768, 65_536, u32::MAX] {
        let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
        let driver = from_link(mock.clone(), "digiDART-bad-cg");
        mock.push_incoming(reply_u32_1(bad));
        assert!(
            driver.on_reconnect().await.is_err(),
            "conv_gain={bad} must be rejected"
        );
    }
}

#[tokio::test]
async fn test_digidart_dead_time_and_single_spectrum_read_per_poll() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let driver = from_link(mock.clone(), "digiDART-dt");

    // Configure 512 channels
    mock.push_incoming(reply_u32_1(512));
    mock.push_incoming(vec![0, 0]);
    mock.push_incoming(vec![0, 0]);
    driver.on_reconnect().await.unwrap();

    // read_realtime fetches HV_ACTUAL, SPECTRUM, SHOW_LIVE (450=9s), SHOW_TRUE (500=10s) => 10% dead_time
    let mut counts = vec![0u32; 512];
    counts[5] = 420;
    mock.push_incoming(reply_u32_2(998, 0b100));
    mock.push_incoming(reply_spectrum(&counts));
    mock.push_incoming(reply_u32_1(450));
    mock.push_incoming(reply_u32_1(500));

    let rt = driver.read_realtime().await.unwrap();
    assert!(
        (rt.dead_time - 10.0).abs() < 1e-4,
        "expected 10.0% dead time, got {}",
        rt.dead_time
    );

    let sent_before_spec = mock.sent_packets().len();
    // Immediate read_spectrum should reuse the cached spectrum without another USB read!
    let spec = driver.read_spectrum().await.unwrap();
    assert_eq!(mock.sent_packets().len(), sent_before_spec);
    assert_eq!(spec.y_axis.len(), 512);
    assert!((spec.y_axis[5] - 420.0).abs() < 1e-6);
    assert!((spec.live_time - 9.0).abs() < 1e-6);
    assert!((spec.real_time.unwrap() - 10.0).abs() < 1e-6);
}

#[tokio::test]
async fn test_digidart_hv_control() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let driver = from_link(mock.clone(), "digiDART-hv");
    let hv = driver.hv_control().expect("digiDART supports HvControl");

    // set_hv(900) calls SET_HV then reset_spectrum (CLEAR)
    mock.push_incoming(vec![0, 0]);
    mock.push_incoming(vec![0, 0]);
    hv.set_hv(900.0).await.unwrap();

    // set_lld(20)
    mock.push_incoming(vec![0, 0]);
    hv.set_lld(20.0).await.unwrap();

    let sent = mock.sent_packets();
    assert_eq!(sent[0], encode_command(Opcode::SetHv as u16, 2, &[900]));
    assert_eq!(
        sent[1],
        encode_command(Opcode::Clear as u16, 2, &[0, 0x8000])
    );
    assert_eq!(sent[2], encode_command(Opcode::SetLld as u16, 2, &[20]));
}

#[tokio::test]
async fn test_digidart_hv_ramping_resets_on_drop() {
    use async_trait::async_trait;
    use std::time::Duration;

    use crate::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
    use crate::runner::CancelToken;

    struct PendingRecvLink {
        policy: ReconnectPolicy,
        entered_recv: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl DeviceLink for PendingRecvLink {
        fn address_name(&self) -> &str {
            "USB:pending"
        }
        fn status(&self) -> LinkStatus {
            LinkStatus::Connected
        }
        fn reconnect_policy(&self) -> &ReconnectPolicy {
            &self.policy
        }
        async fn send(&self, _data: &[u8]) -> Result<(), LinkError> {
            Ok(())
        }
        async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
            self.entered_recv.notify_one();
            std::future::pending::<()>().await;
            unreachable!()
        }
        async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
            Ok(())
        }
        async fn close(&self) -> Result<(), LinkError> {
            Ok(())
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let link = Arc::new(PendingRecvLink {
        policy: ReconnectPolicy::never(),
        entered_recv: entered.clone(),
    });
    let driver = Arc::new(from_link(link, "digiDART-drop"));

    let drv_clone = driver.clone();
    let handle = tokio::spawn(async move {
        drop(drv_clone.hv_control().unwrap().set_hv(900.0).await);
    });

    // Wait until set_hv is mid-flight inside recv (hv_ramping == true)
    entered.notified().await;
    assert!(
        driver.is_hv_ramping(),
        "hv_ramping must be true while set_hv is in flight"
    );

    // Abort/drop the in-flight future; RAII guard must reset hv_ramping to false
    handle.abort();
    drop(handle.await);
    assert!(
        !driver.is_hv_ramping(),
        "hv_ramping must reset to false when future is dropped"
    );
}

#[tokio::test]
async fn test_digidart_read_settings_and_schema_and_validation() {
    use crate::device_wrapper_base::{SettingKind, SettingValue};

    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let driver = from_link(mock.clone(), "digiDART-settings");

    // Fine gain schema must match [0.45, 1.0]
    let info = driver.info();
    let fg_desc = info
        .settings_schema
        .iter()
        .find(|d| d.id == "fine_gain")
        .unwrap();
    assert!(matches!(
        fg_desc.kind,
        SettingKind::Float { min, max, .. }
            if (min - 0.45).abs() < 1e-9 && (max - 1.0).abs() < 1e-9
    ));

    // Reject non-finite / out-of-range HV, LLD, ULD before sending any USB packets
    let hv = driver.hv_control().unwrap();
    assert!(hv.set_hv(f64::INFINITY).await.is_err());
    assert!(hv.set_hv(f64::NAN).await.is_err());
    assert!(hv.set_hv(-10.0).await.is_err());
    assert!(hv.set_hv(5001.0).await.is_err());
    assert!(hv.set_lld(f64::NAN).await.is_err());
    assert!(hv.set_lld(-1.0).await.is_err());
    assert!(hv.set_uld(f64::INFINITY).await.is_err());
    assert!(mock.sent_packets().is_empty());

    // Set ULD so it is cached, then read_settings()
    mock.push_incoming(vec![0, 0]);
    hv.set_uld(4096.0).await.unwrap();

    mock.push_incoming(reply_u32_2(1200, 0b100)); // SHOW_HV_TARGET: 1200 V, enabled bit set
    mock.push_incoming(reply_u32_1(25)); // SHOW_LLD
    mock.push_incoming(reply_u32_1(encode_fine_gain(0.75).unwrap())); // SHOW_GAIN_FINE
    mock.push_incoming(reply_u32_1(4)); // SHOW_GAIN_COARSE
    mock.push_incoming(reply_u32_1(8192)); // SHOW_GAIN_CONVERSION

    let settings = driver.read_settings().await.unwrap();
    assert_eq!(settings.get("hv_enabled"), Some(&SettingValue::Bool(true)));
    assert_eq!(settings.get("hv_volts"), Some(&SettingValue::Float(1200.0)));
    assert_eq!(settings.get("lld"), Some(&SettingValue::Int(25)));
    assert_eq!(settings.get("uld"), Some(&SettingValue::Int(4096)));
    assert_eq!(
        settings.get("coarse_gain"),
        Some(&SettingValue::Choice("4".to_string()))
    );
    assert_eq!(
        settings.get("conversion_gain"),
        Some(&SettingValue::Choice("8192".to_string()))
    );
    match settings.get("fine_gain") {
        Some(SettingValue::Float(g)) => assert!((g - 0.75).abs() < 1e-5),
        other => panic!("expected fine_gain Float, got {other:?}"),
    }
}

#[tokio::test]
async fn test_digidart_reconnect_status_and_realtime_cps() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let driver = from_link(mock.clone(), "digiDART-test");

    // 1. on_reconnect: SHOW_GAIN_CONVERSION (512 ch), CLEAR, START (with warning bit 0x08)
    mock.push_incoming(reply_u32_1(512));
    mock.push_incoming(vec![0, 0]);
    mock.push_incoming(vec![0, 0x08]);

    driver.on_reconnect().await.unwrap();
    assert_eq!(driver.info().channels, 512);

    // 2. read_status: SHOW_HV_TARGET, SHOW_HV_ACTUAL, SHOW_LLD, SHOW_GAIN_FINE
    mock.push_incoming(reply_u32_2(1000, 0b100));
    mock.push_incoming(reply_u32_2(998, 0b100));
    mock.push_incoming(reply_u32_1(15));
    mock.push_incoming(reply_u32_1(encode_fine_gain(0.8).unwrap()));

    let status = driver.read_status().await.unwrap();
    assert_eq!(status.desired_voltage, 1000.0);
    assert_eq!(status.voltage, 998.0);
    assert_eq!(status.lower_level_discriminator, 15.0);
    assert!((status.fine_gain - 0.8).abs() < 1e-5);

    // 3. read_realtime sample 1: SHOW_HV_ACTUAL, SPECTRUM (512 ch), SHOW_LIVE (500 ticks = 10s), SHOW_TRUE
    let mut counts1 = vec![0u32; 512];
    counts1[10] = 500;
    mock.push_incoming(reply_u32_2(998, 0b100));
    mock.push_incoming(reply_spectrum(&counts1));
    mock.push_incoming(reply_u32_1(500));
    mock.push_incoming(reply_u32_1(510));

    let rt1 = driver.read_realtime().await.unwrap();
    assert!((rt1.cps - 0.0).abs() < 1e-6);

    // 4. read_realtime sample 2: +300 counts over +100 ticks (2.0s) -> 150.0 CPS
    let mut counts2 = vec![0u32; 512];
    counts2[10] = 800;
    mock.push_incoming(reply_u32_2(998, 0b100));
    mock.push_incoming(reply_spectrum(&counts2));
    mock.push_incoming(reply_u32_1(600));
    mock.push_incoming(reply_u32_1(610));

    let rt2 = driver.read_realtime().await.unwrap();
    assert!((rt2.cps - 150.0).abs() < 1e-4);

    // 5. read_spectrum immediately after read_realtime reuses the cached spectrum (no extra USB read)
    let sent_before = mock.sent_packets().len();
    let spec = driver.read_spectrum().await.unwrap();
    assert_eq!(mock.sent_packets().len(), sent_before);
    assert_eq!(spec.y_axis.len(), 512);
    assert!((spec.y_axis[10] - 800.0).abs() < 1e-6);
    assert!((spec.live_time - 12.0).abs() < 1e-6);
    assert!((spec.real_time.unwrap() - 12.2).abs() < 1e-6);

    // A subsequent read_spectrum after cache consumption performs a fresh USB read
    mock.push_incoming(reply_u32_2(998, 0b100));
    mock.push_incoming(reply_spectrum(&counts2));
    mock.push_incoming(reply_u32_1(600));
    mock.push_incoming(reply_u32_1(610));
    let spec2 = driver.read_spectrum().await.unwrap();
    assert!((spec2.y_axis[10] - 800.0).abs() < 1e-6);
}

#[tokio::test]
async fn test_digidart_send_recv_rejects_short_and_empty_replies() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let pkt = encode_command(Opcode::ShowLive as u16, 6, &[]);

    // Empty reply must return Err instead of zero-padding
    mock.push_incoming(vec![]);
    let err = super::protocol::send_recv(&*mock, &pkt, 6, std::time::Duration::from_millis(50))
        .await
        .expect_err("empty USB reply must fail, not zero-pad");
    assert!(matches!(err, crate::driver::DeviceError::Protocol(_)));

    // Truncated reply followed by empty chunk must also return Err
    mock.push_incoming(vec![0, 0, 1]);
    mock.push_incoming(vec![]);
    let err = super::protocol::send_recv(&*mock, &pkt, 6, std::time::Duration::from_millis(50))
        .await
        .expect_err("truncated USB reply must fail, not zero-pad");
    assert!(matches!(err, crate::driver::DeviceError::Protocol(_)));
}

#[tokio::test]
async fn test_digidart_oversized_reply_conv_gain_lock_bounds_and_hv_off() {
    use crate::device_wrapper_base::SettingKind;
    use crate::driver::DeviceError;

    // 1. Oversized USB reply must fail with Protocol error instead of silently truncating
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let pkt = encode_command(Opcode::ShowLive as u16, 6, &[]);
    mock.push_incoming(vec![0u8; 10]);
    let err = super::protocol::send_recv(&*mock, &pkt, 6, std::time::Duration::from_millis(50))
        .await
        .expect_err("oversized USB reply must be rejected");
    assert!(matches!(err, DeviceError::Protocol(_)));

    // 2. Conversion gain locked to 512 on first on_reconnect; changing to 1024 mid-session rejected,
    //    and LLD/ULD upper bound is channels - 1 (511, not 512)
    let mock2 = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let drv = from_link(mock2.clone(), "digiDART-lock");
    mock2.push_incoming(reply_u32_1(512));
    mock2.push_incoming(vec![0, 0]);
    mock2.push_incoming(vec![0, 0]);
    drv.on_reconnect().await.unwrap();

    let lld_desc = drv
        .info()
        .settings_schema
        .into_iter()
        .find(|d| d.id == "lld")
        .unwrap();
    assert!(matches!(lld_desc.kind, SettingKind::Int { min: 0, max: 511, .. }));

    let hv = drv.hv_control().unwrap();
    assert!(hv.set_lld(512.0).await.is_err(), "LLD == channels must be rejected");
    assert!(hv.set_uld(512.0).await.is_err(), "ULD == channels must be rejected");

    mock2.push_incoming(vec![0, 0]);
    hv.set_uld(500.0).await.unwrap();

    mock2.push_incoming(reply_u32_2(1000, 0b100));
    mock2.push_incoming(reply_u32_2(998, 0b100));
    mock2.push_incoming(reply_u32_1(15));
    mock2.push_incoming(reply_u32_1(encode_fine_gain(0.8).unwrap()));
    let st = drv.read_status().await.unwrap();
    assert!((st.upper_level_discriminator - 500.0).abs() < 1e-6);

    // stop_acquisition tolerates non-zero micro warning bits when macro_err == 0
    mock2.push_incoming(vec![0, 0x08]);
    drv.stop_acquisition()
        .await
        .expect("STOP with micro warning bit 0x08 must succeed");

    // set_hv_enabled(false) sends only DISABLE_HV without erasing spectrum
    let sent_before = mock2.sent_packets().len();
    mock2.push_incoming(vec![0, 0]);
    hv.set_hv_enabled(false).await.unwrap();
    assert_eq!(
        mock2.sent_packets().len() - sent_before,
        1,
        "set_hv_enabled(false) must not send CLEAR"
    );

    // Mid-session conversion gain change (512 -> 1024) on reconnect must return Protocol error
    mock2.push_incoming(reply_u32_1(1024));
    let cg_err = drv
        .on_reconnect()
        .await
        .expect_err("mid-session conversion gain change must fail");
    assert!(matches!(cg_err, DeviceError::Protocol(_)));
}

#[tokio::test]
async fn test_digidart_coarse_gain_and_conversion_gain_controls() {
    use crate::device_wrapper_base::{SettingKind, SettingValue};
    use crate::driver::DeviceError;

    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0005"));
    let driver = from_link(mock.clone(), "digiDART-gains");

    // 1. Schema exposes coarse_gain and conversion_gain choices
    let info = driver.info();
    let coarse_desc = info
        .settings_schema
        .iter()
        .find(|d| d.id == "coarse_gain")
        .expect("digiDART schema must expose coarse_gain");
    assert!(matches!(coarse_desc.kind, SettingKind::Choice { .. }));
    let conv_desc = info
        .settings_schema
        .iter()
        .find(|d| d.id == "conversion_gain")
        .expect("digiDART schema must expose conversion_gain");
    assert!(matches!(conv_desc.kind, SettingKind::Choice { .. }));

    // 2. Reject invalid coarse_gain and conversion_gain before sending USB packets
    assert!(matches!(
        driver
            .apply_setting("coarse_gain", SettingValue::Choice("3".into()))
            .await,
        Err(DeviceError::Protocol(_))
    ));
    assert!(matches!(
        driver
            .apply_setting("conversion_gain", SettingValue::Choice("1000".into()))
            .await,
        Err(DeviceError::Protocol(_))
    ));
    assert!(mock.sent_packets().is_empty());

    // 3. Initial on_reconnect locks 512 channels
    mock.push_incoming(reply_u32_1(512));
    mock.push_incoming(vec![0, 0]);
    mock.push_incoming(vec![0, 0]);
    driver.on_reconnect().await.unwrap();
    assert_eq!(driver.info().channels, 512);

    // 4. apply_setting("coarse_gain", "8") sends SET_GAIN_COARSE (8)
    let before = mock.sent_packets().len();
    mock.push_incoming(vec![0, 0]);
    driver
        .apply_setting("coarse_gain", SettingValue::Choice("8".into()))
        .await
        .unwrap();
    assert_eq!(
        mock.sent_packets()[before],
        encode_command(Opcode::SetGainCoarse as u16, 2, &[8])
    );

    // 5. apply_setting("conversion_gain", "1024") sends SET_GAIN_CONVERSION (1024) + CLEAR,
    //    and updates driver.info().channels to 1024
    let before_conv = mock.sent_packets().len();
    mock.push_incoming(vec![0, 0]); // SET_GAIN_CONVERSION
    mock.push_incoming(vec![0, 0]); // CLEAR
    driver
        .apply_setting("conversion_gain", SettingValue::Choice("1024".into()))
        .await
        .unwrap();
    assert_eq!(
        mock.sent_packets()[before_conv],
        encode_command(Opcode::SetGainConversion as u16, 2, &[1024])
    );
    assert_eq!(driver.info().channels, 1024);

    // 6. read_settings returns coarse_gain="8" and conversion_gain="1024"
    mock.push_incoming(reply_u32_2(1000, 0b100)); // SHOW_HV_TARGET
    mock.push_incoming(reply_u32_1(10)); // SHOW_LLD
    mock.push_incoming(reply_u32_1(encode_fine_gain(0.75).unwrap())); // SHOW_GAIN_FINE
    mock.push_incoming(reply_u32_1(8)); // SHOW_GAIN_COARSE
    mock.push_incoming(reply_u32_1(1024)); // SHOW_GAIN_CONVERSION
    let settings = driver.read_settings().await.unwrap();
    assert_eq!(
        settings.get("coarse_gain"),
        Some(&SettingValue::Choice("8".into()))
    );
    assert_eq!(
        settings.get("conversion_gain"),
        Some(&SettingValue::Choice("1024".into()))
    );
}
