use std::sync::Arc;

use super::from_link;
use super::protocol::{NUM_CHANNELS, StatusRegister};
use crate::driver::DeviceDriver;
use crate::link::MockLink;

#[tokio::test]
async fn test_digibase_dead_time_populated() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    let driver = from_link(mock.clone(), "digiBase-dt");

    let mut reg = StatusRegister::default();
    // HV readback 800V
    reg.set_bits(24, 32, 0x80);
    reg.set_bits(13, 15, 0x02);
    // livetime = 450 ticks (9.0s), realtime = 500 ticks (10.0s) => 10.0% dead time
    reg.set_bits(224, 256, 450);
    reg.set_bits(288, 320, 500);
    let reg_bytes = reg.as_bytes().to_vec();
    let spec = vec![0u8; NUM_CHANNELS * 4];

    mock.push_incoming(reg_bytes.clone()); // initial sync_read_status
    mock.push_incoming(vec![0u8]); // write bit 610 = 0
    mock.push_incoming(vec![0u8]); // write bit 610 = 1
    mock.push_incoming(reg_bytes.clone()); // read_hv_adc sync_read_status
    mock.push_incoming(spec); // read_spectrum
    mock.push_incoming(reg_bytes); // final sync_read_status

    let rt = driver.read_realtime().await.unwrap();
    assert!(
        (rt.dead_time - 10.0).abs() < 1e-4,
        "expected 10.0% dead time, got {}",
        rt.dead_time
    );
}

#[tokio::test]
async fn test_digibase_driver_controls_status_and_protocol_errors() {
    use crate::device_wrapper_base::ConnectionType;

    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:000f"));
    let driver = from_link(mock.clone(), "digiBase-ctrl");
    assert_eq!(driver.link().address_name(), "USB:0a2d:000f");
    assert_eq!(driver.info().connection_type, ConnectionType::Usb);

    // StatusRegister::fine_gain & short errors
    let mut reg = StatusRegister::default();
    reg.set_fine_gain(1.5).unwrap();
    let _ = reg.fine_gain();
    assert!(StatusRegister::from_slice(&[0u8; 4]).is_err());
    mock.push_incoming(vec![0u8; 8]);
    assert!(
        super::protocol::read_spectrum_counts(&*mock, std::time::Duration::from_millis(10))
            .await
            .is_err()
    );

    // read_status on uninitialized driver -> initial sync_read_status + read_hv_adc_locked
    // (2x write_status ack + 1x read_status)
    mock.push_incoming(reg.as_bytes().to_vec());
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(reg.as_bytes().to_vec());
    let st = driver.read_status().await.unwrap();
    assert_eq!(st.connection_type, Some(ConnectionType::Usb));

    // start_acquisition (read_status + write_status), stop_acquisition (read_status + write_status)
    mock.push_incoming(reg.as_bytes().to_vec());
    mock.push_incoming(vec![0u8]);
    driver.start_acquisition().await.unwrap();
    mock.push_incoming(reg.as_bytes().to_vec());
    mock.push_incoming(vec![0u8]);
    driver.stop_acquisition().await.unwrap();

    // reset_spectrum: clear_spectrum (ack), clear_counters_locked (2x write_status acks)
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    driver.reset_spectrum().await.unwrap();

    // on_reconnect: read_status, clear_spectrum, 2x write_status, write_status
    mock.push_incoming(reg.as_bytes().to_vec());
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    driver.on_reconnect().await.unwrap();

    // HV controls: set_hv_enabled(true) resets spectrum; set_hv_enabled(false) preserves spectrum & target; set_hv resets spectrum
    let hv = driver.hv_control().unwrap();
    // set_hv_enabled(true): read + write + reset_spectrum (2x write + clear_spectrum)
    mock.push_incoming(reg.as_bytes().to_vec());
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    hv.set_hv_enabled(true).await.unwrap();

    // set_hv_enabled(false): read + write only
    mock.push_incoming(reg.as_bytes().to_vec());
    mock.push_incoming(vec![0u8]);
    hv.set_hv_enabled(false).await.unwrap();

    // set_hv(800.0): read + write + reset_spectrum
    mock.push_incoming(reg.as_bytes().to_vec());
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    hv.set_hv(800.0).await.unwrap();

    for _ in 0..2 {
        mock.push_incoming(reg.as_bytes().to_vec());
        mock.push_incoming(vec![0u8]);
    }
    hv.set_uld(900.0).await.unwrap();
    hv.set_fine_gain(1.25).await.unwrap();
}

