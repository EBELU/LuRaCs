use std::sync::Arc;
use std::time::Duration;

use super::from_link;
use super::protocol::{
    EnergyRange, build_ping_packet, build_reset_packet, build_spectrum_request, build_tx2_packet,
    checksum_decode, decode_cps_packet, decode_meta_packet, decode_spectrum_packet,
    decode_status_packet, verify_cps_checksum, verify_spectrum_checksum,
};
use crate::driver::DeviceDriver;
use crate::link::MockLink;

fn append_frame_checksum(pkt: &mut Vec<u8>) {
    let total_len = pkt.len() + 3;
    assert!((4..=256).contains(&total_len));
    pkt[0] = if total_len == 256 { 0 } else { total_len as u8 };
    let chk = checksum_decode(pkt);
    pkt.push((chk & 0xFF) as u8);
    pkt.push(((chk >> 8) & 0xFF) as u8);
    pkt.push(((chk >> 16) & 0xFF) as u8);
}

fn append_cps_checksum(pkt: &mut Vec<u8>) {
    append_frame_checksum(pkt);
}

fn append_spectrum_checksum(pkt: &mut Vec<u8>) {
    append_frame_checksum(pkt);
}

#[test]
fn test_decode_cps_and_spectrum_packets() {
    // CPS packet (0x17)
    // raw = 3000 => 3000 / 600.0 = 5.0 CPS
    // dose raw = 6000 => mult10=1, res=0 => 0; use 6600 => mult10=1, res=600 => 6000 / 600 = 10.0 => DR = 0.10
    let mut cps_pkt = vec![0u8; 15];
    cps_pkt[1] = 0x17;
    cps_pkt[2] = 0; // CPS
    cps_pkt[3..5].copy_from_slice(&3000u16.to_le_bytes());
    cps_pkt[5] = 1; // Dose
    cps_pkt[6..8].copy_from_slice(&6600u16.to_le_bytes());
    append_cps_checksum(&mut cps_pkt);

    assert!(verify_cps_checksum(&cps_pkt));
    let cps = decode_cps_packet(&cps_pkt).unwrap();
    assert!((cps.cps - 5.0).abs() < 1e-6);
    assert!((cps.dose_rate - 0.1).abs() < 1e-6);

    // Spectrum packet (0x30: div=1), start_ch=10, init=100, then 2x 4-bit deltas (+2, -1) -> [100, 102, 101]
    let mut spec_pkt = vec![
        0x00, // placeholder len
        0x30, // div=1
        10, 0, // start_ch = 10
        100, 0, 0,    // init value = 100
        0x02, // point_type=0 (4-bit), count=2
        0x2F, // hi nibble +2, lo nibble -1 (0x0F -> 15-16 = -1)
    ];
    append_spectrum_checksum(&mut spec_pkt);

    assert!(verify_spectrum_checksum(&spec_pkt));
    let chunk = decode_spectrum_packet(&spec_pkt).unwrap();
    assert_eq!(chunk.start_ch, 10);
    assert_eq!(chunk.end_ch, 13);
    assert_eq!(chunk.values, vec![100.0, 102.0, 101.0]);
}

#[test]
fn test_decode_status_and_meta() {
    // Status packet (0x02), 14+ bytes
    // temp = 1235 -> 123.5 - 100.0 = 23.5 C
    // battery = 880 -> 88.0%, charging = 1, uart_errors = 0
    let mut status_pkt = vec![13, 0x02];
    status_pkt.extend_from_slice(&1235u16.to_le_bytes());
    status_pkt.extend_from_slice(&880u16.to_le_bytes());
    status_pkt.push(0x01); // charging
    status_pkt.extend_from_slice(&0u16.to_le_bytes());
    status_pkt.extend_from_slice(&0u16.to_le_bytes());
    status_pkt.push(0x01); // temp_ok
    status_pkt.extend_from_slice(&0u16.to_le_bytes()); // uart_errors = 0

    let st = decode_status_packet(&status_pkt).unwrap();
    assert_eq!(st.battery, 88);
    assert!((st.temperature - 23.5).abs() < 1e-4);
    assert!(st.charging);
    assert_eq!(st.uart_errors, 0);

    // Meta packet (0x01), 17 bytes
    let mut meta_pkt = vec![16, 0x01];
    meta_pkt.extend_from_slice(&5000u32.to_le_bytes()); // counts
    meta_pkt.extend_from_slice(&120u32.to_le_bytes()); // uptime = 120 / 12 = 10.0 s
    meta_pkt.extend_from_slice(&42u32.to_le_bytes());
    meta_pkt.extend_from_slice(&[1, 0, 0]);
    let meta = decode_meta_packet(&meta_pkt).unwrap();
    assert_eq!(meta.counts, 5000);
    assert!((meta.uptime_secs - 10.0).abs() < 1e-6);
}

