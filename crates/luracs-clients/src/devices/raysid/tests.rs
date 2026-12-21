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

fn append_cps_checksum(pkt: &mut Vec<u8>) {
    let chk = checksum_decode(&pkt[1..]);
    let b0 = ((chk >> 16) & 0xFF) as u8;
    let b1 = ((chk >> 8) & 0xFF) as u8;
    // Python stores exp_byte1 at -4 (len-4) and exp_byte0 at -3 (len-3), then 2 trailing bytes
    pkt.push(b1);
    pkt.push(b0);
    pkt.push(0x00);
    pkt.push(0x00);
    pkt[0] = (pkt.len() - 1) as u8;
}

fn append_spectrum_checksum(pkt: &mut Vec<u8>) {
    // Set length byte (payload_len + 3 checksum bytes) before computing checksum over the whole packet
    let len_byte = pkt.len() + 2;
    pkt[0] = if len_byte == 256 { 0 } else { len_byte as u8 };
    let chk = checksum_decode(pkt);
    pkt.push((chk & 0xFF) as u8);
    pkt.push(((chk >> 8) & 0xFF) as u8);
    pkt.push(((chk >> 16) & 0xFF) as u8);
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
    // battery = 88, charging = 1, uart_errors = 0
    let mut status_pkt = vec![13, 0x02];
    status_pkt.extend_from_slice(&1235u16.to_le_bytes());
    status_pkt.extend_from_slice(&88u16.to_le_bytes());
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
    pkt.extend_from_slice(&[0, 0, 0]);
    pkt[0] = (pkt.len() - 1) as u8;
    let decoded = decode_spectrum_packet(&pkt).unwrap();
    assert!(!decoded.values.is_empty());

    // 0x32 (div 9)
    let pkt9 = vec![6, 0x32, 0x00, 0x00, 9, 0, 0];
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

    // Keepalive/ack (0x03, 0x06), invalid length=0 + unknown type 0xFF (resyncs immediately),
    // followed by a valid status packet (0x02) that must be parsed.
    link.push_incoming(vec![1, 0x03]);
    link.push_incoming(vec![1, 0x06]);
    link.push_incoming(vec![0, 0xFF]); // unknown type 0xFF -> immediate buf.clear()

    let mut status_pkt = vec![13, 0x02];
    status_pkt.extend_from_slice(&1215u16.to_le_bytes()); // 21.5 C
    status_pkt.extend_from_slice(&77u16.to_le_bytes()); // 77% battery
    status_pkt.push(0x01); // charging
    status_pkt.extend_from_slice(&[0u8; 7]);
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
    let mut status_pkt = vec![13, 0x02];
    status_pkt.extend_from_slice(&1250u16.to_le_bytes()); // 25.0 C
    status_pkt.extend_from_slice(&95u16.to_le_bytes());
    status_pkt.push(0x00);
    status_pkt.extend_from_slice(&[0u8; 7]);

    let mut meta_pkt = vec![16, 0x01];
    meta_pkt.extend_from_slice(&1000u32.to_le_bytes());
    meta_pkt.extend_from_slice(&360u32.to_le_bytes()); // 30.0 s
    meta_pkt.extend_from_slice(&0u32.to_le_bytes());
    meta_pkt.extend_from_slice(&[0, 0, 0]);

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
            SettingValue::Choice("High (40-3500 keV)".to_string()),
        )
        .await
        .unwrap();
    let s1 = driver.read_settings().await.unwrap();
    assert_eq!(
        s1.get("energy_range"),
        Some(&SettingValue::Choice("High (40-3500 keV)".to_string()))
    );

    // reset_spectrum must preserve High (0x10, 0x02), not reset to Mid (0x10, 0x04)
    driver.reset_spectrum().await.unwrap();
    let sent = mock.sent_packets();
    let expected_high_reset = build_tx2_packet(&build_reset_packet(EnergyRange::High)).unwrap();
    assert_eq!(sent.last().unwrap(), &expected_high_reset);

    let s2 = driver.read_settings().await.unwrap();
    assert_eq!(
        s2.get("energy_range"),
        Some(&SettingValue::Choice("High (40-3500 keV)".to_string()))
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
    // Test packet lengths where (len - 4) % 3 != 0, including len == 20 and len > 20 (e.g. 23, 42)
    for raw_len in [16usize, 19, 38] {
        // append_cps_checksum appends 4 bytes, so final lengths are 20, 23, 42
        let mut pkt = vec![0u8; raw_len];
        pkt[1] = 0x17;
        pkt[2] = 0; // CPS
        pkt[3..5].copy_from_slice(&3000u16.to_le_bytes());
        pkt[5] = 1; // Dose
        pkt[6..8].copy_from_slice(&6600u16.to_le_bytes());
        // Put non-zero data in byte 15 so exp_b1 is non-zero and tests the slice boundary
        pkt[raw_len - 1] = 0xAB;
        append_cps_checksum(&mut pkt);
        assert_eq!(pkt.len(), raw_len + 4);
        assert!(
            verify_cps_checksum(&pkt),
            "verify_cps_checksum failed for packet len={}",
            pkt.len()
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

    let mut status_with_uart_err = vec![13, 0x02];
    status_with_uart_err.extend_from_slice(&1260u16.to_le_bytes()); // 26.0 C
    status_with_uart_err.extend_from_slice(&64u16.to_le_bytes()); // 64% battery
    status_with_uart_err.push(0x01); // charging
    status_with_uart_err.extend_from_slice(&0u16.to_le_bytes());
    status_with_uart_err.extend_from_slice(&0u16.to_le_bytes());
    status_with_uart_err.push(0x01);
    status_with_uart_err.extend_from_slice(&3u16.to_le_bytes()); // uart_errors = 3 (> 0!)

    mock.push_incoming(status_with_uart_err);
    mock.push_incoming(overload_pkt);

    let sent_before_reconnect = mock.sent_packets().len();
    drv.on_reconnect().await.unwrap();

    let expected_high_reset = build_tx2_packet(&build_reset_packet(EnergyRange::High)).unwrap();
    assert!(
        mock.sent_packets()[sent_before_reconnect..]
            .iter()
            .any(|p| p == &expected_high_reset),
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
        AveragingLevel, BleMode, ButtonFunction, SpectrumAutoReset, SpectrumDetail,
        build_alarm1_level_packet, build_alarm2_level_packet, build_averaging_level_packet,
        build_ble_mode_packet, build_bool_command, build_button_function_packet,
        build_factory_reset_settings_packet, build_led_flash_duration_packet,
        build_noise_filter_packet, build_request_settings_packet, build_reset_dose_packet,
        build_spectrum_auto_reset_packet, build_spectrum_detail_packet, build_test_alarm_packet,
        build_tick_tone_packet, build_ticks_scale_packet, decode_settings_packet,
    };

    let mut pkt = vec![0u8; 33];
    pkt[0] = 32; // expected_len = 32 (33 bytes total with length byte)
    pkt[1] = 0x0A;
    pkt[2] = 3; // spectrum mode
    pkt[3] = 0x01 | (2 << 1); // ticksEnabled=true, autoReset=OnWithBeep (2)
    pkt[4] = 10; // ticksScale = 10
    pkt[5] = 1; // ticksLed
    pkt[6] = 1; // ticksBuzzer
    pkt[7] = 0; // ticksVibro
    pkt[8] = 80; // tickLength = 80 * 50 = 4000 us
    pkt[9] = 125; // tickFreq = 125 * 20 = 2500 Hz
    pkt[10] = 0b1011_0101; // alarm1: en=1,led=0,snd=1,vib=0; alarm2: en=1,led=1,snd=0,vib=1
    pkt[11] = 3; // 600 ch
    pkt[15] = 3; // BatterySaving
    pkt[16..18].copy_from_slice(&5u16.to_le_bytes()); // 50 ms
    pkt[18] = 2; // High (40-3500 keV)
    pkt[19..21].copy_from_slice(&250u16.to_le_bytes()); // 250 cps
    pkt[21..23].copy_from_slice(&125u16.to_le_bytes()); // 125 uR/h = 1.25 uSv/h
    pkt[23] = 16; // LowSens
    pkt[24] = 1; // ClicksSound
    pkt[25] = 2; // AlarmsToggle
    pkt[26] = 3; // RestartSpectrum
    pkt[27] = 0b11; // alarm1_ticks + alarm2_ticks
    pkt[28] = 45; // noiseFilterRange = 45

    let s = decode_settings_packet(&pkt).expect("valid 0x0A packet");
    assert!(s.ticks_enabled);
    assert_eq!(s.spectrum_auto_reset, SpectrumAutoReset::OnWithBeep);
    assert_eq!(s.ticks_scale, 10);
    assert!(s.ticks_led);
    assert!(s.ticks_buzzer);
    assert!(!s.ticks_vibro);
    assert_eq!(s.tick_length_50us, 80);
    assert_eq!(s.tick_freq_20hz, 125);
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

    assert_eq!(build_request_settings_packet(), [0x1B, 0x01]);
    assert_eq!(build_factory_reset_settings_packet(), [0x0F]);
    assert_eq!(build_bool_command(0x15, true), [0x15, 1]);
    assert_eq!(build_ticks_scale_packet(0), [0x16, 1]);
    assert_eq!(build_ticks_scale_packet(255), [0x16, 250]);
    assert_eq!(build_tick_tone_packet(100, 150), [0x19, 150, 100]);
    assert_eq!(build_led_flash_duration_packet(2), [0x32, 0x00, 0x02]);
    assert_eq!(build_alarm1_level_packet(5000), [0x13, 0x13, 0x88]);
    assert_eq!(build_alarm2_level_packet(20), [0x14, 0x00, 0x14]);
    assert_eq!(build_test_alarm_packet(1), [0x51]);
    assert_eq!(build_test_alarm_packet(2), [0x52]);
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
        AveragingLevel, BleMode, ButtonFunction, SpectrumAutoReset, SpectrumDetail,
        build_alarm1_level_packet, build_alarm2_level_packet, build_averaging_level_packet,
        build_ble_mode_packet, build_bool_command, build_button_function_packet,
        build_factory_reset_settings_packet, build_led_flash_duration_packet,
        build_noise_filter_packet, build_request_settings_packet, build_reset_dose_packet,
        build_spectrum_auto_reset_packet, build_spectrum_detail_packet, build_test_alarm_packet,
        build_ticks_scale_packet,
    };
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-settings"));
    let drv = from_link(mock.clone(), "RaySID-settings");

    // Push a 0x0A settings packet into the RX stream before reading settings.
    let mut pkt = vec![0u8; 33];
    pkt[0] = 32;
    pkt[1] = 0x0A;
    pkt[3] = 0x01; // ticks_enabled = true
    pkt[4] = 5; // ticks_scale = 5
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
    mock.push_incoming(pkt);
    drv.start_workers();

    let map = drv.read_settings().await.unwrap();
    assert_eq!(map.get("ticks_enabled"), Some(&SettingValue::Bool(true)));
    assert_eq!(map.get("ticks_scale"), Some(&SettingValue::Int(5)));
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
    drv.apply_setting("alarm1_enabled", SettingValue::Bool(true))
        .await
        .unwrap();
    drv.apply_setting("alarm1_cps", SettingValue::Int(500))
        .await
        .unwrap();
    drv.apply_setting("alarm2_usv_h", SettingValue::Float(1.5))
        .await
        .unwrap();
    drv.apply_setting("test_alarm1", SettingValue::Action)
        .await
        .unwrap();
    drv.apply_setting("test_alarm2", SettingValue::Action)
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
        build_tx2_packet(&build_bool_command(0x17, true)).unwrap(),
        build_tx2_packet(&build_alarm1_level_packet(500)).unwrap(),
        build_tx2_packet(&build_alarm2_level_packet(150)).unwrap(),
        build_tx2_packet(&build_test_alarm_packet(1)).unwrap(),
        build_tx2_packet(&build_test_alarm_packet(2)).unwrap(),
        build_tx2_packet(&build_ble_mode_packet(BleMode::BatterySaving)).unwrap(),
        build_tx2_packet(&build_button_function_packet(2, ButtonFunction::AlarmsToggle)).unwrap(),
        build_tx2_packet(&build_reset_dose_packet()).unwrap(),
        build_tx2_packet(&build_factory_reset_settings_packet()).unwrap(),
    ] {
        assert!(sent.contains(&expected), "missing expected TX2 command {expected:02X?}");
    }

    drv.stop_workers();
}