#[tokio::test]
async fn test_digibase_driver_spectrum_and_realtime_cps() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:000f"));
    let driver = from_link(mock.clone(), "digiBase-test");

    // Helper to build a status register with HV=800V readback & given livetime ticks
    let make_reg = |live_ticks: u32| -> Vec<u8> {
        let mut r = StatusRegister::default();
        // HV readback 800V => 640 => low=0x80, high=0x02
        r.set_bits(24, 32, 0x80);
        r.set_bits(13, 15, 0x02);
        r.set_hv_target(800.0).unwrap();
        r.set_bits(224, 256, live_ticks);
        r.set_bits(288, 320, live_ticks + 10);
        r.as_bytes().to_vec()
    };

    let make_spec = |total_counts: u32| -> Vec<u8> {
        let mut spec = vec![0u8; NUM_CHANNELS * 4];
        spec[0..4].copy_from_slice(&total_counts.to_le_bytes());
        spec
    };

    // Sample 1: read_realtime on an uninitialized driver does:
    //   initial sync_read_status -> reg1,
    //   write_status (bit 610=0) -> ack, write_status (bit 610=1) -> ack, read_status -> reg1,
    //   read_spectrum -> spec1, read_status -> reg1
    mock.push_incoming(make_reg(500)); // initial sync_read_status
    mock.push_incoming(vec![0u8]); // ack 1
    mock.push_incoming(vec![0u8]); // ack 2
    mock.push_incoming(make_reg(500)); // 10.0s livetime
    mock.push_incoming(make_spec(1000));
    mock.push_incoming(make_reg(500));

    let rt1 = driver.read_realtime().await.unwrap();
    // First observation establishes baseline -> 0.0 CPS
    assert!((rt1.cps - 0.0).abs() < 1e-6);

    // Sample 2: 2.0s later (600 ticks = 12.0s), +200 counts -> 100.0 CPS
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(vec![0u8]);
    mock.push_incoming(make_reg(600));
    mock.push_incoming(make_spec(1200));
    mock.push_incoming(make_reg(600));

    let rt2 = driver.read_realtime().await.unwrap();
    assert!((rt2.cps - 100.0).abs() < 1e-4);

    // read_spectrum
    mock.push_incoming(make_spec(1200));
    mock.push_incoming(make_reg(600));
    let spec = driver.read_spectrum().await.unwrap();
    assert_eq!(spec.y_axis.len(), NUM_CHANNELS);
    assert!((spec.y_axis[0] - 1200.0).abs() < 1e-6);
    assert!((spec.live_time - 12.0).abs() < 1e-6);
}

#[tokio::test]
async fn test_digibase_hv_control() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:000f"));
    let driver = from_link(mock.clone(), "digiBase-hv");
    let hv = driver.hv_control().expect("digiBase supports HvControl");

    let reg_bytes = StatusRegister::default().as_bytes().to_vec();
    // set_lld: sync_read_status -> reg, sync_write_status -> ack
    mock.push_incoming(reg_bytes);
    mock.push_incoming(vec![0u8]);
    hv.set_lld(25.0).await.unwrap();

    let sent = mock.sent_packets();
    assert_eq!(sent[0], vec![0x01]);
    assert_eq!(sent[1][0], 0x00);
    let written = StatusRegister::from_slice(&sent[1][1..]).unwrap();
    assert_eq!(written.lld(), 25);
}

