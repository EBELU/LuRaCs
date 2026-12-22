use std::sync::Arc;
use std::time::Duration;

use super::from_link;
use super::protocol::{
    EnergyRange, build_ping_packet, build_reset_packet, build_spectrum_request, build_tx2_packet,
    checksum_decode, decode_cps_packet, decode_meta_packet, decode_spectrum_packet,
    decode_status_packet, verify_cps_checksum, verify_spectrum_checksum,
};
use crate::driver::DeviceDriver as _;
use crate::link::MockLink;

fn make_driver(mock: &Arc<MockLink>, name: &str) -> super::RaysidDriver {
    let cloned: Arc<MockLink> = Arc::clone(mock);
    let dyn_link: Arc<dyn crate::link::DeviceLink> = cloned;
    from_link(dyn_link, name)
}

fn put_byte(buf: &mut [u8], offset: usize, val: u8) {
    *buf.get_mut(offset).expect("byte write out of bounds") = val;
}

fn put_u16_le(buf: &mut [u8], offset: usize, val: u16) {
    buf.get_mut(offset..offset.saturating_add(2))
        .expect("u16_le write out of bounds")
        .copy_from_slice(&val.to_le_bytes());
}

fn append_frame_checksum(pkt: &mut Vec<u8>) {
    let total_len = pkt.len().saturating_add(3);
    assert!((4_usize..=256_usize).contains(&total_len));
    let len_byte = if total_len == 256 {
        0_u8
    } else {
        u8::try_from(total_len).expect("frame len fits u8")
    };
    put_byte(pkt, 0, len_byte);
    let chk = checksum_decode(pkt);
    pkt.push(u8::try_from(chk & 0xFF_u32).unwrap_or(0));
    pkt.push(u8::try_from((chk >> 8_u32) & 0xFF_u32).unwrap_or(0));
    pkt.push(u8::try_from((chk >> 16_u32) & 0xFF_u32).unwrap_or(0));
}

fn append_cps_checksum(pkt: &mut Vec<u8>) {
    append_frame_checksum(pkt);
}

fn append_spectrum_checksum(pkt: &mut Vec<u8>) {
    append_frame_checksum(pkt);
}

fn build_real_firmware_frame(
    pkt_type: u8,
    payload_after_type: &[u8],
    with_delimiter: bool,
) -> Vec<u8> {
    let total_len = 2_usize
        .saturating_add(payload_after_type.len())
        .saturating_add(3);
    assert!((4_usize..=256_usize).contains(&total_len));
    let mut frame = Vec::with_capacity(total_len.saturating_add(usize::from(with_delimiter)));
    let len_byte = if total_len == 256 {
        0_u8
    } else {
        u8::try_from(total_len).expect("frame len fits u8")
    };
    frame.push(len_byte);
    frame.push(pkt_type);
    frame.extend_from_slice(payload_after_type);
    let chk = checksum_decode(&frame);
    frame.push(u8::try_from(chk & 0xFF_u32).unwrap_or(0));
    frame.push(u8::try_from((chk >> 8_u32) & 0xFF_u32).unwrap_or(0));
    frame.push(u8::try_from((chk >> 16_u32) & 0xFF_u32).unwrap_or(0));
    if with_delimiter {
        frame.push(0x55);
    }
    frame
}

fn horner_poly(coeffs: &[f64], ch: f64) -> f64 {
    coeffs
        .iter()
        .fold(0.0_f64, |acc, &coeff| acc.mul_add(ch, coeff))
}

fn assert_strictly_monotonic_1800(coeffs: &[f64], label: &str) {
    assert!(
        coeffs.len() >= 2,
        "{label}: expected polynomial coefficients"
    );
    assert!(
        coeffs.iter().all(|coeff| coeff.is_finite()),
        "{label}: non-finite coefficient in {coeffs:?}"
    );
    let mut prev = horner_poly(coeffs, 0.0_f64);
    for ch in 1_i32..1800_i32 {
        let cur = horner_poly(coeffs, f64::from(ch));
        assert!(
            cur > prev,
            "{label}: non-monotonic at ch={ch} (prev={prev}, cur={cur})"
        );
        prev = cur;
    }
}

#[test]
fn decode_cps_and_spectrum_packets() {
    // CPS packet (0x17)
    // raw = 3000 => 3000 / 600.0 = 5.0 CPS
    // dose raw = 6600 => mult10=1, res=600 => 6000 / 600 = 10.0 => DR = 0.10
    let mut cps_pkt = vec![0_u8; 15];
    put_byte(&mut cps_pkt, 1, 0x17);
    put_byte(&mut cps_pkt, 2, 0); // CPS
    put_u16_le(&mut cps_pkt, 3, 3000);
    put_byte(&mut cps_pkt, 5, 1); // Dose
    put_u16_le(&mut cps_pkt, 6, 6600);
    append_cps_checksum(&mut cps_pkt);

    assert!(verify_cps_checksum(&cps_pkt));
    let cps = decode_cps_packet(&cps_pkt).unwrap();
    assert!((cps.cps - 5.0_f64).abs() < 1e-6_f64);
    assert!((cps.dose_rate - 0.1_f64).abs() < 1e-6_f64);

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
    assert_eq!(chunk.values, vec![100.0_f64, 102.0_f64, 101.0_f64]);
}

#[test]
fn decode_status_and_meta() {
    use std::sync::Mutex;

    use crate::device_wrapper_base::{WrappedRealTimePackage, WrappedStatusPackage};

    // Status packet (0x02), 14+ bytes
    let mut status_pkt = vec![13, 0x02];
    status_pkt.extend_from_slice(&1235_u16.to_le_bytes());
    status_pkt.extend_from_slice(&880_u16.to_le_bytes());
    status_pkt.push(0x01); // charging
    status_pkt.extend_from_slice(&0_u16.to_le_bytes());
    status_pkt.extend_from_slice(&0_u16.to_le_bytes());
    status_pkt.push(0x01); // temp_ok
    status_pkt.extend_from_slice(&0_u16.to_le_bytes()); // uart_errors = 0

    let st = decode_status_packet(&status_pkt).unwrap();
    assert_eq!(st.battery, 88);
    assert!((st.temperature - 23.5_f64).abs() < 1e-4_f64);
    assert!(st.charging);
    assert_eq!(st.uart_errors, 0);

    // Meta packet (0x01), 17 bytes
    let mut meta_pkt = vec![16, 0x01];
    meta_pkt.extend_from_slice(&5000_u32.to_le_bytes()); // counts
    meta_pkt.extend_from_slice(&120_u32.to_le_bytes()); // uptime = 120 / 12 = 10.0 s
    meta_pkt.extend_from_slice(&42_u32.to_le_bytes());
    meta_pkt.extend_from_slice(&[1, 0, 0]);
    let meta = decode_meta_packet(&meta_pkt).unwrap();
    assert_eq!(meta.counts, 5000);
    assert!((meta.uptime_secs - 10.0_f64).abs() < 1e-6_f64);

    // Also verify `process_rx_buffer` direct stream dispatching on checksummed status frame
    let mut rx_buf = Vec::new();
    let mut status_body = Vec::new();
    status_body.extend_from_slice(&1235_u16.to_le_bytes());
    status_body.extend_from_slice(&880_u16.to_le_bytes());
    status_body.push(0x01);
    status_body.extend_from_slice(&[0_u8; 7]);
    rx_buf.extend_from_slice(&build_real_firmware_frame(0x02, &status_body, false));
    let rt_cache = Mutex::new(WrappedRealTimePackage::default());
    let status_cache = Mutex::new(WrappedStatusPackage::default());
    let spec_acc = Mutex::new(super::protocol::SpectrumAccumulator::new());
    super::driver::process_rx_buffer(&mut rx_buf, &rt_cache, &status_cache, &spec_acc);
    assert!(
        rx_buf.is_empty(),
        "process_rx_buffer should consume complete status frame"
    );
    assert_eq!(status_cache.lock().unwrap().battery, Some(88));
}