#[tokio::test]
async fn test_raysid_accepts_zero_cps_and_dose_rate() {
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-zero"));
    let driver = from_link(mock.clone(), "RaySID-zero");

    // First send nonzero CPS (5.0), then zero CPS (0.0)
    let mut nonzero = vec![0u8; 15];
    nonzero[1] = 0x17;
    nonzero[2] = 0;
    nonzero[3..5].copy_from_slice(&3000u16.to_le_bytes()); // 5.0 CPS
    nonzero[5] = 1;
    nonzero[6..8].copy_from_slice(&6600u16.to_le_bytes()); // 0.1 DR
    append_cps_checksum(&mut nonzero);

    let mut zero = vec![0u8; 15];
    zero[1] = 0x17;
    zero[2] = 0;
    zero[3..5].copy_from_slice(&0u16.to_le_bytes()); // 0.0 CPS
    zero[5] = 1;
    zero[6..8].copy_from_slice(&0u16.to_le_bytes()); // 0.0 DR
    append_cps_checksum(&mut zero);

    mock.push_incoming(nonzero);
    driver.start_workers();

    let mut saw_nonzero = false;
    for _ in 0..30 {
        if (driver.read_realtime().await.unwrap().cps - 5.0).abs() < 1e-6 {
            saw_nonzero = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(saw_nonzero);

    mock.push_incoming(zero);
    let mut saw_zero = false;
    for _ in 0..30 {
        let rt = driver.read_realtime().await.unwrap();
        if rt.cps == 0.0 && rt.dr == 0.0 {
            saw_zero = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    driver.stop_workers();
    assert!(
        saw_zero,
        "expected cps == 0.0 and dose_rate == 0.0 to be accepted"
    );
}

#[test]
fn test_raysid_decode_spectrum_clamps_negative_and_excludes_checksum() {
    // Initial value = 2, delta = -5 -> -3 clamped to 0.0; trailing 3-byte checksum is not decoded as deltas
    let mut pkt = vec![
        0x00, // placeholder len
        0x30, // div=1
        0,
        0, // start_ch = 0
        2,
        0,
        0,    // init value = 2
        0x41, // point_type=1 (8-bit), count=1
        (-5i8) as u8,
    ];
    append_spectrum_checksum(&mut pkt);
    assert!(verify_spectrum_checksum(&pkt));

    let chunk = decode_spectrum_packet(&pkt).unwrap();
    assert_eq!(chunk.values, vec![2.0, 0.0]);
}

#[test]
fn test_raysid_decode_spectrum_packet_variants_and_errors() {
    use super::protocol::{NUM_CHANNELS, SpectrumAccumulator};
    let acc = SpectrumAccumulator::default();
    assert_eq!(acc.spectrum.len(), NUM_CHANNELS);

    // Too short / invalid type / out-of-range start_ch
    assert!(decode_spectrum_packet(&[1, 0x30, 0]).is_none());
    assert!(decode_spectrum_packet(&[6, 0xFF, 0, 0, 1, 0, 0]).is_none());
    assert!(decode_spectrum_packet(&[6, 0x30, 0xFF, 0x1F, 1, 0, 0]).is_none());

    // point_type=1 (8-bit), point_type=2 (12-bit), point_type=3 (16-bit), header=0 (24-bit)
    // Pad trailing 3 checksum bytes (loop stops at `pkt.len().saturating_sub(3)`)
    let mut pkt = vec![0u8, 0x31, 0x00, 0x00, 10, 0, 0];
    pkt.push((1 << 6) | 1); // type 1, 1 val
    pkt.push(0xFE); // -2
    pkt.push((2 << 6) | 2); // type 2, 2 vals
    pkt.extend_from_slice(&[0x00, 0x1F, 0xFF]); // +1, -1
    pkt.push((3 << 6) | 1); // type 3, 1 val
    pkt.extend_from_slice(&(-300i16).to_le_bytes());
    pkt.push(0x00); // type 4 (24-bit), 1 val
    pkt.extend_from_slice(&[0xFF, 0xFF, 0xFE]); // -2
    append_frame_checksum(&mut pkt);
    let decoded = decode_spectrum_packet(&pkt).unwrap();
    assert!(!decoded.values.is_empty());

    // 0x32 (div 9)
    let mut pkt9 = vec![0, 0x32, 0x00, 0x00, 9, 0, 0];
    append_frame_checksum(&mut pkt9);
    let d9 = decode_spectrum_packet(&pkt9).unwrap();
    assert_eq!(d9.values.len(), 9);
}

#[tokio::test]
async fn test_raysid_driver_active_tab_and_keepalive_packets() {
    use crate::devices::raysid::driver::RaysidDriver;
    use crate::driver::DeviceDriver;
    use crate::link::MockLink;
    use std::sync::Arc;

    let link = Arc::new(MockLink::ble_mock("BLE:RaySID-extra"));
    let cloned = Arc::clone(&link);
    let dyn_link: Arc<dyn crate::link::DeviceLink> = cloned;
    let drv = RaysidDriver::new(dyn_link, "RaySID-extra");

    drv.set_active_tab(2).await.unwrap();
    let sent = link.sent_packets();
    assert!(!sent.is_empty());

    drv.start_workers();

    // Keepalive/ack (0x03, 0x06), misaligned/unknown garbage bytes (0x00, 0xFF),
    // followed by a valid checksummed status packet (0x02) that must be parsed.
    link.push_incoming(build_real_firmware_frame(
        0x03,
        &[0x01, 0x02, 0x03, 0x04],
        true,
    ));
    link.push_incoming(build_real_firmware_frame(0x06, &[0u8; 10], true));
    link.push_incoming(vec![0x00, 0xFF, 0xAB, 0xCD]);

    let mut status_pkt = vec![0, 0x02];
    status_pkt.extend_from_slice(&1215u16.to_le_bytes()); // 21.5 C
    status_pkt.extend_from_slice(&770u16.to_le_bytes()); // 77.0% battery
    status_pkt.push(0x01); // charging
    status_pkt.extend_from_slice(&[0u8; 7]);
    append_frame_checksum(&mut status_pkt);
    link.push_incoming(status_pkt);

    let mut parsed = false;
    for _ in 0..30 {
        let st = drv.read_status().await.unwrap();
        if st.battery == Some(77) {
            assert!((st.temperature - 21.5).abs() < 1e-4);
            assert!(st.charging);
            parsed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    drv.stop_workers();
    assert!(
        parsed,
        "expected rx_task to process keepalives, resync on invalid type, and parse status packet"
    );
}

#[tokio::test]
async fn test_raysid_driver_info_link_and_controls() {
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-2"));
    let driver = from_link(mock.clone(), "RaySID-2");
    assert_eq!(driver.link().address_name(), "BLE:RaySID-2");
    assert_eq!(driver.info().model, "RaySID");
    driver.start_acquisition().await.unwrap();
    driver.reset_spectrum().await.unwrap();
    assert!(!mock.sent_packets().is_empty());
}

#[tokio::test]
async fn test_raysid_driver_stream_integration() {
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-test"));
    let driver = from_link(mock.clone(), "RaySID-test");

    // Queue status, meta, CPS, and spectrum packets
    let mut status_pkt = vec![0, 0x02];
    status_pkt.extend_from_slice(&1250u16.to_le_bytes()); // 25.0 C
    status_pkt.extend_from_slice(&950u16.to_le_bytes());
    status_pkt.push(0x00);
    status_pkt.extend_from_slice(&[0u8; 7]);
    append_frame_checksum(&mut status_pkt);

    let mut meta_pkt = vec![0, 0x01];
    meta_pkt.extend_from_slice(&1000u32.to_le_bytes());
    meta_pkt.extend_from_slice(&360u32.to_le_bytes()); // 30.0 s
    meta_pkt.extend_from_slice(&0u32.to_le_bytes());
    meta_pkt.extend_from_slice(&[0, 0, 0]);
    append_frame_checksum(&mut meta_pkt);

    let mut cps_pkt = vec![0u8; 15];
    cps_pkt[1] = 0x17;
    cps_pkt[2] = 0;
    cps_pkt[3..5].copy_from_slice(&4800u16.to_le_bytes()); // 8.0 CPS
    cps_pkt[5] = 1;
    cps_pkt[6..8].copy_from_slice(&6600u16.to_le_bytes()); // 0.1 DR
    append_cps_checksum(&mut cps_pkt);

    let mut spec_pkt = vec![0x00, 0x30, 5, 0, 50, 0, 0, 0x41, 10]; // point_type=1 (8-bit), count=1, +10 -> [50, 60]
    append_spectrum_checksum(&mut spec_pkt);

    // Push them across separate notifications
    mock.push_incoming(status_pkt);
    mock.push_incoming(meta_pkt);
    mock.push_incoming(cps_pkt);
    mock.push_incoming(spec_pkt);

    driver.on_reconnect().await.unwrap();

    // Wait briefly for the background rx_task to process all queued packets
    let mut ready = false;
    for _ in 0..20 {
        let rt = driver.read_realtime().await.unwrap();
        if (rt.cps - 8.0).abs() < 1e-6 {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(ready, "expected RaySID rx_task to decode CPS packet");

    let status = driver.read_status().await.unwrap();
    assert_eq!(status.battery, Some(95));
    assert!((status.temperature - 25.0).abs() < 1e-4);

    let spec = driver.read_spectrum().await.unwrap();
    assert!((spec.live_time - 30.0).abs() < 1e-6);
    assert!((spec.y_axis[5] - 50.0).abs() < 1e-6);
    assert!((spec.y_axis[6] - 60.0).abs() < 1e-6);

    driver.stop_acquisition().await.unwrap();
}

#[tokio::test]
async fn test_raysid_rx_task_disconnect_propagates_link_error() {
    use crate::driver::DeviceError;
    use crate::link::{DeviceLink, LinkError};
    use crate::runner::CancelToken;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-drop"));
    let driver = from_link(mock.clone(), "RaySID-drop");
    driver.start_workers();

    mock.set_fail_next_recv(Some(LinkError::Disconnected("ble link dropped".into())));

    let mut saw_err = false;
    for _ in 0..30 {
        match driver.read_realtime().await {
            Err(DeviceError::Link(LinkError::Disconnected(_))) => {
                saw_err = true;
                break;
            }
            Ok(_) => tokio::time::sleep(Duration::from_millis(15)).await,
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
    assert!(
        saw_err,
        "expected read_realtime to return Err(DeviceError::Link(_)) after rx_task disconnect"
    );
    assert!(matches!(
        driver.read_status().await,
        Err(DeviceError::Link(LinkError::Disconnected(_)))
    ));
    assert!(matches!(
        driver.read_spectrum().await,
        Err(DeviceError::Link(LinkError::Disconnected(_)))
    ));

    // Reconnect clears stream error
    mock.reconnect(&CancelToken::new()).await.unwrap();
    driver.on_reconnect().await.unwrap();
    assert!(driver.read_realtime().await.is_ok());
    driver.stop_workers();
}

#[tokio::test]
async fn test_raysid_settings_and_reset_preserve_energy_range() {
    use crate::device_wrapper_base::SettingValue;
    use crate::driver::DeviceError;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-settings"));
    let driver = from_link(mock.clone(), "RaySID-settings");

    // Default is Mid
    let s0 = driver.read_settings().await.unwrap();
    assert_eq!(
        s0.get("energy_range"),
        Some(&SettingValue::Choice("Mid (30-2000 keV)".to_string()))
    );

    // Unknown choice string must be rejected
    assert!(matches!(
        driver
            .apply_setting(
                "energy_range",
                SettingValue::Choice("Ultra (9999 keV)".to_string())
            )
            .await,
        Err(DeviceError::Protocol(_))
    ));

    // Apply High range
    driver
        .apply_setting(
            "energy_range",
            SettingValue::Choice("High (45-3500 keV)".to_string()),
        )
        .await
        .unwrap();
    let s1 = driver.read_settings().await.unwrap();
    assert_eq!(
        s1.get("energy_range"),
        Some(&SettingValue::Choice("High (45-3500 keV)".to_string()))
    );

    // reset_spectrum must preserve High (0x10, 0x02), not reset to Mid (0x10, 0x04)
    driver.reset_spectrum().await.unwrap();
    let sent = mock.sent_packets();
    let expected_high_reset = build_tx2_packet(&build_reset_packet(EnergyRange::High)).unwrap();
    assert_eq!(sent.last().unwrap(), &expected_high_reset);

    let s2 = driver.read_settings().await.unwrap();
    assert_eq!(
        s2.get("energy_range"),
        Some(&SettingValue::Choice("High (45-3500 keV)".to_string()))
    );
}

#[test]
fn test_raysid_spectrum_accumulator_insert_oob_does_not_panic() {
    use super::protocol::{DecodedSpectrumChunk, NUM_CHANNELS, SpectrumAccumulator};

    let mut acc = SpectrumAccumulator::new();
    let oob_chunk = DecodedSpectrumChunk {
        start_ch: NUM_CHANNELS + 10,
        end_ch: NUM_CHANNELS + 15,
        values: vec![1.0, 2.0, 3.0],
    };
    acc.insert(&oob_chunk);
    assert_eq!(acc.spectrum.len(), NUM_CHANNELS);
    assert!(acc.spectrum.iter().all(|&v| v == 0.0));
}

#[test]
fn test_raysid_stale_worker_generation_does_not_overwrite_stream_error() {
    use super::driver::record_stream_error;
    use crate::link::LinkError;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    let worker_gen = AtomicU64::new(2);
    let stream_error = Mutex::new(None);

    // Stale worker (gen 1) must not overwrite stream_error after restart to gen 2
    record_stream_error(
        &worker_gen,
        1,
        &stream_error,
        LinkError::Disconnected("stale pre-reconnect error".into()),
    );
    assert!(stream_error.lock().unwrap().is_none());

    // Active worker (gen 2) records its error normally
    record_stream_error(
        &worker_gen,
        2,
        &stream_error,
        LinkError::Disconnected("active worker error".into()),
    );
    assert_eq!(
        *stream_error.lock().unwrap(),
        Some(LinkError::Disconnected("active worker error".into()))
    );

    // Generation bump + clear prevents gen 2 from re-recording
    worker_gen.fetch_add(1, Ordering::SeqCst);
    *stream_error.lock().unwrap() = None;
    record_stream_error(
        &worker_gen,
        2,
        &stream_error,
        LinkError::Disconnected("late gen 2 error".into()),
    );
    assert!(stream_error.lock().unwrap().is_none());
}

#[test]
fn test_raysid_verify_cps_checksum_non_multiple_of_three_lengths() {
    // Test packet lengths where (len - 3) % 3 != 0, including delimited (+ 0x55) frames
    for raw_len in [15usize, 19, 39] {
        // append_cps_checksum appends 3 checksum bytes -> 18, 22, 42 bytes
        let mut pkt = vec![0u8; raw_len];
        pkt[1] = 0x17;
        pkt[2] = 0; // CPS
        pkt[3..5].copy_from_slice(&3000u16.to_le_bytes());
        pkt[5] = 1; // Dose
        pkt[6..8].copy_from_slice(&6600u16.to_le_bytes());
        pkt[raw_len - 1] = 0xAB;
        append_cps_checksum(&mut pkt);
        assert_eq!(pkt.len(), raw_len + 3);
        assert!(
            verify_cps_checksum(&pkt),
            "verify_cps_checksum failed for packet len={}",
            pkt.len()
        );
        let mut delimited = pkt.clone();
        delimited.push(0x55);
        assert!(
            verify_cps_checksum(&delimited),
            "verify_cps_checksum failed for 0x55-delimited packet len={}",
            delimited.len()
        );
    }
}

#[test]
fn test_tx2_encoding() {
    let ping = build_ping_packet(1, 1_700_000_000);
    assert_eq!(ping[0], 0x12);
    assert_eq!(ping[1], 1);

    let tx2 = build_tx2_packet(&ping).unwrap();
    assert_eq!(tx2[0], 0xFF);
    assert_eq!(tx2[2], 0xEE);
    assert_eq!(*tx2.last().unwrap() as usize, tx2.len());

    // Payload exceeding MAX_TX2_PAYLOAD_LEN (247) must be rejected
    assert!(build_tx2_packet(&[0u8; 247]).is_ok());
    assert!(build_tx2_packet(&[0u8; 248]).is_err());

    let req = build_spectrum_request(0, 1799);
    assert_eq!(req, vec![0x3E, 0x00, 0x00, 0x07, 0x08]);

    assert_eq!(build_reset_packet(EnergyRange::Mid), [0x10, 4]);
}

#[tokio::test]
async fn test_raysid_overload_uart_errors_checksum_min_len_and_reconnect_range() {
    // 1. Radiation overload packet (data[14] > 1) MUST surface overloaded high reading instead of returning None!
    let mut overload_pkt = vec![0u8; 15];
    overload_pkt[1] = 0x17;
    overload_pkt[2] = 0; // CPS
    overload_pkt[3..5].copy_from_slice(&0u16.to_le_bytes()); // firmware zeroed mantissa during overload
    overload_pkt[5] = 1; // Dose
    overload_pkt[6..8].copy_from_slice(&0u16.to_le_bytes());
    overload_pkt[14] = 2; // OVERLOAD FLAG
    append_cps_checksum(&mut overload_pkt);

    let decoded_ov = decode_cps_packet(&overload_pkt).expect("overload packet must NOT be dropped");
    assert!(decoded_ov.overloaded);
    assert!(decoded_ov.cps >= 100_000.0);
    assert!(decoded_ov.dose_rate >= 10_000.0);

    // 2. Short spectrum packet (< 10 bytes) must be rejected by verify_spectrum_checksum
    assert!(!verify_spectrum_checksum(&[5, 0x30, 0, 0, 0, 0]));
    assert!(!verify_spectrum_checksum(&[8, 0x30, 0, 0, 0, 0, 0, 0, 0]));

    // 3. Non-zero uart_errors in status packet must NOT freeze battery/temperature updates,
    //    and non-default EnergyRange must be re-sent on on_reconnect()
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-harden"));
    let drv = from_link(mock.clone(), "RaySID-harden");

    drv.set_energy_range(EnergyRange::High).await.unwrap();

    let mut status_with_uart_err = vec![0, 0x02];
    status_with_uart_err.extend_from_slice(&1260u16.to_le_bytes()); // 26.0 C
    status_with_uart_err.extend_from_slice(&640u16.to_le_bytes()); // 64.0% battery
    status_with_uart_err.push(0x01); // charging
    status_with_uart_err.extend_from_slice(&0u16.to_le_bytes());
    status_with_uart_err.extend_from_slice(&0u16.to_le_bytes());
    status_with_uart_err.push(0x01);
    status_with_uart_err.extend_from_slice(&3u16.to_le_bytes()); // uart_errors = 3 (> 0!)
    append_frame_checksum(&mut status_with_uart_err);

    mock.push_incoming(status_with_uart_err);
    mock.push_incoming(overload_pkt);

    let sent_before_reconnect = mock.sent_packets().len();
    drv.on_reconnect().await.unwrap();

    let expected_high_range = build_tx2_packet(&super::protocol::build_energy_range_packet(
        EnergyRange::High,
    ))
    .unwrap();
    assert!(
        mock.sent_packets()[sent_before_reconnect..]
            .iter()
            .any(|p| p == &expected_high_range),
        "on_reconnect must restore non-default High energy range"
    );

    let mut saw_updates = false;
    for _ in 0..30 {
        let st = drv.read_status().await.unwrap();
        let rt = drv.read_realtime().await.unwrap();
        if st.battery == Some(64) && rt.cps >= 100_000.0 {
            assert!((st.temperature - 26.0).abs() < 1e-4);
            assert!((rt.dead_time - 100.0).abs() < 1e-4);
            saw_updates = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    drv.stop_workers();
    assert!(
        saw_updates,
        "status with uart_errors > 0 and radiation overload packet must both update driver telemetry"
    );
}

#[test]
fn test_decode_settings_packet_0x0a_and_command_builders() {
    use super::protocol::{
        AveragingLevel, BleMode, ButtonFunction, SpectrumAutoReset, SpectrumDetail, TickSoundType,
        build_alarm1_level_packet, build_alarm2_level_packet, build_averaging_level_packet,
        build_ble_mode_packet, build_bool_command, build_button_function_packet,
        build_energy_range_packet, build_factory_reset_settings_packet,
        build_led_flash_duration_packet, build_noise_filter_packet, build_request_settings_packet,
        build_reset_dose_packet, build_spectrum_auto_reset_packet, build_spectrum_detail_packet,
        build_tick_sound_type_packet, build_ticks_scale_packet, decode_settings_packet,
    };

    let mut pkt = vec![0u8; 29];
    pkt[1] = 0x0A;
    pkt[2] = 3; // spectrum mode
    pkt[3] = 0x01 | (2 << 1); // ticksEnabled=true, autoReset=OnWithBeep (2)
    pkt[4] = 10; // ticksScale = 10
    pkt[5] = 1; // ticksLed
    pkt[6] = 1; // ticksBuzzer
    pkt[8..10].copy_from_slice(&12u16.to_le_bytes()); // Type 7 (12)
    pkt[10] = 0b1011_0101; // alarm1: en=1,led=0,snd=1,vib=0; alarm2: en=1,led=1,snd=0,vib=1
    pkt[11] = 3; // 600 ch
    pkt[15] = 3; // BatterySaving
    pkt[16..18].copy_from_slice(&5u16.to_le_bytes()); // 50 ms
    pkt[18] = 2; // High (45-3500 keV)
    pkt[19..21].copy_from_slice(&250u16.to_le_bytes()); // 250 cps
    pkt[21..23].copy_from_slice(&125u16.to_le_bytes()); // 125 uR/h = 1.25 uSv/h
    pkt[23] = 16; // LowSens
    pkt[24] = 1; // ClicksSound
    pkt[25] = 2; // AlarmsToggle
    pkt[26] = 3; // RestartSpectrum
    pkt[27] = 0b11; // alarm1_ticks + alarm2_ticks
    pkt[28] = 45; // noiseFilterRange = 45
    append_frame_checksum(&mut pkt);

    let s = decode_settings_packet(&pkt).expect("valid checksummed 0x0A packet");
    assert!(s.ticks_enabled);
    assert_eq!(s.spectrum_auto_reset, SpectrumAutoReset::OnWithBeep);
    assert_eq!(s.ticks_scale, 10);
    assert!(s.ticks_led);
    assert!(s.ticks_buzzer);
    assert_eq!(s.tick_sound_type, TickSoundType::Type7);
    assert!(s.alarm1_enabled);
    assert!(!s.alarm1_led);
    assert!(s.alarm1_sound);
    assert!(!s.alarm1_vibro);
    assert!(s.alarm1_ticks);
    assert!(s.alarm2_enabled);
    assert!(s.alarm2_led);
    assert!(!s.alarm2_sound);
    assert!(s.alarm2_vibro);
    assert!(s.alarm2_ticks);
    assert_eq!(s.spectrum_detail, SpectrumDetail::Medium600);
    assert_eq!(s.ble_mode, BleMode::BatterySaving);
    assert_eq!(s.led_flash_10ms, 5);
    assert_eq!(s.energy_range, EnergyRange::High);
    assert_eq!(s.alarm1_cps, 250);
    assert_eq!(s.alarm2_ur_h, 125);
    assert_eq!(s.averaging_level, AveragingLevel::LowSens);
    assert_eq!(s.button_single, ButtonFunction::ClicksSound);
    assert_eq!(s.button_double, ButtonFunction::AlarmsToggle);
    assert_eq!(s.button_triple, ButtonFunction::RestartSpectrum);
    assert_eq!(s.noise_filter_range, 45);

    // Corrupted checksum must be rejected
    let mut bad = pkt.clone();
    *bad.last_mut().unwrap() ^= 0x01;
    assert!(decode_settings_packet(&bad).is_none());

    assert_eq!(build_request_settings_packet(), [0x1B, 0x01]);
    assert_eq!(build_energy_range_packet(EnergyRange::High), [0x1E, 2]);
    assert_eq!(build_factory_reset_settings_packet(), [0x0F, 0x00]);
    assert_eq!(build_bool_command(0x15, true), [0x15, 1]);
    assert_eq!(build_ticks_scale_packet(0), [0x16, 1]);
    assert_eq!(build_ticks_scale_packet(255), [0x16, 250]);
    assert_eq!(
        build_tick_sound_type_packet(TickSoundType::Type6),
        [0x19, 0x00, 11]
    );
    assert_eq!(build_led_flash_duration_packet(2), [0x32, 0x00, 0x02]);
    assert_eq!(build_alarm1_level_packet(5000), [0x13, 0x13, 0x88]);
    assert_eq!(build_alarm2_level_packet(20), [0x14, 0x00, 0x14]);
    assert_eq!(
        build_averaging_level_packet(AveragingLevel::LowSens),
        [0x39, 16]
    );
    assert_eq!(
        build_spectrum_detail_packet(SpectrumDetail::Full1800),
        [0x3F, 1]
    );
    assert_eq!(
        build_spectrum_auto_reset_packet(SpectrumAutoReset::OnWithBeep),
        [0x5A, 2]
    );
    assert_eq!(build_noise_filter_packet(10), [0x4B, 20]);
    assert_eq!(build_ble_mode_packet(BleMode::Fast), [0x5C, 1]);
    assert_eq!(
        build_button_function_packet(2, ButtonFunction::AlarmsToggle),
        [0x3A, 2, 2]
    );
    assert_eq!(build_reset_dose_packet(), [0x41]);
}

#[tokio::test]
async fn test_raysid_settings_sync_and_apply_all_controls() {
    use super::protocol::{
        AveragingLevel, BleMode, ButtonFunction, SpectrumAutoReset, SpectrumDetail, TickSoundType,
        build_alarm1_level_packet, build_alarm2_level_packet, build_averaging_level_packet,
        build_ble_mode_packet, build_bool_command, build_button_function_packet,
        build_factory_reset_settings_packet, build_led_flash_duration_packet,
        build_noise_filter_packet, build_request_settings_packet, build_reset_dose_packet,
        build_spectrum_auto_reset_packet, build_spectrum_detail_packet,
        build_tick_sound_type_packet, build_ticks_scale_packet,
    };
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-settings"));
    let drv = from_link(mock.clone(), "RaySID-settings");

    // Push a checksummed 0x0A settings packet into the RX stream before reading settings.
    let mut pkt = vec![0u8; 29];
    pkt[1] = 0x0A;
    pkt[3] = 0x01; // ticks_enabled = true
    pkt[4] = 5; // ticks_scale = 5
    pkt[8..10].copy_from_slice(&5u16.to_le_bytes()); // Type 5
    pkt[10] = 0b0001_0001; // alarm1 + alarm2 enabled
    pkt[11] = 1; // Full1800
    pkt[15] = 1; // Fast
    pkt[16..18].copy_from_slice(&10u16.to_le_bytes()); // 100 ms
    pkt[18] = 8; // Low
    pkt[19..21].copy_from_slice(&100u16.to_le_bytes()); // 100 cps
    pkt[21..23].copy_from_slice(&200u16.to_le_bytes()); // 2.00 uSv/h
    pkt[23] = 1; // HighSens
    pkt[24] = 3; // RestartSpectrum
    pkt[28] = 60; // noise filter
    append_frame_checksum(&mut pkt);
    mock.push_incoming(pkt);
    drv.start_workers();

    let map = drv.read_settings().await.unwrap();
    assert_eq!(map.get("ticks_enabled"), Some(&SettingValue::Bool(true)));
    assert_eq!(map.get("ticks_scale"), Some(&SettingValue::Int(5)));
    assert_eq!(
        map.get("tick_sound_type"),
        Some(&SettingValue::Choice("Type 5".to_string()))
    );
    assert_eq!(map.get("alarm1_cps"), Some(&SettingValue::Int(100)));
    assert_eq!(map.get("alarm2_usv_h"), Some(&SettingValue::Float(2.0)));
    assert_eq!(map.get("led_flash_ms"), Some(&SettingValue::Int(100)));
    assert_eq!(map.get("noise_filter_range"), Some(&SettingValue::Int(60)));
    assert_eq!(
        map.get("energy_range"),
        Some(&SettingValue::Choice(
            EnergyRange::Low.as_setting_str().to_string()
        ))
    );
    assert_eq!(
        map.get("ble_mode"),
        Some(&SettingValue::Choice(
            BleMode::Fast.as_setting_str().to_string()
        ))
    );
    assert_eq!(
        map.get("button_single"),
        Some(&SettingValue::Choice(
            ButtonFunction::RestartSpectrum.as_setting_str().to_string()
        ))
    );

    let sent_before = mock.sent_packets().len();
    assert!(
        mock.sent_packets()
            .contains(&build_tx2_packet(&build_request_settings_packet()).unwrap()),
        "read_settings must send 1B 01 settings request"
    );

    // Apply representative controls across all groups.
    drv.apply_setting(
        "averaging_level",
        SettingValue::Choice(AveragingLevel::LowSens.as_setting_str().to_string()),
    )
    .await
    .unwrap();
    drv.apply_setting(
        "spectrum_detail",
        SettingValue::Choice(SpectrumDetail::Coarse200.as_setting_str().to_string()),
    )
    .await
    .unwrap();
    drv.apply_setting(
        "spectrum_auto_reset",
        SettingValue::Choice(SpectrumAutoReset::On.as_setting_str().to_string()),
    )
    .await
    .unwrap();
    drv.apply_setting("noise_filter_range", SettingValue::Int(55))
        .await
        .unwrap();
    drv.apply_setting("ticks_enabled", SettingValue::Bool(false))
        .await
        .unwrap();
    drv.apply_setting("ticks_scale", SettingValue::Int(15))
        .await
        .unwrap();
    drv.apply_setting("led_flash_ms", SettingValue::Int(50))
        .await
        .unwrap();
    drv.apply_setting(
        "tick_sound_type",
        SettingValue::Choice(TickSoundType::Type8.as_setting_str().to_string()),
    )
    .await
    .unwrap();
    drv.apply_setting("alarm1_enabled", SettingValue::Bool(true))
        .await
        .unwrap();
    drv.apply_setting("alarm1_cps", SettingValue::Int(500))
        .await
        .unwrap();
    drv.apply_setting("alarm2_usv_h", SettingValue::Float(1.5))
        .await
        .unwrap();
    drv.apply_setting(
        "ble_mode",
        SettingValue::Choice(BleMode::BatterySaving.as_setting_str().to_string()),
    )
    .await
    .unwrap();
    drv.apply_setting(
        "button_double",
        SettingValue::Choice(ButtonFunction::AlarmsToggle.as_setting_str().to_string()),
    )
    .await
    .unwrap();
    drv.apply_setting("reset_dose", SettingValue::Action)
        .await
        .unwrap();
    drv.apply_setting("factory_reset_settings", SettingValue::Action)
        .await
        .unwrap();

    let sent = &mock.sent_packets()[sent_before..];
    for expected in [
        build_tx2_packet(&build_averaging_level_packet(AveragingLevel::LowSens)).unwrap(),
        build_tx2_packet(&build_spectrum_detail_packet(SpectrumDetail::Coarse200)).unwrap(),
        build_tx2_packet(&build_spectrum_auto_reset_packet(SpectrumAutoReset::On)).unwrap(),
        build_tx2_packet(&build_noise_filter_packet(55)).unwrap(),
        build_tx2_packet(&build_bool_command(0x15, false)).unwrap(),
        build_tx2_packet(&build_ticks_scale_packet(15)).unwrap(),
        build_tx2_packet(&build_led_flash_duration_packet(5)).unwrap(),
        build_tx2_packet(&build_tick_sound_type_packet(TickSoundType::Type8)).unwrap(),
        build_tx2_packet(&build_bool_command(0x17, true)).unwrap(),
        build_tx2_packet(&build_alarm1_level_packet(500)).unwrap(),
        build_tx2_packet(&build_alarm2_level_packet(150)).unwrap(),
        build_tx2_packet(&build_ble_mode_packet(BleMode::BatterySaving)).unwrap(),
        build_tx2_packet(&build_button_function_packet(
            2,
            ButtonFunction::AlarmsToggle,
        ))
        .unwrap(),
        build_tx2_packet(&build_reset_dose_packet()).unwrap(),
        build_tx2_packet(&build_factory_reset_settings_packet()).unwrap(),
    ] {
        assert!(
            sent.contains(&expected),
            "missing expected TX2 command {expected:02X?}"
        );
    }

    drv.stop_workers();
}

fn build_real_firmware_frame(
    pkt_type: u8,
    payload_after_type: &[u8],
    with_delimiter: bool,
) -> Vec<u8> {
    let total_len = 2 + payload_after_type.len() + 3;
    assert!((4..=256).contains(&total_len));
    let mut frame = Vec::with_capacity(total_len + usize::from(with_delimiter));
    frame.push(if total_len == 256 { 0 } else { total_len as u8 });
    frame.push(pkt_type);
    frame.extend_from_slice(payload_after_type);
    let chk = checksum_decode(&frame);
    frame.push((chk & 0xFF) as u8);
    frame.push(((chk >> 8) & 0xFF) as u8);
    frame.push(((chk >> 16) & 0xFF) as u8);
    if with_delimiter {
        frame.push(0x55);
    }
    frame
}

#[tokio::test]
async fn test_raysid_delimited_ble_stream_acks_and_corrupt_0x0a_never_flip_settings() {
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-framing"));
    let drv = from_link(mock.clone(), "RaySID-framing");

    // 1. Valid 32-byte 0x0A settings packet (+ 0x55 delimiter) with all alarm enables OFF
    let mut settings_body = vec![0u8; 27]; // bytes [2..=28] -> 2 + 27 + 3 = 32 bytes
    settings_body[0] = 3; // data[2]: mode
    settings_body[1] = 0x01; // data[3]: ticks_enabled = true, auto_reset = Off
    settings_body[2] = 20; // data[4]: ticks_scale = 20
    settings_body[3] = 1; // data[5]: ticks_led = true
    settings_body[4] = 0; // data[6]: ticks_buzzer = false
    settings_body[6..8].copy_from_slice(&11u16.to_le_bytes()); // data[8..10]: Type 6 (11)
    settings_body[8] = 0x00; // data[10]: ALL alarm checkboxes OFF
    settings_body[9] = 1; // data[11]: Full1800
    settings_body[13] = 2; // data[15]: BleMode::Medium
    settings_body[14..16].copy_from_slice(&2u16.to_le_bytes()); // data[16..18]: 20 ms
    settings_body[16] = 4; // data[18]: Mid
    settings_body[17..19].copy_from_slice(&50u16.to_le_bytes()); // data[19..21]: 50 cps
    settings_body[19..21].copy_from_slice(&50u16.to_le_bytes()); // data[21..23]: 0.50 uSv/h
    settings_body[21] = 4; // data[23]: Medium
    settings_body[25] = 0; // data[27]: alarm ticks OFF
    settings_body[26] = 30; // data[28]: noise filter = 30
    let valid_0x0a = build_real_firmware_frame(0x0A, &settings_body, true);

    // 2. Real-firmware 0x1F (31) TX command ACK packet (+ 0x55 delimiter)
    let ack_0x1f = build_real_firmware_frame(0x1F, &[0x01], true);

    // 3. Corrupted / misaligned 0x0A bytes (bad checksum) with 0xFF trying to turn ALL checkboxes ON
    let mut bogus_0x0a = vec![0xFFu8; 33];
    bogus_0x0a[0] = 32;
    bogus_0x0a[1] = 0x0A;
    bogus_0x0a[32] = 0x55;

    // 4. Delimited 0x30 spectrum chunk (+ trailing 0x00 pad byte before 3-byte checksum + 0x55 delimiter)
    //    start_ch=4, init=25, delta +5 -> [25, 30], plus 1 pad byte 0x00 at bArr[L-4]
    let spec_0x30 = build_real_firmware_frame(0x30, &[4, 0, 25, 0, 0, 0x41, 5, 0x00], true);

    // 5. Delimited 18-byte 0x17 CPS packet (+ 0x55 delimiter)
    let mut cps_body = vec![0u8; 13]; // bytes [2..=14] -> 2 + 13 + 3 = 18 bytes
    cps_body[0] = 0;
    cps_body[1..3].copy_from_slice(&6600u16.to_le_bytes()); // 600 * 10 / 600.0 = 10.0 CPS
    cps_body[3] = 1;
    cps_body[4..6].copy_from_slice(&6600u16.to_le_bytes()); // 0.10 uSv/h
    cps_body[12] = 0; // data[14]: no overload
    let cps_0x17 = build_real_firmware_frame(0x17, &cps_body, true);

    let mut wire_stream = Vec::new();
    wire_stream.extend_from_slice(&valid_0x0a);
    wire_stream.extend_from_slice(&ack_0x1f);
    wire_stream.extend_from_slice(&bogus_0x0a);
    wire_stream.extend_from_slice(&spec_0x30);
    wire_stream.extend_from_slice(&cps_0x17);

    // Fragment into 20-byte BLE ATT notifications
    for chunk in wire_stream.chunks(20) {
        mock.push_incoming(chunk.to_vec());
    }

    drv.start_workers();

    let mut got_cps = false;
    for _ in 0..40 {
        let rt = drv.read_realtime().await.unwrap();
        if (rt.cps - 10.0).abs() < 1e-6 {
            got_cps = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        got_cps,
        "delimited 0x17 CPS packet after 0x1F ACK and bogus 0x0A must decode"
    );

    let spec = drv.read_spectrum().await.unwrap();
    assert!(
        (spec.y_axis[4] - 25.0).abs() < 1e-6,
        "delimited 0x30 ch4 must decode"
    );
    assert!(
        (spec.y_axis[5] - 30.0).abs() < 1e-6,
        "delimited 0x30 ch5 must decode"
    );

    // Bogus 0x0A with bad checksum must NOT have turned all alarm checkboxes ON!
    // Apply one unrelated setting and read back cached settings snapshot:
    drv.apply_setting("ticks_led", SettingValue::Bool(false))
        .await
        .unwrap();
    let snap = drv.read_settings().await.unwrap();
    assert_eq!(snap.get("alarm1_enabled"), Some(&SettingValue::Bool(false)));
    assert_eq!(snap.get("alarm1_led"), Some(&SettingValue::Bool(false)));
    assert_eq!(snap.get("alarm2_enabled"), Some(&SettingValue::Bool(false)));
    assert_eq!(snap.get("ticks_buzzer"), Some(&SettingValue::Bool(false)));
    assert_eq!(snap.get("ticks_led"), Some(&SettingValue::Bool(false)));
    assert_eq!(
        snap.get("tick_sound_type"),
        Some(&SettingValue::Choice("Type 6".to_string()))
    );

    drv.stop_workers();
}

#[tokio::test]
async fn test_raysid_initial_read_settings_waits_for_ble_reply_and_post_apply_skips_1b01_race() {
    use super::protocol::build_request_settings_packet;
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-race"));
    let drv = from_link(mock.clone(), "RaySID-race");
    drv.start_workers();

    // Simulate realistic 260 ms BLE round-trip (> old 150 ms timeout) for initial 0x0A response
    let mock_delayed = mock.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(260)).await;
        let mut settings_body = vec![0u8; 27];
        settings_body[0] = 3;
        settings_body[1] = 0x01; // ticks_enabled = true
        settings_body[2] = 50; // ticks_scale = 50
        settings_body[3] = 1; // ticks_led = true
        settings_body[4] = 1; // ticks_buzzer = true
        settings_body[6..8].copy_from_slice(&4u16.to_le_bytes()); // Type 4
        settings_body[8] = 0b1111_1111; // all alarms ON on hardware
        settings_body[13] = 2;
        settings_body[14..16].copy_from_slice(&2u16.to_le_bytes());
        settings_body[16] = 4;
        settings_body[21] = 4;
        settings_body[26] = 30;
        mock_delayed.push_incoming(build_real_firmware_frame(0x0A, &settings_body, true));
    });

    let initial = drv.read_settings().await.unwrap();
    assert_eq!(
        initial.get("ticks_scale"),
        Some(&SettingValue::Int(50)),
        "initial read_settings must wait beyond 150 ms for real BLE 0x0A response"
    );
    assert_eq!(
        initial.get("alarm1_enabled"),
        Some(&SettingValue::Bool(true))
    );

    // Clear sent log, toggle one checkbox (`alarm1_enabled` -> false), then call `read_settings()`
    // immediately as `DeviceRunner` does after `SetSetting`.
    let sent_before_toggle = mock.sent_packets().len();
    drv.apply_setting("alarm1_enabled", SettingValue::Bool(false))
        .await
        .unwrap();
    let after_toggle = drv.read_settings().await.unwrap();
    assert_eq!(
        after_toggle.get("alarm1_enabled"),
        Some(&SettingValue::Bool(false))
    );
    let req_1b01 = build_tx2_packet(&build_request_settings_packet()).unwrap();
    let sent_during_toggle = &mock.sent_packets()[sent_before_toggle..];
    assert!(
        !sent_during_toggle.contains(&req_1b01),
        "post-apply_setting read_settings must not blast a competing 1B 01 over RN487x UART once synced"
    );

    drv.stop_workers();
}

#[tokio::test]
async fn test_raysid_official_opcodes_for_energy_range_tick_type_and_factory_reset() {
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-opcodes"));
    let drv = from_link(mock.clone(), "RaySID-opcodes");

    let schema_ids: Vec<&str> = drv.info().settings_schema.iter().map(|d| d.id).collect();
    assert!(!schema_ids.contains(&"ticks_vibro"));
    assert!(!schema_ids.contains(&"test_alarm1"));
    assert!(!schema_ids.contains(&"test_alarm2"));
    assert!(schema_ids.contains(&"tick_sound_type"));

    let start = mock.sent_packets().len();
    drv.apply_setting(
        "energy_range",
        SettingValue::Choice("High (45-3500 keV)".to_string()),
    )
    .await
    .unwrap();
    drv.reset_spectrum().await.unwrap();
    drv.apply_setting(
        "tick_sound_type",
        SettingValue::Choice("Type 6".to_string()),
    )
    .await
    .unwrap();
    drv.apply_setting("factory_reset_settings", SettingValue::Action)
        .await
        .unwrap();

    let sent = &mock.sent_packets()[start..];
    assert_eq!(
        sent[0],
        build_tx2_packet(&[0x1E, 2]).unwrap(),
        "energy_range setting must use 0x1E"
    );
    assert_eq!(
        sent[1],
        build_tx2_packet(&[0x10, 2]).unwrap(),
        "reset_spectrum must use 0x10"
    );
    assert_eq!(
        sent[2],
        build_tx2_packet(&[0x19, 0x00, 11]).unwrap(),
        "Type 6 must send 0x19 00 0B"
    );
    assert_eq!(
        sent[3],
        build_tx2_packet(&[0x0F, 0x00]).unwrap(),
        "factory_reset_settings must send 0x0F 00"
    );
}

#[tokio::test]
async fn test_raysid_live_sync_and_sparse_channel_spectrum_packets_and_1byte_0x3e_request() {
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-spec-live"));
    let drv = from_link(mock.clone(), "RaySID-spec-live");

    // 1. Type 105 (`100 + coord_size(1)*4 + point_size(1)` -> div=1, 2-byte LE start_ch, 8-bit packed values):
    //    start_ch = 100, values = [12, 35, 7] (since < 6000, unpack_value(v) == v)
    let sync_linear = build_real_firmware_frame(105, &[100, 0, 12, 35, 7], true);

    // 2. Type 106 (`100 + coord_size(1)*4 + point_size(2)` -> div=1, 2-byte LE start_ch, two 12-bit packed values in 3 bytes):
    //    start_ch = 200, v1 = 0x123 (291), v2 = 0x456 (1110) -> b0=0x12, b1=0x45, b2=0x36
    let sync_12bit = build_real_firmware_frame(106, &[200, 0, 0x12, 0x45, 0x36], true);

    // 3. Type 151 (`148 + coord_size(1)*2 + point_size(1)` -> div=1, sparse (u16 LE ch, u16 LE packed val)):
    //    (ch=512, val=6600 -> unpack_value(6600) = 6000.0), (ch=1460, val=42 -> 42.0)
    let mut sparse_payload = Vec::new();
    sparse_payload.extend_from_slice(&512u16.to_le_bytes());
    sparse_payload.extend_from_slice(&6600u16.to_le_bytes());
    sparse_payload.extend_from_slice(&1460u16.to_le_bytes());
    sparse_payload.extend_from_slice(&42u16.to_le_bytes());
    let sparse_live = build_real_firmware_frame(151, &sparse_payload, true);

    // 4. Valid 0x01 metadata packet with counts = 1500, uptime = 240 ticks (20.0 s)
    let mut valid_meta_body = Vec::new();
    valid_meta_body.extend_from_slice(&1500u32.to_le_bytes());
    valid_meta_body.extend_from_slice(&240u32.to_le_bytes()); // 20.0 s
    valid_meta_body.extend_from_slice(&0u32.to_le_bytes());
    valid_meta_body.extend_from_slice(&[0, 0, 0]);
    let valid_meta = build_real_firmware_frame(0x01, &valid_meta_body, true);

    // 5. Bogus 0x01 metadata packet with absurd uninitialized uptime_raw = 3_959_682_337 (~329,973,528.1 s)
    let mut absurd_meta_body = Vec::new();
    absurd_meta_body.extend_from_slice(&1500u32.to_le_bytes());
    absurd_meta_body.extend_from_slice(&3_959_682_337u32.to_le_bytes());
    absurd_meta_body.extend_from_slice(&0u32.to_le_bytes());
    absurd_meta_body.extend_from_slice(&[0, 0, 0]);
    let absurd_meta = build_real_firmware_frame(0x01, &absurd_meta_body, true);

    for pkt in [
        sync_linear,
        sync_12bit,
        sparse_live,
        valid_meta,
        absurd_meta,
    ] {
        mock.push_incoming(pkt);
    }

    drv.start_workers();

    let mut ready = false;
    for _ in 0..40 {
        let spec = drv.read_spectrum().await.unwrap();
        if (spec.y_axis[1460] - 42.0).abs() < 1e-6 && (spec.live_time - 20.0).abs() < 1e-6 {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        ready,
        "expected live 100..=147 and 148..=171 spectrum packets to populate spectrum channels"
    );

    let spec = drv.read_spectrum().await.unwrap();
    assert!((spec.y_axis[100] - 12.0).abs() < 1e-6);
    assert!((spec.y_axis[101] - 35.0).abs() < 1e-6);
    assert!((spec.y_axis[102] - 7.0).abs() < 1e-6);
    assert!((spec.y_axis[200] - 291.0).abs() < 1e-6);
    assert!((spec.y_axis[201] - 1110.0).abs() < 1e-6);
    assert!((spec.y_axis[512] - 6000.0).abs() < 1e-6);
    assert!((spec.y_axis[1460] - 42.0).abs() < 1e-6);
    assert!(
        (spec.live_time - 20.0).abs() < 1e-6,
        "absurd 329M-second uptime must be rejected, preserving 20.0 s live_time (got {})",
        spec.live_time
    );

    // Ping worker must request spectrum using official 1-byte [0x3E] command (`Tab2.java:4317`)
    let expected_1byte_0x3e = build_tx2_packet(&[0x3E]).unwrap();
    let mut saw_1byte_req = false;
    for _ in 0..20 {
        if mock.sent_packets().contains(&expected_1byte_0x3e) {
            saw_1byte_req = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_1byte_req,
        "ping_task must send official 1-byte [0x3E] spectrum sync request"
    );

    // Device-side spectrum restart (`counts * 2 < prev_counts`, e.g. physical button press) must clear stale bins
    let mut reset_meta_body = Vec::new();
    reset_meta_body.extend_from_slice(&5u32.to_le_bytes()); // 5 * 2 < 1500
    reset_meta_body.extend_from_slice(&12u32.to_le_bytes()); // 1.0 s
    reset_meta_body.extend_from_slice(&0u32.to_le_bytes());
    reset_meta_body.extend_from_slice(&[0, 0, 0]);
    mock.push_incoming(build_real_firmware_frame(0x01, &reset_meta_body, true));

    let mut cleared = false;
    for _ in 0..30 {
        let spec_after = drv.read_spectrum().await.unwrap();
        if (spec_after.live_time - 1.0).abs() < 1e-6 {
            assert_eq!(
                spec_after.y_axis[512], 0.0,
                "device-side spectrum reset must clear old bins"
            );
            cleared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        cleared,
        "expected post-reset 0x01 metadata packet to update live_time to 1.0 s"
    );

    drv.stop_workers();
}

#[tokio::test]
async fn test_raysid_default_kev_calibration_tracks_energy_range_and_channel_th_avg() {
    use crate::device_wrapper_base::SettingValue;

    fn horner(coeffs: &[f64], ch: f64) -> f64 {
        coeffs.iter().fold(0.0, |acc, &c| acc.mul_add(ch, c))
    }
    fn assert_strictly_monotonic_1800(coeffs: &[f64], label: &str) {
        assert!(coeffs.len() >= 2, "{label}: expected polynomial coefficients");
        assert!(
            coeffs.iter().all(|c| c.is_finite()),
            "{label}: non-finite coefficient in {coeffs:?}"
        );
        let mut prev = horner(coeffs, 0.0);
        for ch in 1..1800 {
            let cur = horner(coeffs, f64::from(ch));
            assert!(
                cur > prev,
                "{label}: non-monotonic at ch={ch} (prev={prev}, cur={cur})"
            );
            prev = cur;
        }
    }

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-cal"));
    let drv = from_link(mock.clone(), "RaySID-cal");

    // 1. Default Mid range (channelThAvg = 847.0):
    let spec_mid = drv.read_spectrum().await.unwrap();
    let mid_cal = spec_mid
        .calib_coeff
        .expect("RaySID read_spectrum must return default keV calibration coefficients");
    assert_strictly_monotonic_1800(&mid_cal, "Mid@847");
    assert!((0.0..=30.0).contains(&horner(&mid_cal, 0.0)));
    assert!((2050.0..=2150.0).contains(&horner(&mid_cal, 1799.0)));
    assert!(
        (horner(&mid_cal, 1.2749 * 847.0) - 661.7).abs() <= 8.0,
        "Mid Cs-137 mismatch: got {}",
        horner(&mid_cal, 1.2749 * 847.0)
    );
    assert!(
        (horner(&mid_cal, 1.9279 * 847.0) - 1460.8).abs() <= 12.0,
        "Mid K-40 mismatch: got {}",
        horner(&mid_cal, 1.9279 * 847.0)
    );

    // 2. Receive 0x02 status packet with channelThAvg = 825.0 (`(825 - 700) * 100 = 12_500`)
    //    and switch energy_range to Low (`8..1000 keV`).
    let mut status_body = Vec::new();
    status_body.extend_from_slice(&1235u16.to_le_bytes()); // 23.5 C
    status_body.extend_from_slice(&900u16.to_le_bytes()); // 90.0% battery
    status_body.push(0); // not charging
    status_body.extend_from_slice(&125i16.to_le_bytes()); // channelTh - 700
    status_body.extend_from_slice(&12_500i16.to_le_bytes()); // (channelThAvg - 700) * 100 -> 825.0
    status_body.push(0x01); // temp_ok
    status_body.extend_from_slice(&0u16.to_le_bytes()); // uart_errors
    mock.push_incoming(build_real_firmware_frame(0x02, &status_body, true));

    drv.start_workers();
    drv.apply_setting(
        "energy_range",
        SettingValue::Choice(EnergyRange::Low.as_setting_str().to_string()),
    )
    .await
    .unwrap();

    // Wait briefly for rx_task to ingest the 0x02 channelThAvg status update:
    let mut low_cal = Vec::new();
    for _ in 0..30 {
        low_cal = drv.read_spectrum().await.unwrap().calib_coeff.unwrap();
        if (horner(&low_cal, 825.0) - 239.0).abs() <= 4.0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_strictly_monotonic_1800(&low_cal, "Low@825");
    assert!((980.0..=1020.0).contains(&horner(&low_cal, 1799.0)));
    assert!(
        (horner(&low_cal, 825.0) - 239.0).abs() <= 5.0,
        "Low Pb-212 239 keV must track shifted channelThAvg=825, got {}",
        horner(&low_cal, 825.0)
    );
    assert!(
        (horner(&low_cal, 1500.0) - 661.7).abs() <= 8.0,
        "Low Cs-137 mismatch: got {}",
        horner(&low_cal, 1500.0)
    );

    // 3. Switch energy_range to High (`20..3500 keV`):
    drv.apply_setting(
        "energy_range",
        SettingValue::Choice(EnergyRange::High.as_setting_str().to_string()),
    )
    .await
    .unwrap();
    let high_cal = drv.read_spectrum().await.unwrap().calib_coeff.unwrap();
    let high_apk_spline = super::protocol::default_channel_energies_kev(EnergyRange::High, 825.0);
    assert_strictly_monotonic_1800(&high_cal, "High@825");
    assert!((3450.0..=3550.0).contains(&horner(&high_cal, 1799.0)));
    let tl208_ch = 1.6559 * 825.0;
    let tl208_poly = horner(&high_cal, tl208_ch);
    let tl208_spline = high_apk_spline[tl208_ch.round() as usize];
    assert!(
        (tl208_poly - tl208_spline).abs() <= 15.0 && (tl208_poly - 2614.5).abs() <= 30.0,
        "High Tl-208 mismatch at channelThAvg=825: poly={tl208_poly}, apk_spline={tl208_spline}"
    );

    drv.stop_workers();
}

#[test]
fn test_decode_status_tenths_percent_and_short_frame() {
    // 768 = 76.8% (previously `768 & 0xFF == 0`!) in a short 10-byte frame (no uart_errors).
    let mut short_pkt = vec![10, 0x02];
    short_pkt.extend_from_slice(&1220u16.to_le_bytes()); // 22.0 C
    short_pkt.extend_from_slice(&768u16.to_le_bytes()); // 76.8% -> 77%
    short_pkt.push(0x00); // not charging
    short_pkt.extend_from_slice(&[0xAA, 0xBB, 0xCC]); // 3-byte checksum placeholder
    let st = decode_status_packet(&short_pkt).expect("short 0x02 status frame must decode");
    assert_eq!(st.battery, 77);
    assert!((st.temperature - 22.0).abs() < 1e-4);
    assert!(!st.charging);
    assert_eq!(st.uart_errors, 0);

    // 1000 = 100.0%
    let mut full_pkt = vec![10, 0x02];
    full_pkt.extend_from_slice(&1250u16.to_le_bytes());
    full_pkt.extend_from_slice(&1000u16.to_le_bytes());
    full_pkt.push(0x01);
    full_pkt.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
    let st_full = decode_status_packet(&full_pkt).expect("100% status must decode");
    assert_eq!(st_full.battery, 100);
    assert!(st_full.charging);
}

#[test]
fn test_decode_spectrum_64_point_block_and_end_of_range_clipping() {
    // 1. Control byte 0x40 => point_type = 1 (1-byte deltas), raw_amount = 0 => 64 points.
    let mut pkt = vec![0, 0x30];
    pkt.extend_from_slice(&1000u16.to_le_bytes()); // start_ch = 1000
    pkt.extend_from_slice(&[10, 0, 0]); // initial_value = 10
    pkt.push(0x40); // point_type=1, amount=64
    pkt.extend(std::iter::repeat_n(1u8, 64)); // +1 each channel
    append_frame_checksum(&mut pkt);

    let chunk = decode_spectrum_packet(&pkt).expect("64-point block must decode");
    assert_eq!(chunk.start_ch, 1000);
    assert_eq!(chunk.end_ch, 1065);
    assert_eq!(chunk.values.len(), 65);
    assert!((chunk.values[0] - 10.0).abs() < 1e-9);
    assert!((chunk.values[64] - 74.0).abs() < 1e-9);

    // 2. Final chunk whose trailing deltas step past channel 1799 must clip cleanly, not return None.
    let mut tail = vec![0, 0x30];
    tail.extend_from_slice(&1795u16.to_le_bytes()); // 5 channels left (1795..1800)
    tail.extend_from_slice(&[20, 0, 0]); // initial_value at ch 1795
    tail.push(0x40 | 6); // 6 deltas -> reaches ch 1801 (past 1799)
    tail.extend_from_slice(&[1, 1, 1, 1, 1, 1]);
    append_frame_checksum(&mut tail);

    let tail_chunk = decode_spectrum_packet(&tail).expect("tail chunk past 1799 must not be dropped");
    assert_eq!(tail_chunk.start_ch, 1795);
    assert_eq!(tail_chunk.end_ch, 1800);
    assert_eq!(tail_chunk.values.len(), 5);
}