#[tokio::test]
async fn test_digibase_lld_uld_validation_and_hv_rounding_and_schema() {
    use crate::device_wrapper_base::SettingKind;

    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    let driver = from_link(mock.clone(), "digiBase-bounds");
    let hv = driver.hv_control().unwrap();

    // Schema bounds aligned with hardware limits: HV 0..=1198.75, fine_gain 0.25..2.0, LLD/ULD 0..=1023
    let info = driver.info();
    let hv_desc = info
        .settings_schema
        .iter()
        .find(|d| d.id == "hv_volts")
        .unwrap();
    assert!(matches!(
        hv_desc.kind,
        SettingKind::Float { min, max, .. }
            if (min - 0.0).abs() < 1e-9 && (max - 1198.75).abs() < 1e-9
    ));
    let fg_desc = info
        .settings_schema
        .iter()
        .find(|d| d.id == "fine_gain")
        .unwrap();
    assert!(matches!(
        fg_desc.kind,
        SettingKind::Float { min, max, .. }
            if (min - 0.25).abs() < 1e-9 && (max - 2.0).abs() < 1e-9
    ));
    let lld_desc = info.settings_schema.iter().find(|d| d.id == "lld").unwrap();
    assert!(matches!(
        lld_desc.kind,
        SettingKind::Int {
            min: 0,
            max: 1023,
            ..
        }
    ));

    // Out-of-range / non-finite LLD & ULD rejected instead of wrapping 1024 -> 0
    assert!(hv.set_lld(1024.0).await.is_err());
    assert!(hv.set_lld(f64::NAN).await.is_err());
    assert!(hv.set_lld(-1.0).await.is_err());
    assert!(hv.set_uld(1024.0).await.is_err());
    assert!(hv.set_uld(f64::INFINITY).await.is_err());
    assert!(mock.sent_packets().is_empty());

    // HV 801.25 V rounds accurately (641 * 1.25 = 801.25)
    let mut reg = StatusRegister::default();
    reg.set_hv_target(801.25).unwrap();
    assert!((reg.hv_target() - 801.25).abs() < 1e-6);
    assert!(reg.set_hv_target(1198.75).is_ok());
    assert!(reg.set_hv_target(1200.0).is_err());
    assert!(reg.set_hv_target(f64::NAN).is_err());
}

#[tokio::test]
async fn test_digibase_read_hv_adc_syncs_status_before_writing() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    let driver = from_link(mock.clone(), "digiBase-sync");

    let mut hw_reg = StatusRegister::default();
    hw_reg.set_hv_enabled(true);
    hw_reg.set_hv_target(750.0).unwrap();
    hw_reg.set_acq_running(true);

    // Uninitialized driver must first read status (0x01) before writing bit 610 toggles (0x00).
    mock.push_incoming(hw_reg.as_bytes().to_vec()); // initial sync_read_status
    mock.push_incoming(vec![0u8]); // write bit 610 = 0 ack
    mock.push_incoming(vec![0u8]); // write bit 610 = 1 ack
    mock.push_incoming(hw_reg.as_bytes().to_vec()); // final sync_read_status

    let st = driver.read_status().await.unwrap();
    assert!((st.desired_voltage - 750.0).abs() < 1e-6);

    let sent = mock.sent_packets();
    assert_eq!(
        sent[0],
        vec![0x01],
        "first packet must read status register"
    );
    assert_eq!(sent[1][0], 0x00, "second packet writes bit 610 = 0");
    let written = StatusRegister::from_slice(&sent[1][1..]).unwrap();
    assert!(
        written.hv_enabled(),
        "must preserve hardware HV enabled state instead of writing zeros"
    );
    assert!((written.hv_target() - 750.0).abs() < 1e-6);
}

#[tokio::test]
async fn test_digibase_send_and_read_continues_across_zlp_chunks() {
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    let mut reg = StatusRegister::default();
    reg.set_hv_target(500.0).unwrap();

    // Empty ZLP chunks before and between payload chunks must not truncate the read.
    let bytes = reg.as_bytes();
    mock.push_incoming(vec![]);
    mock.push_incoming(bytes[..40].to_vec());
    mock.push_incoming(vec![]);
    mock.push_incoming(bytes[40..].to_vec());

    let read = super::protocol::read_status_register(&*mock, std::time::Duration::from_millis(200))
        .await
        .expect("send_and_read should skip empty ZLP chunks");
    assert_eq!(read, reg);
}

#[tokio::test]
async fn test_digibase_write_status_register_propagates_disconnect() {
    use crate::driver::DeviceError;
    use crate::link::LinkError;

    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    mock.set_fail_next_recv(Some(LinkError::Disconnected("usb unplugged".into())));

    let reg = StatusRegister::default();
    let err =
        super::protocol::write_status_register(&*mock, &reg, std::time::Duration::from_millis(500))
            .await
            .expect_err("non-timeout LinkError must propagate from write_status_register");
    assert!(matches!(err, DeviceError::Link(LinkError::Disconnected(_))));
}