#[tokio::test]
async fn raysid_accepts_zero_cps_and_dose_rate() {
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-zero"));
    let driver = make_driver(&mock, "RaySID-zero");

    // First send nonzero CPS (5.0), then zero CPS (0.0)
    let mut nonzero = vec![0_u8; 15];
    put_byte(&mut nonzero, 1, 0x17);
    put_byte(&mut nonzero, 2, 0);
    put_u16_le(&mut nonzero, 3, 3000); // 5.0 CPS
    put_byte(&mut nonzero, 5, 1);
    put_u16_le(&mut nonzero, 6, 6600); // 0.1 DR
    append_cps_checksum(&mut nonzero);

    let mut zero = vec![0_u8; 15];
    put_byte(&mut zero, 1, 0x17);
    put_byte(&mut zero, 2, 0);
    put_u16_le(&mut zero, 3, 0); // 0.0 CPS
    put_byte(&mut zero, 5, 1);
    put_u16_le(&mut zero, 6, 0); // 0.0 DR
    append_cps_checksum(&mut zero);

    mock.push_incoming(nonzero);
    driver.start_workers();

    let mut saw_nonzero = false;
    for _ in 0_i32..30_i32 {
        if (driver.read_realtime().await.unwrap().cps - 5.0_f64).abs() < 1e-6_f64 {
            saw_nonzero = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(saw_nonzero);

    mock.push_incoming(zero);
    let mut saw_zero = false;
    for _ in 0_i32..30_i32 {
        let rt = driver.read_realtime().await.unwrap();
        if (rt.cps - 0.0_f64).abs() < f64::EPSILON && (rt.dr - 0.0_f64).abs() < f64::EPSILON {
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
fn raysid_decode_spectrum_clamps_negative_and_excludes_checksum() {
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
        (-5_i8).cast_unsigned(),
    ];
    append_spectrum_checksum(&mut pkt);
    assert!(verify_spectrum_checksum(&pkt));

    let chunk = decode_spectrum_packet(&pkt).unwrap();
    assert_eq!(chunk.values, vec![2.0_f64, 0.0_f64]);
}

#[test]
fn raysid_decode_spectrum_packet_variants_and_errors() {
    use super::protocol::{NUM_CHANNELS, SpectrumAccumulator};
    let acc = SpectrumAccumulator::default();
    assert_eq!(acc.spectrum.len(), NUM_CHANNELS);

    // Too short / invalid type / out-of-range start_ch
    assert!(decode_spectrum_packet(&[1, 0x30, 0]).is_none());
    assert!(decode_spectrum_packet(&[6, 0xFF, 0, 0, 1, 0, 0]).is_none());
    assert!(decode_spectrum_packet(&[6, 0x30, 0xFF, 0x1F, 1, 0, 0]).is_none());

    // point_type=1 (8-bit), point_type=2 (12-bit), point_type=3 (16-bit), header=0 (24-bit)
    // Pad trailing 3 checksum bytes (loop stops at `pkt.len().saturating_sub(3)`)
    let mut pkt = vec![0_u8, 0x31, 0x00, 0x00, 10, 0, 0];
    pkt.push((1_u8 << 6_u8) | 1_u8); // type 1, 1 val
    pkt.push(0xFE); // -2
    pkt.push((2_u8 << 6_u8) | 2_u8); // type 2, 2 vals
    pkt.extend_from_slice(&[0x00, 0x1F, 0xFF]); // +1, -1
    pkt.push((3_u8 << 6_u8) | 1_u8); // type 3, 1 val
    pkt.extend_from_slice(&(-300_i16).to_le_bytes());
    pkt.push(0x00); // type 4 (24-bit), 1 val
    pkt.extend_from_slice(&[0xFF, 0xFF, 0xFE]); // -2
    append_frame_checksum(&mut pkt);
    let decoded = decode_spectrum_packet(&pkt).unwrap();
    assert!(
        !decoded.values.is_empty(),
        "decoded spectrum values should be non-empty"
    );

    // 0x32 (div 9)
    let mut pkt9 = vec![0, 0x32, 0x00, 0x00, 9, 0, 0];
    append_frame_checksum(&mut pkt9);
    let div9 = decode_spectrum_packet(&pkt9).unwrap();
    assert_eq!(div9.values.len(), 9);
}

#[tokio::test]
async fn raysid_driver_active_tab_and_keepalive_packets() {
    let link = Arc::new(MockLink::ble_mock("BLE:RaySID-extra"));
    let drv = make_driver(&link, "RaySID-extra");

    drv.set_active_tab(2).await.unwrap();
    let sent = link.sent_packets();
    assert!(
        !sent.is_empty(),
        "expected set_active_tab to transmit packet"
    );

    drv.start_workers();

    // Keepalive/ack (0x03, 0x06), misaligned/unknown garbage bytes (0x00, 0xFF),
    // followed by a valid checksummed status packet (0x02) that must be parsed.
    link.push_incoming(build_real_firmware_frame(
        0x03,
        &[0x01, 0x02, 0x03, 0x04],
        true,
    ));
    link.push_incoming(build_real_firmware_frame(0x06, &[0_u8; 10], true));
    link.push_incoming(vec![0x00, 0xFF, 0xAB, 0xCD]);

    let mut status_pkt = vec![0, 0x02];
    status_pkt.extend_from_slice(&1215_u16.to_le_bytes()); // 21.5 C
    status_pkt.extend_from_slice(&770_u16.to_le_bytes()); // 77.0% battery
    status_pkt.push(0x01); // charging
    status_pkt.extend_from_slice(&[0_u8; 7]);
    append_frame_checksum(&mut status_pkt);
    link.push_incoming(status_pkt);

    let mut parsed = false;
    for _ in 0_i32..30_i32 {
        let st = drv.read_status().await.unwrap();
        if st.battery == Some(77) {
            assert!((st.temperature - 21.5_f64).abs() < 1e-4_f64);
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
async fn raysid_driver_info_link_and_controls() {
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-2"));
    let driver = make_driver(&mock, "RaySID-2");
    assert_eq!(driver.link().address_name(), "BLE:RaySID-2");
    assert_eq!(driver.info().model, "RaySID");
    driver.start_acquisition().await.unwrap();
    driver.reset_spectrum().await.unwrap();
    assert!(
        !mock.sent_packets().is_empty(),
        "reset_spectrum should send command packet"
    );
}

#[tokio::test]
async fn raysid_driver_stream_integration() {
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-test"));
    let driver = make_driver(&mock, "RaySID-test");

    // Queue status, meta, CPS, and spectrum packets
    let mut status_pkt = vec![0, 0x02];
    status_pkt.extend_from_slice(&1250_u16.to_le_bytes()); // 25.0 C
    status_pkt.extend_from_slice(&950_u16.to_le_bytes());
    status_pkt.push(0x00);
    status_pkt.extend_from_slice(&[0_u8; 7]);
    append_frame_checksum(&mut status_pkt);

    let mut meta_pkt = vec![0, 0x01];
    meta_pkt.extend_from_slice(&1000_u32.to_le_bytes());
    meta_pkt.extend_from_slice(&360_u32.to_le_bytes()); // 30.0 s
    meta_pkt.extend_from_slice(&0_u32.to_le_bytes());
    meta_pkt.extend_from_slice(&[0, 0, 0]);
    append_frame_checksum(&mut meta_pkt);

    let mut cps_pkt = vec![0_u8; 15];
    put_byte(&mut cps_pkt, 1, 0x17);
    put_byte(&mut cps_pkt, 2, 0);
    put_u16_le(&mut cps_pkt, 3, 4800); // 8.0 CPS
    put_byte(&mut cps_pkt, 5, 1);
    put_u16_le(&mut cps_pkt, 6, 6600); // 0.1 DR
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
    for _ in 0_i32..20_i32 {
        let rt = driver.read_realtime().await.unwrap();
        if (rt.cps - 8.0_f64).abs() < 1e-6_f64 {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(ready, "expected RaySID rx_task to decode CPS packet");

    let status = driver.read_status().await.unwrap();
    assert_eq!(status.battery, Some(95));
    assert!((status.temperature - 25.0_f64).abs() < 1e-4_f64);

    let spec = driver.read_spectrum().await.unwrap();
    assert!((spec.live_time - 30.0_f64).abs() < 1e-6_f64);
    assert!((*spec.y_axis.get(5).expect("ch 5") - 50.0_f64).abs() < 1e-6_f64);
    assert!((*spec.y_axis.get(6).expect("ch 6") - 60.0_f64).abs() < 1e-6_f64);

    driver.stop_acquisition().await.unwrap();
}

#[tokio::test]
async fn raysid_rx_task_disconnect_propagates_link_error() {
    use crate::driver::DeviceError;
    use crate::link::{DeviceLink as _, LinkError};
    use crate::runner::CancelToken;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-drop"));
    let driver = make_driver(&mock, "RaySID-drop");
    driver.start_workers();

    mock.set_fail_next_recv(Some(LinkError::Disconnected("ble link dropped".into())));

    let mut saw_err = false;
    for _ in 0_i32..30_i32 {
        let res = driver.read_realtime().await;
        if matches!(res, Err(DeviceError::Link(LinkError::Disconnected(_)))) {
            saw_err = true;
            break;
        }
        assert!(res.is_ok(), "unexpected error: {res:?}");
        tokio::time::sleep(Duration::from_millis(15)).await;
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
    let _rt = driver.read_realtime().await.unwrap();
    driver.stop_workers();
}

#[tokio::test]
async fn raysid_settings_and_reset_preserve_energy_range() {
    use crate::device_wrapper_base::SettingValue;
    use crate::driver::DeviceError;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-settings"));
    let driver = make_driver(&mock, "RaySID-settings");

    // Default is Mid
    let s0 = driver.read_settings().await.unwrap();
    assert_eq!(
        s0.get("energy_range"),
        Some(&SettingValue::Choice("Mid (30-2000 keV)".to_owned()))
    );

    // Unknown choice string must be rejected
    assert!(matches!(
        driver
            .apply_setting(
                "energy_range",
                SettingValue::Choice("Ultra (9999 keV)".to_owned())
            )
            .await,
        Err(DeviceError::Protocol(_))
    ));

    // Apply High range
    driver
        .apply_setting(
            "energy_range",
            SettingValue::Choice("High (45-3500 keV)".to_owned()),
        )
        .await
        .unwrap();
    let s1 = driver.read_settings().await.unwrap();
    assert_eq!(
        s1.get("energy_range"),
        Some(&SettingValue::Choice("High (45-3500 keV)".to_owned()))
    );

    // reset_spectrum must preserve High (0x10, 0x02), not reset to Mid (0x10, 0x04)
    driver.reset_spectrum().await.unwrap();
    let sent = mock.sent_packets();
    let expected_high_reset = build_tx2_packet(&build_reset_packet(EnergyRange::High)).unwrap();
    assert_eq!(sent.last().unwrap(), &expected_high_reset);

    let s2 = driver.read_settings().await.unwrap();
    assert_eq!(
        s2.get("energy_range"),
        Some(&SettingValue::Choice("High (45-3500 keV)".to_owned()))
    );
}

#[test]
fn raysid_spectrum_accumulator_insert_oob_does_not_panic() {
    use super::protocol::{DecodedSpectrumChunk, NUM_CHANNELS, SpectrumAccumulator};

    let mut acc = SpectrumAccumulator::new();
    let oob_chunk = DecodedSpectrumChunk {
        start_ch: NUM_CHANNELS.saturating_add(10),
        end_ch: NUM_CHANNELS.saturating_add(15),
        values: vec![1.0_f64, 2.0_f64, 3.0_f64],
    };
    acc.insert(&oob_chunk);
    assert_eq!(acc.spectrum.len(), NUM_CHANNELS);
    assert!(acc.spectrum.iter().all(|&val| val == 0.0_f64));
}

#[test]
fn raysid_stale_worker_generation_does_not_overwrite_stream_error() {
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
fn raysid_verify_cps_checksum_non_multiple_of_three_lengths() {
    // Test packet lengths where (len - 3) % 3 != 0, including delimited (+ 0x55) frames
    for raw_len in [15_usize, 19, 39] {
        // append_cps_checksum appends 3 checksum bytes -> 18, 22, 42 bytes
        let mut pkt = vec![0_u8; raw_len];
        put_byte(&mut pkt, 1, 0x17);
        put_byte(&mut pkt, 2, 0); // CPS
        put_u16_le(&mut pkt, 3, 3000);
        put_byte(&mut pkt, 5, 1); // Dose
        put_u16_le(&mut pkt, 6, 6600);
        put_byte(&mut pkt, raw_len.saturating_sub(1), 0xAB);
        append_cps_checksum(&mut pkt);
        assert_eq!(pkt.len(), raw_len.saturating_add(3));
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
fn tx2_encoding() {
    let ping = build_ping_packet(1, 1_700_000_000);
    assert_eq!(ping.first().copied(), Some(0x12));
    assert_eq!(ping.get(1).copied(), Some(1));

    let tx2 = build_tx2_packet(&ping).unwrap();
    assert_eq!(tx2.first().copied(), Some(0xFF));
    assert_eq!(tx2.get(2).copied(), Some(0xEE));
    assert_eq!(usize::from(*tx2.last().unwrap()), tx2.len());

    // Payload exceeding MAX_TX2_PAYLOAD_LEN (247) must be rejected
    let _ok_tx2 = build_tx2_packet(&[0_u8; 247]).unwrap();
    let _err_tx2 = build_tx2_packet(&[0_u8; 248]).unwrap_err();

    let req = build_spectrum_request(0, 1799);
    assert_eq!(req, vec![0x3E, 0x00, 0x00, 0x07, 0x08]);

    assert_eq!(build_reset_packet(EnergyRange::Mid), [0x10, 4]);
}

#[tokio::test]
async fn raysid_overload_uart_errors_checksum_min_len_and_reconnect_range() {
    // 1. Radiation overload packet (data[14] > 1) MUST surface overloaded high reading instead of returning None!
    let mut overload_pkt = vec![0_u8; 15];
    put_byte(&mut overload_pkt, 1, 0x17);
    put_byte(&mut overload_pkt, 2, 0); // CPS
    put_u16_le(&mut overload_pkt, 3, 0); // firmware zeroed mantissa during overload
    put_byte(&mut overload_pkt, 5, 1); // Dose
    put_u16_le(&mut overload_pkt, 6, 0);
    put_byte(&mut overload_pkt, 14, 2); // OVERLOAD FLAG
    append_cps_checksum(&mut overload_pkt);

    let decoded_ov = decode_cps_packet(&overload_pkt).expect("overload packet must NOT be dropped");
    assert!(decoded_ov.overloaded);
    assert!(decoded_ov.cps >= 100_000.0_f64);
    assert!(decoded_ov.dose_rate >= 10_000.0_f64);

    // 2. Short spectrum packet (< 10 bytes) must be rejected by verify_spectrum_checksum
    assert!(!verify_spectrum_checksum(&[5, 0x30, 0, 0, 0, 0]));
    assert!(!verify_spectrum_checksum(&[8, 0x30, 0, 0, 0, 0, 0, 0, 0]));

    // 3. Non-zero uart_errors in status packet must NOT freeze battery/temperature updates,
    //    and non-default EnergyRange must be re-sent on on_reconnect()
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-harden"));
    let drv = make_driver(&mock, "RaySID-harden");

    drv.set_energy_range(EnergyRange::High).await.unwrap();

    let mut status_with_uart_err = vec![0, 0x02];
    status_with_uart_err.extend_from_slice(&1260_u16.to_le_bytes()); // 26.0 C
    status_with_uart_err.extend_from_slice(&640_u16.to_le_bytes()); // 64.0% battery
    status_with_uart_err.push(0x01); // charging
    status_with_uart_err.extend_from_slice(&0_u16.to_le_bytes());
    status_with_uart_err.extend_from_slice(&0_u16.to_le_bytes());
    status_with_uart_err.push(0x01);
    status_with_uart_err.extend_from_slice(&3_u16.to_le_bytes()); // uart_errors = 3 (> 0!)
    append_frame_checksum(&mut status_with_uart_err);

    mock.push_incoming(status_with_uart_err);
    mock.push_incoming(overload_pkt);

    let sent_before_reconnect = mock.sent_packets().len();
    drv.on_reconnect().await.unwrap();

    let expected_high_range = build_tx2_packet(&super::protocol::build_energy_range_packet(
        EnergyRange::High,
    ))
    .unwrap();
    let sent_after_reconnect = mock.sent_packets();
    assert!(
        sent_after_reconnect
            .get(sent_before_reconnect..)
            .is_some_and(|slice| slice.iter().any(|pkt| pkt == &expected_high_range)),
        "on_reconnect must restore non-default High energy range"
    );

    let mut saw_updates = false;
    for _ in 0_i32..30_i32 {
        let st = drv.read_status().await.unwrap();
        let rt = drv.read_realtime().await.unwrap();
        if st.battery == Some(64) && rt.cps >= 100_000.0_f64 {
            assert!((st.temperature - 26.0_f64).abs() < 1e-4_f64);
            assert!((rt.dead_time - 100.0_f64).abs() < 1e-4_f64);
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

fn assert_decoded_0x0a_ticks_and_alarms(decoded: &super::protocol::DecodedSettings) {
    use super::protocol::{AlarmConfig, AlarmFlags, SpectrumAutoReset, TickConfig, TickSoundType};

    assert_eq!(decoded.spectrum_auto_reset, SpectrumAutoReset::OnWithBeep);
    assert_eq!(
        decoded.ticks,
        TickConfig {
            buzzer: true,
            enabled: true,
            led: true,
            scale: 10,
            sound_type: TickSoundType::Type7,
        }
    );
    assert_eq!(
        decoded.alarm1,
        AlarmConfig {
            enabled: true,
            flags: AlarmFlags::from_bits(AlarmFlags::SOUND | AlarmFlags::TICKS),
            threshold: 250,
        }
    );
    assert_eq!(
        decoded.alarm2,
        AlarmConfig {
            enabled: true,
            flags: AlarmFlags::from_bits(AlarmFlags::LED | AlarmFlags::VIBRO | AlarmFlags::TICKS),
            threshold: 125,
        }
    );
}

fn assert_decoded_0x0a_modes_and_buttons(decoded: &super::protocol::DecodedSettings) {
    use super::protocol::{AveragingLevel, BleMode, ButtonFunction, SpectrumDetail};

    assert_eq!(decoded.spectrum_detail, SpectrumDetail::Medium600);
    assert_eq!(decoded.ble_mode, BleMode::BatterySaving);
    assert_eq!(decoded.led_flash_10ms, 5);
    assert_eq!(decoded.energy_range, EnergyRange::High);
    assert_eq!(decoded.alarm1.threshold, 250);
    assert_eq!(decoded.alarm2.threshold, 125);
    assert_eq!(decoded.averaging_level, AveragingLevel::LowSens);
    assert_eq!(decoded.button_single, ButtonFunction::ClicksSound);
    assert_eq!(decoded.button_double, ButtonFunction::AlarmsToggle);
    assert_eq!(decoded.button_triple, ButtonFunction::RestartSpectrum);
    assert_eq!(decoded.noise_filter_range, 45);
}

fn assert_raysid_rate_and_tick_builders() {
    use super::protocol::{
        TickSoundType, build_alarm1_level_packet, build_alarm2_level_packet, build_bool_command,
        build_energy_range_packet, build_factory_reset_settings_packet,
        build_led_flash_duration_packet, build_request_settings_packet, build_reset_dose_packet,
        build_tick_sound_type_packet, build_ticks_scale_packet,
    };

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
    assert_eq!(build_reset_dose_packet(), [0x41]);
}

fn assert_raysid_mode_and_button_builders() {
    use super::protocol::{
        AveragingLevel, BleMode, ButtonFunction, SpectrumAutoReset, SpectrumDetail,
        build_averaging_level_packet, build_ble_mode_packet, build_button_function_packet,
        build_noise_filter_packet, build_spectrum_auto_reset_packet, build_spectrum_detail_packet,
    };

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
}

#[test]
fn decode_settings_packet_0x0a_and_command_builders() {
    use super::protocol::decode_settings_packet;

    let mut pkt = vec![0_u8; 29];
    put_byte(&mut pkt, 1, 0x0A);
    put_byte(&mut pkt, 2, 3); // spectrum mode
    put_byte(&mut pkt, 3, 0x01 | (2_u8 << 1_u8)); // ticksEnabled=true, autoReset=OnWithBeep (2)
    put_byte(&mut pkt, 4, 10); // ticksScale = 10
    put_byte(&mut pkt, 5, 1); // ticksLed
    put_byte(&mut pkt, 6, 1); // ticksBuzzer
    put_u16_le(&mut pkt, 8, 12); // Type 7 (12)
    put_byte(&mut pkt, 10, 0b1011_0101); // alarm1: en=1,led=0,snd=1,vib=0; alarm2: en=1,led=1,snd=0,vib=1
    put_byte(&mut pkt, 11, 3); // 600 ch
    put_byte(&mut pkt, 15, 3); // BatterySaving
    put_u16_le(&mut pkt, 16, 5); // 50 ms
    put_byte(&mut pkt, 18, 2); // High (45-3500 keV)
    put_u16_le(&mut pkt, 19, 250); // 250 cps
    put_u16_le(&mut pkt, 21, 125); // 125 uR/h = 1.25 uSv/h
    put_byte(&mut pkt, 23, 16); // LowSens
    put_byte(&mut pkt, 24, 1); // ClicksSound
    put_byte(&mut pkt, 25, 2); // AlarmsToggle
    put_byte(&mut pkt, 26, 3); // RestartSpectrum
    put_byte(&mut pkt, 27, 0b11); // alarm1_ticks + alarm2_ticks
    put_byte(&mut pkt, 28, 45); // noiseFilterRange = 45
    append_frame_checksum(&mut pkt);

    let decoded = decode_settings_packet(&pkt).expect("valid checksummed 0x0A packet");
    assert_decoded_0x0a_ticks_and_alarms(&decoded);
    assert_decoded_0x0a_modes_and_buttons(&decoded);

    // Corrupted checksum must be rejected
    let mut bad = pkt.clone();
    *bad.last_mut().unwrap() ^= 0x01;
    assert!(decode_settings_packet(&bad).is_none());

    assert_raysid_rate_and_tick_builders();
    assert_raysid_mode_and_button_builders();
}

async fn apply_representative_raysid_controls(drv: &super::RaysidDriver) {
    use super::protocol::{
        AveragingLevel, BleMode, ButtonFunction, SpectrumAutoReset, SpectrumDetail, TickSoundType,
    };
    use crate::device_wrapper_base::SettingValue;

    drv.apply_setting(
        "averaging_level",
        SettingValue::Choice(AveragingLevel::LowSens.as_setting_str().to_owned()),
    )
    .await
    .unwrap();
    drv.apply_setting(
        "spectrum_detail",
        SettingValue::Choice(SpectrumDetail::Coarse200.as_setting_str().to_owned()),
    )
    .await
    .unwrap();
    drv.apply_setting(
        "spectrum_auto_reset",
        SettingValue::Choice(SpectrumAutoReset::On.as_setting_str().to_owned()),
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
        SettingValue::Choice(TickSoundType::Type8.as_setting_str().to_owned()),
    )
    .await
    .unwrap();
    drv.apply_setting("alarm1_enabled", SettingValue::Bool(true))
        .await
        .unwrap();
    drv.apply_setting("alarm1_cps", SettingValue::Int(500))
        .await
        .unwrap();
    drv.apply_setting("alarm2_usv_h", SettingValue::Float(1.5_f64))
        .await
        .unwrap();
    drv.apply_setting(
        "ble_mode",
        SettingValue::Choice(BleMode::BatterySaving.as_setting_str().to_owned()),
    )
    .await
    .unwrap();
    drv.apply_setting(
        "button_double",
        SettingValue::Choice(ButtonFunction::AlarmsToggle.as_setting_str().to_owned()),
    )
    .await
    .unwrap();
    drv.apply_setting("reset_dose", SettingValue::Action)
        .await
        .unwrap();
    drv.apply_setting("factory_reset_settings", SettingValue::Action)
        .await
        .unwrap();
}

fn assert_representative_raysid_tx2_commands(sent: &[Vec<u8>]) {
    use super::protocol::{
        AveragingLevel, BleMode, ButtonFunction, SpectrumAutoReset, SpectrumDetail, TickSoundType,
        build_alarm1_level_packet, build_alarm2_level_packet, build_averaging_level_packet,
        build_ble_mode_packet, build_bool_command, build_button_function_packet,
        build_factory_reset_settings_packet, build_led_flash_duration_packet,
        build_noise_filter_packet, build_reset_dose_packet, build_spectrum_auto_reset_packet,
        build_spectrum_detail_packet, build_tick_sound_type_packet, build_ticks_scale_packet,
    };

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
}

#[tokio::test]
async fn raysid_settings_sync_and_apply_all_controls() {
    use super::protocol::{BleMode, ButtonFunction, build_request_settings_packet};
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-settings"));
    let drv = make_driver(&mock, "RaySID-settings");

    // Push a checksummed 0x0A settings packet into the RX stream before reading settings.
    let mut pkt = vec![0_u8; 29];
    put_byte(&mut pkt, 1, 0x0A);
    put_byte(&mut pkt, 3, 0x01); // ticks_enabled = true
    put_byte(&mut pkt, 4, 5); // ticks_scale = 5
    put_u16_le(&mut pkt, 8, 5); // Type 5
    put_byte(&mut pkt, 10, 0b0001_0001); // alarm1 + alarm2 enabled
    put_byte(&mut pkt, 11, 1); // Full1800
    put_byte(&mut pkt, 15, 1); // Fast
    put_u16_le(&mut pkt, 16, 10); // 100 ms
    put_byte(&mut pkt, 18, 8); // Low
    put_u16_le(&mut pkt, 19, 100); // 100 cps
    put_u16_le(&mut pkt, 21, 200); // 2.00 uSv/h
    put_byte(&mut pkt, 23, 1); // HighSens
    put_byte(&mut pkt, 24, 3); // RestartSpectrum
    put_byte(&mut pkt, 28, 60); // noise filter
    append_frame_checksum(&mut pkt);
    mock.push_incoming(pkt);
    drv.start_workers();

    let map = drv.read_settings().await.unwrap();
    assert_eq!(map.get("ticks_enabled"), Some(&SettingValue::Bool(true)));
    assert_eq!(map.get("ticks_scale"), Some(&SettingValue::Int(5)));
    assert_eq!(
        map.get("tick_sound_type"),
        Some(&SettingValue::Choice("Type 5".to_owned()))
    );
    assert_eq!(map.get("alarm1_cps"), Some(&SettingValue::Int(100)));
    assert_eq!(map.get("alarm2_usv_h"), Some(&SettingValue::Float(2.0_f64)));
    assert_eq!(map.get("led_flash_ms"), Some(&SettingValue::Int(100)));
    assert_eq!(map.get("noise_filter_range"), Some(&SettingValue::Int(60)));
    assert_eq!(
        map.get("energy_range"),
        Some(&SettingValue::Choice(
            EnergyRange::Low.as_setting_str().to_owned()
        ))
    );
    assert_eq!(
        map.get("ble_mode"),
        Some(&SettingValue::Choice(
            BleMode::Fast.as_setting_str().to_owned()
        ))
    );
    assert_eq!(
        map.get("button_single"),
        Some(&SettingValue::Choice(
            ButtonFunction::RestartSpectrum.as_setting_str().to_owned()
        ))
    );

    let sent_before = mock.sent_packets().len();
    assert!(
        mock.sent_packets()
            .contains(&build_tx2_packet(&build_request_settings_packet()).unwrap()),
        "read_settings must send 1B 01 settings request"
    );

    apply_representative_raysid_controls(&drv).await;
    let all_sent = mock.sent_packets();
    let sent = all_sent.get(sent_before..).expect("sent_before slice");
    assert_representative_raysid_tx2_commands(sent);

    drv.stop_workers();
}

fn build_delimited_ble_stream_fixture() -> Vec<u8> {
    // 1. Valid 32-byte 0x0A settings packet (+ 0x55 delimiter) with all alarm enables OFF
    let mut settings_body = vec![0_u8; 27]; // bytes [2..=28] -> 2 + 27 + 3 = 32 bytes
    put_byte(&mut settings_body, 0, 3); // data[2]: mode
    put_byte(&mut settings_body, 1, 0x01); // data[3]: ticks_enabled = true, auto_reset = Off
    put_byte(&mut settings_body, 2, 20); // data[4]: ticks_scale = 20
    put_byte(&mut settings_body, 3, 1); // data[5]: ticks_led = true
    put_byte(&mut settings_body, 4, 0); // data[6]: ticks_buzzer = false
    put_u16_le(&mut settings_body, 6, 11); // data[8..10]: Type 6 (11)
    put_byte(&mut settings_body, 8, 0x00); // data[10]: ALL alarm checkboxes OFF
    put_byte(&mut settings_body, 9, 1); // data[11]: Full1800
    put_byte(&mut settings_body, 13, 2); // data[15]: BleMode::Medium
    put_u16_le(&mut settings_body, 14, 2); // data[16..18]: 20 ms
    put_byte(&mut settings_body, 16, 4); // data[18]: Mid
    put_u16_le(&mut settings_body, 17, 50); // data[19..21]: 50 cps
    put_u16_le(&mut settings_body, 19, 50); // data[21..23]: 0.50 uSv/h
    put_byte(&mut settings_body, 21, 4); // data[23]: Medium
    put_byte(&mut settings_body, 25, 0); // data[27]: alarm ticks OFF
    put_byte(&mut settings_body, 26, 30); // data[28]: noise filter = 30
    let valid_0x0a = build_real_firmware_frame(0x0A, &settings_body, true);

    // 2. Real-firmware 0x1F (31) TX command ACK packet (+ 0x55 delimiter)
    let ack_0x1f = build_real_firmware_frame(0x1F, &[0x01], true);

    // 3. Corrupted / misaligned 0x0A bytes (bad checksum) with 0xFF trying to turn ALL checkboxes ON
    let mut bogus_0x0a = vec![0xFF_u8; 33];
    put_byte(&mut bogus_0x0a, 0, 32);
    put_byte(&mut bogus_0x0a, 1, 0x0A);
    put_byte(&mut bogus_0x0a, 32, 0x55);

    // 4. Delimited 0x30 spectrum chunk (+ trailing 0x00 pad byte before 3-byte checksum + 0x55 delimiter)
    let spec_0x30 = build_real_firmware_frame(0x30, &[4, 0, 25, 0, 0, 0x41, 5, 0x00], true);

    // 5. Delimited 18-byte 0x17 CPS packet (+ 0x55 delimiter)
    let mut cps_body = vec![0_u8; 13];
    put_byte(&mut cps_body, 0, 0);
    put_u16_le(&mut cps_body, 1, 6600); // 10.0 CPS
    put_byte(&mut cps_body, 3, 1);
    put_u16_le(&mut cps_body, 4, 6600); // 0.10 uSv/h
    put_byte(&mut cps_body, 12, 0); // no overload
    let cps_0x17 = build_real_firmware_frame(0x17, &cps_body, true);

    let mut wire_stream = Vec::new();
    wire_stream.extend_from_slice(&valid_0x0a);
    wire_stream.extend_from_slice(&ack_0x1f);
    wire_stream.extend_from_slice(&bogus_0x0a);
    wire_stream.extend_from_slice(&spec_0x30);
    wire_stream.extend_from_slice(&cps_0x17);
    wire_stream
}

#[tokio::test]
async fn raysid_delimited_ble_stream_acks_and_corrupt_0x0a_never_flip_settings() {
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-framing"));
    let drv = make_driver(&mock, "RaySID-framing");
    let wire_stream = build_delimited_ble_stream_fixture();

    // Fragment into 20-byte BLE ATT notifications
    for chunk in wire_stream.chunks(20) {
        mock.push_incoming(chunk.to_vec());
    }

    drv.start_workers();

    let mut got_cps = false;
    for _ in 0_i32..40_i32 {
        let rt = drv.read_realtime().await.unwrap();
        if (rt.cps - 10.0_f64).abs() < 1e-6_f64 {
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
        (*spec.y_axis.get(4).expect("ch 4") - 25.0_f64).abs() < 1e-6_f64,
        "delimited 0x30 ch4 must decode"
    );
    assert!(
        (*spec.y_axis.get(5).expect("ch 5") - 30.0_f64).abs() < 1e-6_f64,
        "delimited 0x30 ch5 must decode"
    );

    // Bogus 0x0A with bad checksum must NOT have turned all alarm checkboxes ON!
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
        Some(&SettingValue::Choice("Type 6".to_owned()))
    );

    drv.stop_workers();
}

#[tokio::test]
async fn raysid_initial_read_settings_waits_for_ble_reply_and_post_apply_skips_1b01_race() {
    use super::protocol::build_request_settings_packet;
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-race"));
    let drv = make_driver(&mock, "RaySID-race");
    drv.start_workers();

    // Simulate realistic 260 ms BLE round-trip (> old 150 ms timeout) for initial 0x0A response
    let mock_delayed = Arc::clone(&mock);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(260)).await;
        let mut settings_body = vec![0_u8; 27];
        put_byte(&mut settings_body, 0, 3);
        put_byte(&mut settings_body, 1, 0x01); // ticks_enabled = true
        put_byte(&mut settings_body, 2, 50); // ticks_scale = 50
        put_byte(&mut settings_body, 3, 1); // ticks_led = true
        put_byte(&mut settings_body, 4, 1); // ticks_buzzer = true
        put_u16_le(&mut settings_body, 6, 4); // Type 4
        put_byte(&mut settings_body, 8, 0b1111_1111); // all alarms ON on hardware
        put_byte(&mut settings_body, 13, 2);
        put_u16_le(&mut settings_body, 14, 2);
        put_byte(&mut settings_body, 16, 4);
        put_byte(&mut settings_body, 21, 4);
        put_byte(&mut settings_body, 26, 30);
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
    let all_sent = mock.sent_packets();
    let sent_during_toggle = all_sent
        .get(sent_before_toggle..)
        .expect("sent_during_toggle slice");
    assert!(
        !sent_during_toggle.contains(&req_1b01),
        "post-apply_setting read_settings must not blast a competing 1B 01 over RN487x UART once synced"
    );

    drv.stop_workers();
}

#[tokio::test]
async fn raysid_official_opcodes_for_energy_range_tick_type_and_factory_reset() {
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-opcodes"));
    let drv = make_driver(&mock, "RaySID-opcodes");

    let schema_ids: Vec<&str> = drv
        .info()
        .settings_schema
        .iter()
        .map(|desc| desc.id)
        .collect();
    assert!(!schema_ids.contains(&"ticks_vibro"));
    assert!(!schema_ids.contains(&"test_alarm1"));
    assert!(!schema_ids.contains(&"test_alarm2"));
    assert!(schema_ids.contains(&"tick_sound_type"));

    let start = mock.sent_packets().len();
    drv.apply_setting(
        "energy_range",
        SettingValue::Choice("High (45-3500 keV)".to_owned()),
    )
    .await
    .unwrap();
    drv.reset_spectrum().await.unwrap();
    drv.apply_setting("tick_sound_type", SettingValue::Choice("Type 6".to_owned()))
        .await
        .unwrap();
    drv.apply_setting("factory_reset_settings", SettingValue::Action)
        .await
        .unwrap();

    let all_sent = mock.sent_packets();
    let sent = all_sent.get(start..).expect("sent slice");
    assert_eq!(
        sent.first().expect("pkt 0"),
        &build_tx2_packet(&[0x1E, 2]).unwrap(),
        "energy_range setting must use 0x1E"
    );
    assert_eq!(
        sent.get(1).expect("pkt 1"),
        &build_tx2_packet(&[0x10, 2]).unwrap(),
        "reset_spectrum must use 0x10"
    );
    assert_eq!(
        sent.get(2).expect("pkt 2"),
        &build_tx2_packet(&[0x19, 0x00, 11]).unwrap(),
        "Type 6 must send 0x19 00 0B"
    );
    assert_eq!(
        sent.get(3).expect("pkt 3"),
        &build_tx2_packet(&[0x0F, 0x00]).unwrap(),
        "factory_reset_settings must send 0x0F 00"
    );
}

fn push_live_sync_and_meta_packets(mock: &MockLink) {
    let sync_linear = build_real_firmware_frame(105, &[100, 0, 12, 35, 7], true);
    let sync_12bit = build_real_firmware_frame(106, &[200, 0, 0x12, 0x45, 0x36], true);

    let mut sparse_payload = Vec::new();
    sparse_payload.extend_from_slice(&512_u16.to_le_bytes());
    sparse_payload.extend_from_slice(&6600_u16.to_le_bytes());
    sparse_payload.extend_from_slice(&1460_u16.to_le_bytes());
    sparse_payload.extend_from_slice(&42_u16.to_le_bytes());
    let sparse_live = build_real_firmware_frame(151, &sparse_payload, true);

    let mut valid_meta_body = Vec::new();
    valid_meta_body.extend_from_slice(&1500_u32.to_le_bytes());
    valid_meta_body.extend_from_slice(&240_u32.to_le_bytes()); // 20.0 s
    valid_meta_body.extend_from_slice(&0_u32.to_le_bytes());
    valid_meta_body.extend_from_slice(&[0, 0, 0]);
    let valid_meta = build_real_firmware_frame(0x01, &valid_meta_body, true);

    let mut absurd_meta_body = Vec::new();
    absurd_meta_body.extend_from_slice(&1500_u32.to_le_bytes());
    absurd_meta_body.extend_from_slice(&3_959_682_337_u32.to_le_bytes());
    absurd_meta_body.extend_from_slice(&0_u32.to_le_bytes());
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
}

#[tokio::test]
async fn raysid_live_sync_and_sparse_channel_spectrum_packets_and_1byte_0x3e_request() {
    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-spec-live"));
    let drv = make_driver(&mock, "RaySID-spec-live");
    push_live_sync_and_meta_packets(&mock);

    drv.start_workers();

    let mut ready = false;
    for _ in 0_i32..40_i32 {
        let spec = drv.read_spectrum().await.unwrap();
        if (*spec.y_axis.get(1460).expect("ch 1460") - 42.0_f64).abs() < 1e-6_f64
            && (spec.live_time - 20.0_f64).abs() < 1e-6_f64
        {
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
    assert!((*spec.y_axis.get(100).expect("ch 100") - 12.0_f64).abs() < 1e-6_f64);
    assert!((*spec.y_axis.get(101).expect("ch 101") - 35.0_f64).abs() < 1e-6_f64);
    assert!((*spec.y_axis.get(102).expect("ch 102") - 7.0_f64).abs() < 1e-6_f64);
    assert!((*spec.y_axis.get(200).expect("ch 200") - 291.0_f64).abs() < 1e-6_f64);
    assert!((*spec.y_axis.get(201).expect("ch 201") - 1110.0_f64).abs() < 1e-6_f64);
    assert!((*spec.y_axis.get(512).expect("ch 512") - 6000.0_f64).abs() < 1e-6_f64);
    assert!((*spec.y_axis.get(1460).expect("ch 1460") - 42.0_f64).abs() < 1e-6_f64);
    assert!(
        (spec.live_time - 20.0_f64).abs() < 1e-6_f64,
        "absurd 329M-second uptime must be rejected, preserving 20.0 s live_time (got {})",
        spec.live_time
    );

    let expected_1byte_0x3e = build_tx2_packet(&[0x3E]).unwrap();
    let mut saw_1byte_req = false;
    for _ in 0_i32..20_i32 {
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
    reset_meta_body.extend_from_slice(&5_u32.to_le_bytes()); // 5 * 2 < 1500
    reset_meta_body.extend_from_slice(&12_u32.to_le_bytes()); // 1.0 s
    reset_meta_body.extend_from_slice(&0_u32.to_le_bytes());
    reset_meta_body.extend_from_slice(&[0, 0, 0]);
    mock.push_incoming(build_real_firmware_frame(0x01, &reset_meta_body, true));

    let mut cleared = false;
    for _ in 0_i32..30_i32 {
        let spec_after = drv.read_spectrum().await.unwrap();
        if (spec_after.live_time - 1.0_f64).abs() < 1e-6_f64 {
            assert_eq!(
                spec_after.y_axis.get(512).copied(),
                Some(0.0_f64),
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

async fn verify_high_range_calibration(drv: &super::RaysidDriver) {
    use crate::device_wrapper_base::SettingValue;

    drv.apply_setting(
        "energy_range",
        SettingValue::Choice(EnergyRange::High.as_setting_str().to_owned()),
    )
    .await
    .unwrap();
    let high_cal = drv.read_spectrum().await.unwrap().calib_coeff.unwrap();
    let high_apk_spline =
        super::protocol::default_channel_energies_kev(EnergyRange::High, 825.0_f64);
    assert_strictly_monotonic_1800(&high_cal, "High@825");
    assert!((3450.0_f64..=3550.0_f64).contains(&horner_poly(&high_cal, 1799.0_f64)));
    let tl208_ch = 1.6559_f64 * 825.0_f64;
    let tl208_poly = horner_poly(&high_cal, tl208_ch);
    // `(1.6559 * 825.0).round()` == 1366
    let tl208_spline = high_apk_spline.get(1366).copied().expect("ch 1366");
    assert!(
        (tl208_poly - tl208_spline).abs() <= 15.0_f64
            && (tl208_poly - 2614.5_f64).abs() <= 30.0_f64,
        "High Tl-208 mismatch at channelThAvg=825: poly={tl208_poly}, apk_spline={tl208_spline}"
    );
}

#[tokio::test]
async fn raysid_default_kev_calibration_tracks_energy_range_and_channel_th_avg() {
    use crate::device_wrapper_base::SettingValue;

    let mock = Arc::new(MockLink::ble_mock("BLE:RaySID-cal"));
    let drv = make_driver(&mock, "RaySID-cal");

    // 1. Default Mid range (channelThAvg = 847.0):
    let spec_mid = drv.read_spectrum().await.unwrap();
    let mid_cal = spec_mid
        .calib_coeff
        .expect("RaySID read_spectrum must return default keV calibration coefficients");
    assert_strictly_monotonic_1800(&mid_cal, "Mid@847");
    assert!((0.0_f64..=30.0_f64).contains(&horner_poly(&mid_cal, 0.0_f64)));
    assert!((2050.0_f64..=2150.0_f64).contains(&horner_poly(&mid_cal, 1799.0_f64)));
    assert!(
        (horner_poly(&mid_cal, 1.2749_f64 * 847.0_f64) - 661.7_f64).abs() <= 8.0_f64,
        "Mid Cs-137 mismatch: got {}",
        horner_poly(&mid_cal, 1.2749_f64 * 847.0_f64)
    );
    assert!(
        (horner_poly(&mid_cal, 1.9279_f64 * 847.0_f64) - 1460.8_f64).abs() <= 12.0_f64,
        "Mid K-40 mismatch: got {}",
        horner_poly(&mid_cal, 1.9279_f64 * 847.0_f64)
    );

    // 2. Receive 0x02 status packet with channelThAvg = 825.0 (`(825 - 700) * 100 = 12_500`)
    //    and switch energy_range to Low (`8..1000 keV`).
    let mut status_body = Vec::new();
    status_body.extend_from_slice(&1235_u16.to_le_bytes()); // 23.5 C
    status_body.extend_from_slice(&900_u16.to_le_bytes()); // 90.0% battery
    status_body.push(0); // not charging
    status_body.extend_from_slice(&125_i16.to_le_bytes()); // channelTh - 700
    status_body.extend_from_slice(&12_500_i16.to_le_bytes()); // (channelThAvg - 700) * 100 -> 825.0
    status_body.push(0x01); // temp_ok
    status_body.extend_from_slice(&0_u16.to_le_bytes()); // uart_errors
    mock.push_incoming(build_real_firmware_frame(0x02, &status_body, true));

    drv.start_workers();
    drv.apply_setting(
        "energy_range",
        SettingValue::Choice(EnergyRange::Low.as_setting_str().to_owned()),
    )
    .await
    .unwrap();

    // Wait briefly for rx_task to ingest the 0x02 channelThAvg status update:
    let mut low_cal = Vec::new();
    for _ in 0_i32..30_i32 {
        low_cal = drv.read_spectrum().await.unwrap().calib_coeff.unwrap();
        if (horner_poly(&low_cal, 825.0_f64) - 239.0_f64).abs() <= 4.0_f64 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_strictly_monotonic_1800(&low_cal, "Low@825");
    assert!((980.0_f64..=1020.0_f64).contains(&horner_poly(&low_cal, 1799.0_f64)));
    assert!(
        (horner_poly(&low_cal, 825.0_f64) - 239.0_f64).abs() <= 5.0_f64,
        "Low Pb-212 239 keV must track shifted channelThAvg=825, got {}",
        horner_poly(&low_cal, 825.0_f64)
    );
    assert!(
        (horner_poly(&low_cal, 1500.0_f64) - 661.7_f64).abs() <= 8.0_f64,
        "Low Cs-137 mismatch: got {}",
        horner_poly(&low_cal, 1500.0_f64)
    );

    // 3. Switch energy_range to High (`20..3500 keV`):
    verify_high_range_calibration(&drv).await;

    drv.stop_workers();
}

#[test]
fn decode_status_tenths_percent_and_short_frame() {
    // 768 = 76.8% (previously `768 & 0xFF == 0`!) in a short 10-byte frame (no uart_errors).
    let mut short_pkt = vec![10, 0x02];
    short_pkt.extend_from_slice(&1220_u16.to_le_bytes()); // 22.0 C
    short_pkt.extend_from_slice(&768_u16.to_le_bytes()); // 76.8% -> 77%
    short_pkt.push(0x00); // not charging
    short_pkt.extend_from_slice(&[0xAA, 0xBB, 0xCC]); // 3-byte checksum placeholder
    let st = decode_status_packet(&short_pkt).expect("short 0x02 status frame must decode");
    assert_eq!(st.battery, 77);
    assert!((st.temperature - 22.0_f64).abs() < 1e-4_f64);
    assert!(!st.charging);
    assert_eq!(st.uart_errors, 0);

    // 1000 = 100.0%
    let mut full_pkt = vec![10, 0x02];
    full_pkt.extend_from_slice(&1250_u16.to_le_bytes());
    full_pkt.extend_from_slice(&1000_u16.to_le_bytes());
    full_pkt.push(0x01);
    full_pkt.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
    let st_full = decode_status_packet(&full_pkt).expect("100% status must decode");
    assert_eq!(st_full.battery, 100);
    assert!(st_full.charging);
}

#[test]
fn decode_spectrum_64_point_block_and_end_of_range_clipping() {
    // 1. Control byte 0x40 => point_type = 1 (1-byte deltas), raw_amount = 0 => 64 points.
    let mut pkt = vec![0, 0x30];
    pkt.extend_from_slice(&1000_u16.to_le_bytes()); // start_ch = 1000
    pkt.extend_from_slice(&[10, 0, 0]); // initial_value = 10
    pkt.push(0x40); // point_type=1, amount=64
    pkt.extend(std::iter::repeat_n(1_u8, 64)); // +1 each channel
    append_frame_checksum(&mut pkt);

    let chunk = decode_spectrum_packet(&pkt).expect("64-point block must decode");
    assert_eq!(chunk.start_ch, 1000);
    assert_eq!(chunk.end_ch, 1065);
    assert_eq!(chunk.values.len(), 65);
    assert!((*chunk.values.first().expect("first val") - 10.0_f64).abs() < 1e-9_f64);
    assert!((*chunk.values.get(64).expect("64th val") - 74.0_f64).abs() < 1e-9_f64);

    // 2. Final chunk whose trailing deltas step past channel 1799 must clip cleanly, not return None.
    let mut tail = vec![0, 0x30];
    tail.extend_from_slice(&1795_u16.to_le_bytes()); // 5 channels left (1795..1800)
    tail.extend_from_slice(&[20, 0, 0]); // initial_value at ch 1795
    tail.push(0x40 | 6); // 6 deltas -> reaches ch 1801 (past 1799)
    tail.extend_from_slice(&[1, 1, 1, 1, 1, 1]);
    append_frame_checksum(&mut tail);

    let tail_chunk =
        decode_spectrum_packet(&tail).expect("tail chunk past 1799 must not be dropped");
    assert_eq!(tail_chunk.start_ch, 1795);
    assert_eq!(tail_chunk.end_ch, 1800);
    assert_eq!(tail_chunk.values.len(), 5);
}