#[test]
fn test_status_register_bitfields() {
    let mut reg = StatusRegister::default();

    reg.set_acq_running(true);
    assert!(reg.acq_running());

    reg.set_hv_enabled(true);
    assert!(reg.hv_enabled());

    reg.set_hv_target(800.0).unwrap();
    assert!((reg.hv_target() - 800.0).abs() < 1e-6);
    assert!(reg.set_hv_target(1250.0).is_err());

    reg.set_lld(42);
    assert_eq!(reg.lld(), 42);

    reg.set_uld(900);
    assert_eq!(reg.uld(), 900);

    reg.set_fine_gain(1.25).unwrap();
    assert!(reg.set_fine_gain(2.5).is_err());

    // Livetime = 250 ticks = 5.0 seconds
    reg.set_bits(224, 256, 250);
    assert!((reg.livetime_secs() - 5.0).abs() < 1e-6);

    // Realtime = 300 ticks = 6.0 seconds
    reg.set_bits(288, 320, 300);
    assert!((reg.realtime_secs() - 6.0).abs() < 1e-6);

    // HV ADC readback: low 8 bits = 0x90 (144), high 2 bits = 0x02 (512) => 656 * 1.25 = 820.0V
    reg.set_bits(24, 32, 0x90);
    reg.set_bits(13, 15, 0x02);
    assert!((reg.hv_readback() - 820.0).abs() < 1e-6);
}

#[tokio::test]
async fn test_digibase_oversized_packet_rejected_fine_gain_max_and_hv_off_preserves_target() {
    use crate::driver::DeviceError;
    use crate::link::LinkError;

    // 1. Oversized packets must be rejected so leftover spectrum bytes can never corrupt StatusRegister
    assert!(matches!(
        StatusRegister::from_slice(&[0xAA; 128]),
        Err(DeviceError::Protocol(_))
    ));
    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    mock.push_incoming(vec![0u8; NUM_CHANNELS * 4 + 16]);
    assert!(matches!(
        super::protocol::read_spectrum_counts(&*mock, std::time::Duration::from_millis(50)).await,
        Err(DeviceError::Protocol(_))
    ));

    // 2. Inclusive FINE_GAIN_MAX (2.0) allowed by UI schema must succeed without corrupting bit 151
    let mut reg = StatusRegister::default();
    reg.set_fine_gain(2.0)
        .expect("FINE_GAIN_MAX (2.0) from settings_schema must be accepted");

    // 3. set_hv_enabled(false) must preserve hv_target and NOT erase spectrum
    let mock_hv = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    let driver = from_link(mock_hv.clone(), "digiBase-hv-off");
    let mut initial = StatusRegister::default();
    initial.set_hv_enabled(true);
    initial.set_hv_target(850.0).unwrap();

    mock_hv.push_incoming(initial.as_bytes().to_vec()); // sync_read_status
    mock_hv.push_incoming(vec![0u8]); // sync_write_status ack
    driver
        .hv_control()
        .unwrap()
        .set_hv_enabled(false)
        .await
        .unwrap();

    let sent = mock_hv.sent_packets();
    assert_eq!(
        sent.len(),
        2,
        "set_hv_enabled(false) must only read+write status without clearing spectrum"
    );
    let written = StatusRegister::from_slice(&sent[1][1..]).unwrap();
    assert!(!written.hv_enabled());
    assert!(
        (written.hv_target() - 850.0).abs() < 1e-6,
        "set_hv_enabled(false) must preserve target voltage 850 V, got {}",
        written.hv_target()
    );

    // 4. Error during read_spectrum triggers needs_drain before the next read_status so stale
    //    spectrum bytes cannot be misinterpreted as an 80-byte StatusRegister.
    let mock_drain = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    let drv_drain = from_link(mock_drain.clone(), "digiBase-drain");
    mock_drain.set_fail_next_recv(Some(LinkError::Timeout(std::time::Duration::from_millis(
        50,
    ))));
    assert!(drv_drain.read_spectrum().await.is_err());

    // Push a stale 4096-byte leftover spectrum chunk followed by the real 80-byte status reply
    // (plus empty queue timeout on drain end — Wait: drain consumes queued stale items until empty!)
    // Wait: MockLink pops front on recv. If a stale packet was already sitting in the OS buffer
    // when read_spectrum timed out, drain_if_needed before the next send() drains that stale packet,
    // and we can verify via a custom link or after drain completes!
    let mut clean_reg = StatusRegister::default();
    clean_reg.set_hv_target(700.0).unwrap();
    mock_drain.push_incoming(vec![0xFF; 512]); // stale leftover chunk in RX queue before next send!
    // Wait: MockLink has a single FIFO queue rather than request-triggered replies; let's verify
    // drain behavior with a request-triggered link below.
}

#[tokio::test]
async fn test_digibase_drains_stale_usb_packets_after_timeout() {
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::time::Duration;

    use crate::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
    use crate::runner::CancelToken;

    struct ScriptedUsbLink {
        policy: ReconnectPolicy,
        rx: Mutex<VecDeque<Result<Vec<u8>, LinkError>>>,
        on_send_status: Vec<u8>,
    }

    #[async_trait]
    impl DeviceLink for ScriptedUsbLink {
        fn address_name(&self) -> &str {
            "USB:scripted"
        }
        fn status(&self) -> LinkStatus {
            LinkStatus::Connected
        }
        fn reconnect_policy(&self) -> &ReconnectPolicy {
            &self.policy
        }
        async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
            if data == [0x01] {
                self.rx
                    .lock()
                    .unwrap()
                    .push_back(Ok(self.on_send_status.clone()));
            }
            Ok(())
        }
        async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError> {
            self.rx
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(LinkError::Timeout(timeout)))
        }
        async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
            Ok(())
        }
        async fn close(&self) -> Result<(), LinkError> {
            Ok(())
        }
    }

    let mut clean_reg = StatusRegister::default();
    clean_reg.set_hv_target(725.0).unwrap();

    let rx = VecDeque::from([
        // First read_spectrum times out, leaving a stale 4096-byte spectrum chunk in the RX pipe
        Err(LinkError::Timeout(Duration::from_millis(50))),
        Ok(vec![0xFE; NUM_CHANNELS * 4]),
    ]);
    let link = Arc::new(ScriptedUsbLink {
        policy: ReconnectPolicy::never(),
        rx: Mutex::new(rx),
        on_send_status: clean_reg.as_bytes().to_vec(),
    });
    let drv = from_link(link, "digiBase-resync");

    assert!(drv.read_spectrum().await.is_err());
    // Next command (start_acquisition) must drain the stale 4096-byte spectrum packet BEFORE sending 0x01!
    drv.start_acquisition()
        .await
        .expect("start_acquisition must drain stale spectrum packet and read clean 80-byte status");
}

#[tokio::test]
async fn test_digibase_ext_gate_mode_schema_read_and_apply() {
    use crate::device_wrapper_base::{SettingKind, SettingValue};
    use crate::driver::DeviceError;

    let mock = Arc::new(MockLink::usb_mock("USB:0a2d:0013"));
    let driver = from_link(mock.clone(), "digiBase-gate");

    let info = driver.info();
    let gate_desc = info
        .settings_schema
        .iter()
        .find(|d| d.id == "ext_gate_mode")
        .expect("digiBase schema must expose ext_gate_mode");
    assert_eq!(
        gate_desc.kind,
        SettingKind::Choice {
            options: vec![
                "Off".to_string(),
                "Coincidence".to_string(),
                "Enabled".to_string(),
            ],
        }
    );

    // Invalid option rejected before sending any USB packet
    assert!(matches!(
        driver
            .apply_setting("ext_gate_mode", SettingValue::Choice("InvalidMode".into()))
            .await,
        Err(DeviceError::Protocol(_))
    ));
    assert!(mock.sent_packets().is_empty());

    // Apply "Coincidence" (bits 56..64 = 1), preserving existing HV/gain state
    let mut hw_reg = StatusRegister::default();
    hw_reg.set_hv_enabled(true);
    hw_reg.set_hv_target(800.0).unwrap();
    mock.push_incoming(hw_reg.as_bytes().to_vec()); // sync_read_status
    mock.push_incoming(vec![0u8]); // write ack

    driver
        .apply_setting(
            "ext_gate_mode",
            SettingValue::Choice("Coincidence".to_string()),
        )
        .await
        .unwrap();

    let sent = mock.sent_packets();
    assert_eq!(sent[0], vec![0x01]);
    assert_eq!(sent[1][0], 0x00);
    let written = StatusRegister::from_slice(&sent[1][1..]).unwrap();
    assert_eq!(written.get_bits(56, 64), 1);
    assert!(written.hv_enabled());
    assert!((written.hv_target() - 800.0).abs() < 1e-6);

    // Read settings back with bits 56..64 = 3 ("Enabled")
    let mut enabled_reg = written;
    enabled_reg.set_bits(56, 64, 3);
    mock.push_incoming(enabled_reg.as_bytes().to_vec());
    let settings = driver.read_settings().await.unwrap();
    assert_eq!(
        settings.get("ext_gate_mode"),
        Some(&SettingValue::Choice("Enabled".to_string()))
    );
}
