use std::sync::Arc;
use std::time::Duration;

use super::from_link;
use super::protocol::{
    Command, VirtualString, decode_data_buf, decode_spectrum, encode_request, execute_transaction,
    read_virtual_string, write_virtual_string,
};
use crate::driver::DeviceDriver;
use crate::link::MockLink;
use crate::runner::DeviceRunner;
use crate::runner::events::DeviceEvent;

#[test]
fn test_decode_data_buf() {
    let mut buf = Vec::new();

    // 1. Record 1: RealTimeData (eid=0, gid=0)
    buf.push(1); // seq
    buf.push(0); // eid
    buf.push(0); // gid
    buf.extend_from_slice(&(100i32).to_le_bytes()); // ts_offset = 100 * 10ms = 1s

    // RealTime payload: count_rate=45.2, dose_rate=0.12, err_cp=15 (1.5%), err_dr=20 (2.0%), flags=0, rt_flags=0
    buf.extend_from_slice(&(45.2f32).to_le_bytes());
    buf.extend_from_slice(&(0.12f32).to_le_bytes());
    buf.extend_from_slice(&(15u16).to_le_bytes());
    buf.extend_from_slice(&(20u16).to_le_bytes());
    buf.extend_from_slice(&(0u16).to_le_bytes());
    buf.push(0);

    // 2. Record 2: RareData (eid=0, gid=3)
    buf.push(2); // seq
    buf.push(0); // eid
    buf.push(3); // gid
    buf.extend_from_slice(&(100i32).to_le_bytes());

    // RareData payload: duration=3600, dose=12.34 cSv (123400 uSv), temp=4250 ((4250-2000)/100 = 22.5 C), charge=8500 (85%), flags=0x2000 (charging)
    buf.extend_from_slice(&(3600u32).to_le_bytes());
    buf.extend_from_slice(&(12.34f32).to_le_bytes());
    buf.extend_from_slice(&(4250u16).to_le_bytes());
    buf.extend_from_slice(&(8500u16).to_le_bytes());
    buf.extend_from_slice(&(0x2000u16).to_le_bytes());

    let (rt, status) = decode_data_buf(&buf, 1000.0);

    let rt = rt.expect("expected RealTimeData");
    assert!((rt.cps - 45.2).abs() < 1e-4);
    assert!((rt.dr - 1200.0).abs() < 1e-2); // 0.12 * 1e4
    assert!((rt.cps_error - 1.5).abs() < 1e-4);
    assert!((rt.dr_error - 2.0).abs() < 1e-4);
    assert!((rt.timestamp - 1001.0).abs() < 1e-4);

    let status = status.expect("expected RareData");
    assert_eq!(status.battery, Some(85));
    assert!(status.charging);
    assert!((status.temperature - 22.5).abs() < 1e-4);
    assert!((status.total_dose - 123_400.0).abs() < 1e-1);
    assert_eq!(status.total_uptime, 3600.0);
}

#[test]
fn test_decode_spectrum_v0() {
    let mut payload = Vec::new();
    // Header: ts=100s, a0=1.5, a1=2.5, a2=0.003
    payload.extend_from_slice(&(100u32).to_le_bytes());
    payload.extend_from_slice(&(1.5f32).to_le_bytes());
    payload.extend_from_slice(&(2.5f32).to_le_bytes());
    payload.extend_from_slice(&(0.003f32).to_le_bytes());

    // Counts: [10, 20, 30]
    payload.extend_from_slice(&(10u32).to_le_bytes());
    payload.extend_from_slice(&(20u32).to_le_bytes());
    payload.extend_from_slice(&(30u32).to_le_bytes());

    let decoded = decode_spectrum(&payload, 0).unwrap();
    assert_eq!(decoded.duration_secs, 100);
    assert!((decoded.a0 - 1.5).abs() < 1e-6);
    assert!((decoded.a1 - 2.5).abs() < 1e-6);
    assert!((decoded.a2 - 0.003).abs() < 1e-6);
    assert_eq!(decoded.counts, vec![10, 20, 30]);
}

#[test]
fn test_decode_spectrum_v1_compression() {
    let mut payload = Vec::new();
    // Header
    payload.extend_from_slice(&(60u32).to_le_bytes());
    payload.extend_from_slice(&(0.0f32).to_le_bytes());
    payload.extend_from_slice(&(1.0f32).to_le_bytes());
    payload.extend_from_slice(&(0.0f32).to_le_bytes());

    // Chunk 1: 3 zero counts (vlen = 0, count = 3)
    // u16 = (3 << 4) | 0 = 0x0030
    payload.extend_from_slice(&(0x0030u16).to_le_bytes());

    // Chunk 2: 2 byte counts (vlen = 1, count = 2): values [5, 12]
    // u16 = (2 << 4) | 1 = 0x0021
    payload.extend_from_slice(&(0x0021u16).to_le_bytes());
    payload.push(5);
    payload.push(12);

    // Chunk 3: 1 delta i8 (vlen = 2, count = 1): delta -2 -> value 10
    // u16 = (1 << 4) | 2 = 0x0012
    payload.extend_from_slice(&(0x0012u16).to_le_bytes());
    payload.push((-2i8) as u8);

    // Chunk 4: 1 delta i16 (vlen = 3, count = 1): delta +100 -> value 110
    // u16 = (1 << 4) | 3 = 0x0013
    payload.extend_from_slice(&(0x0013u16).to_le_bytes());
    payload.extend_from_slice(&(100i16).to_le_bytes());

    let decoded = decode_spectrum(&payload, 1).unwrap();
    assert_eq!(decoded.counts, vec![0, 0, 0, 5, 12, 10, 110]);
}

#[test]
fn test_encode_request() {
    let req = encode_request(Command::SetExchange as u16, 3, &[0x01, 0xff, 0x12, 0xff]);
    // Expected:
    // [4 bytes len]: 4 + 4 = 8 = [0x08, 0x00, 0x00, 0x00]
    // [2 bytes cmd]: 0x0007 = [0x07, 0x00]
    // [1 byte 0x00]: [0x00]
    // [1 byte seq]: 0x80 | (3 % 32) = 0x83 = [0x83]
    // [4 bytes args]: [0x01, 0xff, 0x12, 0xff]
    assert_eq!(
        req,
        vec![
            0x08, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x83, 0x01, 0xff, 0x12, 0xff
        ]
    );
}

#[tokio::test]
async fn test_execute_transaction_and_virtual_string() {
    let mock = MockLink::usb_mock("MOCK:Radiacode");

    // Queue response for RD_VIRT_STRING (0x0826)
    // Response framing:
    // [4 bytes len]: 4 (header) + 8 (retcode + flen) + 4 (data "TEST") = 16
    // [header]: cmd=0x0826, 0x00, seq=0x81 (for seq=1)
    // [retcode]: 1 (u32 LE)
    // [flen]: 4 (u32 LE)
    // [data]: b"TEST"
    let mut resp = Vec::new();
    resp.extend_from_slice(&(16u32).to_le_bytes()); // len
    resp.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
    resp.push(0x00);
    resp.push(0x81); // seq 1
    resp.extend_from_slice(&(1u32).to_le_bytes()); // retcode = 1
    resp.extend_from_slice(&(4u32).to_le_bytes()); // flen = 4
    resp.extend_from_slice(b"TEST");

    mock.push_incoming(resp);

    let res = read_virtual_string(
        &mock,
        1,
        VirtualString::SerialNumber as u32,
        Duration::from_millis(500),
    )
    .await
    .unwrap();

    assert_eq!(res, b"TEST");
}

#[test]
fn test_radiacode_charge_level_clamps_without_u8_wrap() {
    for charge in [25_600u16, 30_000u16, u16::MAX] {
        let mut buf = Vec::new();
        buf.extend_from_slice(&[1, 0, 3]); // seq=1, eid=0, gid=3 (RareData)
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&100u32.to_le_bytes()); // duration
        buf.extend_from_slice(&1.0f32.to_le_bytes()); // dose
        buf.extend_from_slice(&4000u16.to_le_bytes()); // temp
        buf.extend_from_slice(&charge.to_le_bytes()); // charge_level >= 25600
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags

        let (_rt, status) = decode_data_buf(&buf, 100.0);
        let st = status.expect("expected RareData");
        assert_eq!(
            st.battery,
            Some(100),
            "charge_level={charge} must clamp to 100%"
        );
    }
}

#[tokio::test]
async fn test_radiacode_clears_partial_rx_buf_on_timeout_and_recv_error() {
    use super::protocol::execute_transaction_buffered;
    use crate::driver::DeviceError;
    use crate::link::LinkError;

    let mock = Arc::new(MockLink::usb_mock("MOCK:RC-partial"));
    let mut rx_buf = Vec::new();

    // 1. Push a partial body (declares 12 bytes, only delivers 4 header + 2 body bytes),
    // then next recv times out -> rx_buf must be cleared.
    let mut partial = Vec::new();
    partial.extend_from_slice(&12u32.to_le_bytes());
    partial.extend_from_slice(&[0xAA, 0xBB]);
    mock.push_incoming(partial);

    let err = execute_transaction_buffered(
        mock.as_ref(),
        &mut rx_buf,
        Command::GetStatus as u16,
        0,
        &[],
        Duration::from_millis(20),
    )
    .await;
    assert!(matches!(err, Err(DeviceError::Link(LinkError::Timeout(_)))));
    assert!(rx_buf.is_empty(), "rx_buf must be cleared on timeout");

    // 2. Subsequent transaction with a valid frame must succeed cleanly.
    let mut valid = Vec::new();
    valid.extend_from_slice(&6u32.to_le_bytes());
    valid.extend_from_slice(&(Command::GetStatus as u16).to_le_bytes());
    valid.push(0x00);
    valid.push(0x81); // seq 1
    valid.extend_from_slice(&[0x12, 0x34]);
    mock.push_incoming(valid);

    let resp = execute_transaction_buffered(
        mock.as_ref(),
        &mut rx_buf,
        Command::GetStatus as u16,
        1,
        &[],
        Duration::from_millis(50),
    )
    .await
    .unwrap();
    assert_eq!(resp, vec![0x12, 0x34]);
    assert!(rx_buf.is_empty());

    // 3. Partial header bytes in rx_buf followed by recv error must also clear rx_buf.
    rx_buf.extend_from_slice(&[0xDE, 0xAD]);
    mock.set_fail_next_recv(Some(LinkError::Transient("usb glitch".into())));
    let err2 = execute_transaction_buffered(
        mock.as_ref(),
        &mut rx_buf,
        Command::GetStatus as u16,
        2,
        &[],
        Duration::from_millis(50),
    )
    .await;
    assert!(matches!(
        err2,
        Err(DeviceError::Link(LinkError::Transient(_)))
    ));
    assert!(rx_buf.is_empty(), "rx_buf must be cleared on recv error");
}

#[tokio::test]
async fn test_radiacode_coalesced_frames_preserved() {
    let mock = Arc::new(MockLink::usb_mock("MOCK:RC-coalesced"));
    let driver = from_link(mock.clone(), "RC-coalesced");

    let make_vs_reply = |seq: u8, payload: &[u8]| -> Vec<u8> {
        let flen = payload.len() as u32;
        let mut resp = Vec::new();
        resp.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
        resp.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        resp.push(0x00);
        resp.push(0x80 | seq);
        resp.extend_from_slice(&(1u32).to_le_bytes());
        resp.extend_from_slice(&flen.to_le_bytes());
        resp.extend_from_slice(payload);
        resp
    };

    // Push two complete replies coalesced into a single incoming USB/BLE chunk
    let mut combined = make_vs_reply(0, b"SpecFormatVersion=1\n");
    combined.extend_from_slice(&make_vs_reply(1, b"RC-103-999\0"));
    mock.push_incoming(combined);

    let cfg = driver.read_configuration().await.unwrap();
    assert_eq!(cfg, "SpecFormatVersion=1\n");

    let serial = driver.read_serial_number().await.unwrap();
    assert_eq!(serial, "RC-103-999");
}

#[test]
fn test_radiacode_decode_counts_v1_overflow_and_channel_cap() {
    use crate::driver::DeviceError;

    // 1. i32 overflow: last = i32::MAX, then delta = +1
    let mut payload = vec![0u8; 16];
    payload.extend_from_slice(&((1u16 << 4) | 5u16).to_le_bytes());
    payload.extend_from_slice(&i32::MAX.to_le_bytes());
    payload.extend_from_slice(&((1u16 << 4) | 5u16).to_le_bytes());
    payload.extend_from_slice(&1i32.to_le_bytes());
    assert!(matches!(
        decode_spectrum(&payload, 1),
        Err(DeviceError::Protocol(_))
    ));

    // 2. Channel cap (> 4096 channels)
    let mut huge = vec![0u8; 16];
    // 2 chunks of 3000 zero counts (vlen = 0) = 6000 > 4096
    huge.extend_from_slice(&(3000u16 << 4).to_le_bytes());
    huge.extend_from_slice(&(3000u16 << 4).to_le_bytes());
    assert!(matches!(
        decode_spectrum(&huge, 1),
        Err(DeviceError::Protocol(_))
    ));
}

#[tokio::test]
async fn test_radiacode_driver_methods_and_protocol_errors() {
    use super::protocol::{decode_spectrum, execute_transaction};
    use crate::device_wrapper_base::ConnectionType;

    let mock = Arc::new(MockLink::usb_mock("MOCK:RC2"));
    let driver = from_link(mock.clone(), "RC-methods");
    assert_eq!(driver.link().address_name(), "MOCK:RC2");
    assert_eq!(driver.info().connection_type, ConnectionType::Usb);

    // Helper to build a valid RD_VIRT_STRING reply
    let make_vs_reply = |seq: u8, payload: &[u8]| -> Vec<u8> {
        let flen = payload.len() as u32;
        let mut resp = Vec::new();
        resp.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
        resp.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        resp.push(0x00);
        resp.push(0x80 | seq);
        resp.extend_from_slice(&(1u32).to_le_bytes());
        resp.extend_from_slice(&flen.to_le_bytes());
        resp.extend_from_slice(payload);
        resp
    };

    // read_configuration (seq 0) & read_serial_number (seq 1)
    mock.push_incoming(make_vs_reply(0x00, b"cfg=1\n"));
    assert_eq!(driver.read_configuration().await.unwrap(), "cfg=1\n");
    mock.push_incoming(make_vs_reply(0x01, b"RC-102-001\0"));
    assert_eq!(driver.read_serial_number().await.unwrap(), "RC-102-001");

    // read_spectrum (seq 2): v0 spectrum with 1024 channels
    let mut spec_v0 = Vec::new();
    spec_v0.extend_from_slice(&10u32.to_le_bytes()); // duration_secs
    spec_v0.extend_from_slice(&0.0f32.to_le_bytes()); // a0
    spec_v0.extend_from_slice(&2.0f32.to_le_bytes()); // a1
    spec_v0.extend_from_slice(&0.0f32.to_le_bytes()); // a2
    spec_v0.extend_from_slice(&5u32.to_le_bytes());
    spec_v0.extend_from_slice(&15u32.to_le_bytes());
    for _ in 2..1024 {
        spec_v0.extend_from_slice(&0u32.to_le_bytes());
    }
    mock.push_incoming(make_vs_reply(0x02, &spec_v0));
    let spec = driver.read_spectrum().await.unwrap();
    assert_eq!(spec.y_axis.len(), 1024);
    assert!((spec.y_axis[0] - 5.0).abs() < 1e-6);
    assert!((spec.y_axis[1] - 15.0).abs() < 1e-6);
    assert!((spec.live_time - 10.0).abs() < 1e-6);

    // reset_spectrum (seq 3): WR_VIRT_STRING / SET_EXCHANGE / spectrum reset reply (retcode=1)
    let mut wr_reply = Vec::new();
    wr_reply.extend_from_slice(&(4 + 4u32).to_le_bytes());
    wr_reply.extend_from_slice(&(Command::WrVirtString as u16).to_le_bytes());
    wr_reply.push(0x00);
    wr_reply.push(0x80 | 0x03);
    wr_reply.extend_from_slice(&1u32.to_le_bytes());
    mock.push_incoming(wr_reply);
    driver.reset_spectrum().await.unwrap();

    // decode_spectrum error branches
    assert!(decode_spectrum(&[0u8; 4], 0).is_err());
    let bad_ver = vec![0u8; 20];
    assert!(decode_spectrum(&bad_ver, 99).is_err());

    // execute_transaction short response error
    let mut short_resp = Vec::new();
    short_resp.extend_from_slice(&2u32.to_le_bytes());
    short_resp.extend_from_slice(&[0x01, 0x02]);
    mock.push_incoming(short_resp);
    assert!(
        execute_transaction(
            &*mock,
            Command::RdVirtString as u16,
            0x00,
            &[],
            Duration::from_millis(20)
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn test_radiacode_driver_read_realtime_and_status() {
    let mock = Arc::new(MockLink::usb_mock("MOCK:Radiacode"));
    let driver = from_link(mock.clone(), "Test RadiaCode");

    // Prepare simulated DATA_BUF response
    let mut data_buf = Vec::new();
    // RealTimeData record
    data_buf.push(1);
    data_buf.push(0);
    data_buf.push(0);
    data_buf.extend_from_slice(&(0i32).to_le_bytes());
    data_buf.extend_from_slice(&(23.5f32).to_le_bytes());
    data_buf.extend_from_slice(&(0.08f32).to_le_bytes());
    data_buf.extend_from_slice(&(10u16).to_le_bytes());
    data_buf.extend_from_slice(&(12u16).to_le_bytes());
    data_buf.extend_from_slice(&(0u16).to_le_bytes());
    data_buf.push(0);

    // RareData record
    data_buf.push(2);
    data_buf.push(0);
    data_buf.push(3);
    data_buf.extend_from_slice(&(0i32).to_le_bytes());
    data_buf.extend_from_slice(&(7200u32).to_le_bytes());
    data_buf.extend_from_slice(&(5.5f32).to_le_bytes());
    data_buf.extend_from_slice(&(4500u16).to_le_bytes()); // 25.0 C
    data_buf.extend_from_slice(&(9200u16).to_le_bytes()); // 92%
    data_buf.extend_from_slice(&(0u16).to_le_bytes());

    // Wrap in RD_VIRT_STRING response
    let mut resp = Vec::new();
    let flen = data_buf.len() as u32;
    let packet_len = 4 + 8 + flen;
    resp.extend_from_slice(&packet_len.to_le_bytes());
    resp.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
    resp.push(0x00);
    resp.push(0x80); // seq 0
    resp.extend_from_slice(&(1u32).to_le_bytes()); // retcode = 1
    resp.extend_from_slice(&flen.to_le_bytes());
    resp.extend_from_slice(&data_buf);

    mock.push_incoming(resp);

    let rt = driver.read_realtime().await.unwrap();
    assert!((rt.cps - 23.5).abs() < 1e-4);

    let status = driver.read_status().await.unwrap();
    assert_eq!(status.battery, Some(92));
    assert!((status.temperature - 25.0).abs() < 1e-4);
    assert_eq!(status.total_uptime, 7200.0);
}

#[tokio::test]
async fn test_radiacode_protocol_error_paths() {
    use crate::driver::DeviceError;

    let link = Arc::new(MockLink::usb_mock("USB:RC-err"));
    let seq: u8 = 0x80;

    // 1. Header mismatch in execute_transaction
    let bad_hdr = vec![0x04, 0x00, 0x00, 0x00, 0x99, 0x99, 0x00, 0x00];
    link.push_incoming(bad_hdr);
    assert!(matches!(
        execute_transaction(
            link.as_ref(),
            Command::GetStatus as u16,
            seq,
            &[],
            Duration::from_millis(50)
        )
        .await,
        Err(DeviceError::Protocol(_))
    ));

    // 2. RD_VIRT_STRING short response, nonzero retcode, and length mismatch
    let mut short_vs = vec![4, 0, 0, 0];
    short_vs.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
    short_vs.push(0);
    short_vs.push(seq);
    link.push_incoming(short_vs);
    assert!(matches!(
        read_virtual_string(
            link.as_ref(),
            seq,
            VirtualString::SerialNumber as u32,
            Duration::from_millis(50)
        )
        .await,
        Err(DeviceError::Protocol(_))
    ));

    let mut err_vs = vec![12, 0, 0, 0];
    err_vs.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
    err_vs.push(0);
    err_vs.push(seq);
    err_vs.extend_from_slice(&0u32.to_le_bytes()); // retcode = 0 (error)
    err_vs.extend_from_slice(&0u32.to_le_bytes()); // flen = 0
    link.push_incoming(err_vs);
    assert!(matches!(
        read_virtual_string(
            link.as_ref(),
            seq,
            VirtualString::SerialNumber as u32,
            Duration::from_millis(50)
        )
        .await,
        Err(DeviceError::Hardware(_))
    ));

    let mut len_mismatch = vec![14, 0, 0, 0];
    len_mismatch.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
    len_mismatch.push(0);
    len_mismatch.push(seq);
    len_mismatch.extend_from_slice(&1u32.to_le_bytes()); // retcode = 1
    len_mismatch.extend_from_slice(&99u32.to_le_bytes()); // flen = 99
    len_mismatch.push(b'A');
    len_mismatch.push(0); // trailing NUL
    link.push_incoming(len_mismatch);
    assert!(matches!(
        read_virtual_string(
            link.as_ref(),
            seq,
            VirtualString::SerialNumber as u32,
            Duration::from_millis(50)
        )
        .await,
        Err(DeviceError::Protocol(_))
    ));

    // 3. WR_VIRT_STRING missing retcode & nonzero/zero retcode
    let mut wr_short = vec![4, 0, 0, 0];
    wr_short.extend_from_slice(&(Command::WrVirtString as u16).to_le_bytes());
    wr_short.push(0);
    wr_short.push(seq);
    link.push_incoming(wr_short);
    assert!(matches!(
        write_virtual_string(
            link.as_ref(),
            seq,
            VirtualString::SerialNumber as u32,
            b"X",
            Duration::from_millis(50)
        )
        .await,
        Err(DeviceError::Protocol(_))
    ));

    let mut wr_fail = vec![8, 0, 0, 0];
    wr_fail.extend_from_slice(&(Command::WrVirtString as u16).to_le_bytes());
    wr_fail.push(0);
    wr_fail.push(seq);
    wr_fail.extend_from_slice(&0u32.to_le_bytes());
    link.push_incoming(wr_fail);
    assert!(matches!(
        write_virtual_string(
            link.as_ref(),
            seq,
            VirtualString::SerialNumber as u32,
            b"X",
            Duration::from_millis(50)
        )
        .await,
        Err(DeviceError::Hardware(_))
    ));
}

#[tokio::test]
async fn test_radiacode_rejects_oversized_packet_len() {
    use crate::driver::DeviceError;

    let mock = Arc::new(MockLink::usb_mock("MOCK:RC-oversize"));
    let mut bad = Vec::new();
    bad.extend_from_slice(&(70_000u32).to_le_bytes()); // > MAX_PACKET_LEN (65_536)
    bad.extend_from_slice(&[0u8; 8]);
    mock.push_incoming(bad);

    let err = execute_transaction(
        mock.as_ref(),
        Command::GetStatus as u16,
        0,
        &[],
        Duration::from_millis(50),
    )
    .await;
    assert!(matches!(err, Err(DeviceError::Protocol(_))));
}

#[tokio::test]
async fn test_radiacode_runner_integration() {
    let mock = Arc::new(MockLink::usb_mock("MOCK:Radiacode"));
    let driver = from_link(mock.clone(), "Runner RadiaCode");

    // Prepare simulated DATA_BUF response
    let mut data_buf = Vec::new();
    data_buf.push(1);
    data_buf.push(0);
    data_buf.push(0);
    data_buf.extend_from_slice(&(0i32).to_le_bytes());
    data_buf.extend_from_slice(&(55.0f32).to_le_bytes());
    data_buf.extend_from_slice(&(0.2f32).to_le_bytes());
    data_buf.extend_from_slice(&(5u16).to_le_bytes());
    data_buf.extend_from_slice(&(8u16).to_le_bytes());
    data_buf.extend_from_slice(&(0u16).to_le_bytes());
    data_buf.push(0);

    let flen = data_buf.len() as u32;
    let mut resp = Vec::new();
    resp.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
    resp.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
    resp.push(0x00);
    resp.push(0x80);
    resp.extend_from_slice(&(1u32).to_le_bytes());
    resp.extend_from_slice(&flen.to_le_bytes());
    resp.extend_from_slice(&data_buf);

    mock.push_incoming(resp);

    let (events_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let config = std::sync::Arc::new(std::sync::RwLock::new(crate::PollConfig {
        update_loop_delay: 0.05,
        spectrum_update_delay: 0.5,
    }));

    let handle = DeviceRunner::spawn(
        Box::new(driver),
        Box::new((*mock).clone()),
        events_tx,
        config,
    );

    // We should receive telemetry events
    let mut got_realtime = false;
    for _ in 0..10 {
        if let Ok(Some(DeviceEvent::RealTimeUpdated { data, .. })) =
            tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
        {
            assert!((data.cps - 55.0).abs() < 1e-4);
            got_realtime = true;
            break;
        }
    }

    assert!(got_realtime, "expected real-time telemetry from runner");
    handle.abort();
}

#[tokio::test]
async fn test_radiacode_set_calibration_rejects_non_finite_and_spectrum_channel_mismatch() {
    use crate::driver::DeviceError;

    let mock = Arc::new(MockLink::usb_mock("MOCK:RC-val"));
    let driver = from_link(mock.clone(), "RC-val");

    for bad in [
        [f64::NAN, 1.0, 0.0],
        [0.0, f64::INFINITY, 0.0],
        [0.0, 1.0, f64::NEG_INFINITY],
    ] {
        assert!(matches!(
            driver.set_calibration(&bad).await,
            Err(DeviceError::Protocol(_))
        ));
    }
    assert!(mock.sent_packets().is_empty());

    // Spectrum with wrong channel count (2 instead of 1024) must be rejected
    let mut spec_v0 = Vec::new();
    spec_v0.extend_from_slice(&10u32.to_le_bytes());
    spec_v0.extend_from_slice(&0.0f32.to_le_bytes());
    spec_v0.extend_from_slice(&1.0f32.to_le_bytes());
    spec_v0.extend_from_slice(&0.0f32.to_le_bytes());
    spec_v0.extend_from_slice(&5u32.to_le_bytes());
    spec_v0.extend_from_slice(&15u32.to_le_bytes());
    let flen = spec_v0.len() as u32;
    let mut resp = Vec::new();
    resp.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
    resp.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
    resp.push(0x00);
    resp.push(0x80); // seq 0
    resp.extend_from_slice(&1u32.to_le_bytes());
    resp.extend_from_slice(&flen.to_le_bytes());
    resp.extend_from_slice(&spec_v0);
    mock.push_incoming(resp);

    assert!(matches!(
        driver.read_spectrum().await,
        Err(DeviceError::Protocol(_))
    ));
}

#[test]
fn test_radiacode_v1_eof_errors_and_data_buf_records() {
    // v1 EOF errors for vlen 1..=5 and unsupported vlen=6
    for vlen in 1..=6u8 {
        let mut hdr = vec![0u8; 16];
        let u16_hdr = (1u16 << 4) | u16::from(vlen);
        hdr.extend_from_slice(&u16_hdr.to_le_bytes());
        assert!(decode_spectrum(&hdr, 1).is_err());
    }

    // decode_data_buf record types: gid=1 (8B), gid=2 (16B), gid=6 (6B), gid=7 (4B), gid=8 (6B),
    // eid=1 gid=1 (samples=1 -> 6+8B), and unknown record
    let mut buf = Vec::new();
    let mut rec_seq = 0u8;
    for (eid, gid, len) in [
        (0u8, 1u8, 8usize),
        (0, 2, 16),
        (0, 6, 6),
        (0, 7, 4),
        (0, 8, 6),
    ] {
        buf.extend_from_slice(&[rec_seq, eid, gid, 0, 0, 0, 0]);
        buf.extend(std::iter::repeat_n(0u8, len));
        rec_seq = rec_seq.wrapping_add(1);
    }
    buf.extend_from_slice(&[rec_seq, 1, 1, 0, 0, 0, 0]);
    rec_seq = rec_seq.wrapping_add(1);
    buf.extend_from_slice(&1u16.to_le_bytes()); // 1 sample
    buf.extend_from_slice(&100u32.to_le_bytes());
    buf.extend(std::iter::repeat_n(0u8, 8));
    buf.extend_from_slice(&[rec_seq, 99, 99, 0, 0, 0, 0]); // unknown -> break
    let (rt, st) = decode_data_buf(&buf, 100.0);
    assert!(rt.is_none());
    assert!(st.is_none());

    // Valid v1 spectrum with vlen=4 (24-bit signed delta) and vlen=5 (32-bit signed delta)
    let mut spec_v4 = vec![0u8; 16];
    spec_v4.extend_from_slice(&((1u16 << 4) | 1u16).to_le_bytes());
    spec_v4.push(100);
    spec_v4.extend_from_slice(&((1u16 << 4) | 4u16).to_le_bytes());
    spec_v4.extend_from_slice(&[0xFE, 0xFF, 0xFF]); // -2 in 24-bit little-endian two's complement
    assert_eq!(decode_spectrum(&spec_v4, 1).unwrap().counts, vec![100, 98]);

    let mut spec_v5 = vec![0u8; 16];
    spec_v5.extend_from_slice(&((1u16 << 4) | 1u16).to_le_bytes());
    spec_v5.push(100);
    spec_v5.extend_from_slice(&((1u16 << 4) | 5u16).to_le_bytes());
    spec_v5.extend_from_slice(&(-50i32).to_le_bytes());
    assert_eq!(decode_spectrum(&spec_v5, 1).unwrap().counts, vec![100, 50]);

    // Truncated data_buf records hit `break` cleanly for every eid/gid arm
    for (eid, gid) in [
        (0u8, 1u8),
        (0, 2),
        (0, 3),
        (0, 4),
        (0, 5),
        (0, 6),
        (0, 7),
        (0, 8),
        (0, 9),
        (1, 1),
        (1, 2),
        (1, 3),
    ] {
        let short = [0, eid, gid, 0, 0, 0, 0, 1];
        let (r, s) = decode_data_buf(&short, 1.0);
        assert!(r.is_none());
        assert!(s.is_none());
    }
}

#[tokio::test]
async fn test_write_virtual_string() {
    let mock = MockLink::usb_mock("MOCK:Radiacode");

    // Queue response for WR_VIRT_STRING (0x0827)
    // [4 bytes len]: 4 (header) + 4 (retcode) = 8
    // [header]: cmd=0x0827, 0x00, seq=0x82 (seq=2)
    // [retcode]: 1 (u32 LE)
    let mut resp = Vec::new();
    resp.extend_from_slice(&(8u32).to_le_bytes());
    resp.extend_from_slice(&(Command::WrVirtString as u16).to_le_bytes());
    resp.push(0x00);
    resp.push(0x82);
    resp.extend_from_slice(&(1u32).to_le_bytes());

    mock.push_incoming(resp);

    let res = write_virtual_string(
        &mock,
        2,
        VirtualString::Spectrum as u32,
        &[],
        Duration::from_millis(500),
    )
    .await;

    assert!(res.is_ok());
}

#[tokio::test]
async fn test_radiacode_four_byte_nack_and_zero_rc410_dosimeter_mode() {
    use crate::driver::DeviceError;

    let make_cmd_ok = |cmd: Command, seq: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes());
        r.extend_from_slice(&(cmd as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r
    };
    let make_vs_nack_4byte = |seq: u8, retcode: u32| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes()); // 4-byte header + 4-byte retcode (no flen!)
        r.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&retcode.to_le_bytes());
        r
    };
    let make_vs_ok = |seq: u8, payload: &[u8]| -> Vec<u8> {
        let flen = payload.len() as u32;
        let mut r = Vec::new();
        r.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r.extend_from_slice(&flen.to_le_bytes());
        r.extend_from_slice(payload);
        r
    };

    // 1. 4-byte RD_VIRT_STRING NACK (retcode = 0, no flen) returns DeviceError::Hardware, NOT Protocol!
    let nack_link = MockLink::ble_mock("BLE:RC-410");
    nack_link.push_incoming(make_vs_nack_4byte(1, 0));
    let nack_err = read_virtual_string(
        &nack_link,
        1,
        VirtualString::Spectrum as u32,
        Duration::from_millis(50),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(nack_err, DeviceError::Hardware(_)),
        "4-byte retcode=0 reply must map to DeviceError::Hardware, got {nack_err:?}"
    );

    // Conversely, 4-byte retcode == 1 (missing flen!) MUST still fail as DeviceError::Protocol.
    nack_link.push_incoming(make_vs_nack_4byte(2, 1));
    assert!(matches!(
        read_virtual_string(
            &nack_link,
            2,
            VirtualString::Spectrum as u32,
            Duration::from_millis(50),
        )
        .await,
        Err(DeviceError::Protocol(_))
    ));

    // 2. RadiaCode Zero (RC-410) handshake & runner supervision:
    // SetExchange (seq 0), SetTime (seq 1), Configuration without SpecSize / or SpecSize=0 (seq 2),
    // and/or 4-byte NACK on VirtualString::Spectrum -> channels == 0, calibration omitted,
    // runner streams realtime telemetry continuously with 0 reconnects and 0 errors!
    let make_batch_empty = |seq: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes()); // 4 header + 4 valid_mask=0
        r.extend_from_slice(&(Command::RdVirtSfrBatch as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&0u32.to_le_bytes());
        r
    };
    let rc_zero_link = Arc::new(MockLink::ble_mock("BLE:RadiaCode Zero#RC-410-000400"));
    let rc_zero = from_link(rc_zero_link.clone(), "RadiaCode Zero#RC-410-000400");
    rc_zero_link.push_incoming(make_cmd_ok(Command::SetExchange, 0));
    rc_zero_link.push_incoming(make_cmd_ok(Command::SetTime, 1));
    rc_zero_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 2));
    rc_zero_link.push_incoming(make_vs_ok(3, b"DevType=RC-410\n"));
    rc_zero_link.push_incoming(make_batch_empty(4));
    rc_zero.on_reconnect().await.unwrap();

    let info = rc_zero.info();
    assert_eq!(info.channels, 0, "RadiaCode Zero (RC-410) has 0 spectrum channels");
    assert!(info.supported_settings.is_empty());
    assert!(info.settings_schema.is_empty());
    assert!(matches!(
        rc_zero.read_spectrum().await,
        Err(DeviceError::NotSupported(_))
    ));

    // Queue 5 RealTimeData polls (seq 5..10) and run DeviceRunner past 3-strike threshold!
    let mut rt_buf = Vec::new();
    rt_buf.extend_from_slice(&[1, 0, 0]);
    rt_buf.extend_from_slice(&0i32.to_le_bytes());
    rt_buf.extend_from_slice(&0.95f32.to_le_bytes());
    rt_buf.extend_from_slice(&0.0f32.to_le_bytes());
    rt_buf.extend_from_slice(&10u16.to_le_bytes());
    rt_buf.extend_from_slice(&10u16.to_le_bytes());
    rt_buf.extend_from_slice(&0u16.to_le_bytes());
    rt_buf.push(0);
    for seq in 5..10u8 {
        rc_zero_link.push_incoming(make_vs_ok(seq, &rt_buf));
    }

    let (events_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cfg = Arc::new(std::sync::RwLock::new(crate::PollConfig {
        update_loop_delay: 0.05,
        spectrum_update_delay: 0.05,
    }));
    let handle = DeviceRunner::spawn(
        Box::new(rc_zero),
        Box::new((*rc_zero_link).clone()),
        events_tx,
        cfg,
    );

    let mut seen_rt = 0;
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = rx.recv().await {
            assert!(
                !matches!(ev, DeviceEvent::PollFailed { .. }),
                "RadiaCode Zero runner must not fail: {ev:?}"
            );
            if matches!(ev, DeviceEvent::RealTimeUpdated { .. }) {
                seen_rt += 1;
                if seen_rt >= 5 {
                    break;
                }
            }
        }
    })
    .await
    .expect("RadiaCode Zero must stream >= 5 RealTimeUpdated frames cleanly");
    handle.shutdown().await;
    assert_eq!(rc_zero_link.reconnect_count(), 0);
}

#[tokio::test]
async fn test_radiacode_stale_sequence_resync_and_specsize_and_v1_fallback() {
    use super::protocol::execute_transaction_buffered;

    // 1. Stale late response frame (seq 0) ahead of current seq 1 is skipped cleanly.
    let link = Arc::new(MockLink::ble_mock("BLE:RC-resync"));
    let mut rx_buf = Vec::new();
    let make_status = |seq: u8, val: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&5u32.to_le_bytes());
        r.extend_from_slice(&(Command::GetStatus as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.push(val);
        r
    };
    link.push_incoming(make_status(0, 0x11)); // stale frame from timed-out seq 0
    link.push_incoming(make_status(1, 0x22)); // actual reply for seq 1
    let body = execute_transaction_buffered(
        link.as_ref(),
        &mut rx_buf,
        Command::GetStatus as u16,
        1,
        &[],
        Duration::from_millis(100),
    )
    .await
    .expect("must skip stale seq 0 frame and return seq 1 frame");
    assert_eq!(body, vec![0x22]);

    // 2. SpecSize=512 in Configuration updates driver channels, and v1 RLE auto-fallback works
    // even if SpecFormatVersion was omitted/unreadable.
    let make_cmd_ok = |cmd: Command, seq: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes());
        r.extend_from_slice(&(cmd as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r
    };
    let make_vs_ok = |seq: u8, payload: &[u8]| -> Vec<u8> {
        let flen = payload.len() as u32;
        let mut r = Vec::new();
        r.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r.extend_from_slice(&flen.to_le_bytes());
        r.extend_from_slice(payload);
        r
    };

    let make_batch_empty = |seq: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtSfrBatch as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&0u32.to_le_bytes());
        r
    };
    let rc512_link = Arc::new(MockLink::usb_mock("USB:RC-512"));
    let rc512 = from_link(rc512_link.clone(), "RadiaCode-102");
    rc512_link.push_incoming(make_cmd_ok(Command::SetExchange, 0));
    rc512_link.push_incoming(make_cmd_ok(Command::SetTime, 1));
    rc512_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 2));
    // Note: SpecSize=512 present, SpecFormatVersion omitted (defaults to 0, must auto-detect v1!)
    rc512_link.push_incoming(make_vs_ok(3, b"SpecSize=512\n"));
    rc512_link.push_incoming(make_batch_empty(4));
    rc512.on_reconnect().await.unwrap();
    assert_eq!(rc512.info().channels, 512);

    // Send a 512-channel v1 RLE spectrum (1 chunk of 512 zeros: (512 << 4) | 0 = 0x2000)
    let mut v1_512 = Vec::new();
    v1_512.extend_from_slice(&42u32.to_le_bytes());
    v1_512.extend_from_slice(&1.0f32.to_le_bytes());
    v1_512.extend_from_slice(&2.5f32.to_le_bytes());
    v1_512.extend_from_slice(&0.0f32.to_le_bytes());
    v1_512.extend_from_slice(&(512u16 << 4).to_le_bytes());
    rc512_link.push_incoming(make_vs_ok(5, &v1_512));

    let spec = rc512
        .read_spectrum()
        .await
        .expect("v1 RLE fallback should decode 512-channel spectrum");
    assert_eq!(spec.y_axis.len(), 512);
    assert!((spec.live_time - 42.0).abs() < 1e-6);
}

#[test]
fn test_decode_data_buf_rc110_and_rc410_dose_counter_6byte_and_alarm_event_10byte_preserve_rare_data() {
    let append_rare = |buf: &mut Vec<u8>, seq: u8, temp_raw: u16, charge_raw: u16| {
        buf.extend_from_slice(&[seq, 0, 3]);
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&1800u32.to_le_bytes()); // duration
        buf.extend_from_slice(&0.25f32.to_le_bytes()); // dose
        buf.extend_from_slice(&temp_raw.to_le_bytes());
        buf.extend_from_slice(&charge_raw.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
    };

    // 1. RC-110 / RC-410 stream: RealTimeData (seq=10) -> 6-byte DoseCounter gid=4 (seq=11) -> RareData (seq=12)
    let mut rc410_buf = Vec::new();
    rc410_buf.extend_from_slice(&[10, 0, 0]);
    rc410_buf.extend_from_slice(&0i32.to_le_bytes());
    rc410_buf.extend_from_slice(&1.05f32.to_le_bytes());
    rc410_buf.extend_from_slice(&0.000_008f32.to_le_bytes());
    rc410_buf.extend_from_slice(&120u16.to_le_bytes());
    rc410_buf.extend_from_slice(&150u16.to_le_bytes());
    rc410_buf.extend_from_slice(&0u16.to_le_bytes());
    rc410_buf.push(0);

    rc410_buf.extend_from_slice(&[11, 0, 4]);
    rc410_buf.extend_from_slice(&0i32.to_le_bytes());
    rc410_buf.extend_from_slice(&[0x50, 0x24, 0x02, 0x00, 0x00, 0x90]); // 6-byte DoseCounter (<IH)

    append_rare(&mut rc410_buf, 12, 4340, 7800); // 23.4 C, 78%

    let (rt, st) = decode_data_buf(&rc410_buf, 1000.0);
    assert!(rt.is_some(), "expected RealTimeData before 6-byte gid=4");
    let st = st.expect("6-byte DoseCounter (gid=4) must not swallow following RareData");
    assert!((st.temperature - 23.4).abs() < 1e-4);
    assert_eq!(st.battery, Some(78));

    // 2. Legacy 16-byte GRP_UserData (gid=4) followed by RareData must still decode
    let mut legacy_buf = Vec::new();
    legacy_buf.extend_from_slice(&[20, 0, 4]);
    legacy_buf.extend_from_slice(&0i32.to_le_bytes());
    legacy_buf.extend_from_slice(&[0x01; 16]);
    append_rare(&mut legacy_buf, 21, 4150, 6400); // 21.5 C, 64%
    let (_rt2, st2) = decode_data_buf(&legacy_buf, 1000.0);
    let st2 = st2.expect("legacy 16-byte gid=4 must preserve following RareData");
    assert!((st2.temperature - 21.5).abs() < 1e-4);
    assert_eq!(st2.battery, Some(64));

    // 3. 10-byte alarm GRP_Event (gid=7, EventId::DOSE_RATE_ALARM1 = 9 + <fH rate/err) followed by RareData
    let mut alarm_buf = Vec::new();
    alarm_buf.extend_from_slice(&[30, 0, 7]);
    alarm_buf.extend_from_slice(&0i32.to_le_bytes());
    alarm_buf.extend_from_slice(&[9, 0, 0, 0]); // event=9, param1=0, flags=0
    alarm_buf.extend_from_slice(&0.05f32.to_le_bytes()); // extra rate
    alarm_buf.extend_from_slice(&12u16.to_le_bytes()); // extra err
    append_rare(&mut alarm_buf, 31, 4400, 5100); // 24.0 C, 51%
    let (_rt3, st3) = decode_data_buf(&alarm_buf, 1000.0);
    let st3 = st3.expect("10-byte alarm event (gid=7) must preserve following RareData");
    assert!((st3.temperature - 24.0).abs() < 1e-4);
    assert_eq!(st3.battery, Some(51));

    // 4. Plain 4-byte GRP_Event (gid=7, EventId::POWER_ON = 1) followed by RareData
    let mut plain_ev_buf = Vec::new();
    plain_ev_buf.extend_from_slice(&[0xFF, 0, 7]); // also exercises 255 -> 0 wraparound
    plain_ev_buf.extend_from_slice(&0i32.to_le_bytes());
    plain_ev_buf.extend_from_slice(&[1, 0, 0, 0]);
    append_rare(&mut plain_ev_buf, 0x00, 4200, 9000); // 22.0 C, 90%
    let (_rt4, st4) = decode_data_buf(&plain_ev_buf, 1000.0);
    let st4 = st4.expect("4-byte plain event across u8 seq wrap must preserve RareData");
    assert!((st4.temperature - 22.0).abs() < 1e-4);
    assert_eq!(st4.battery, Some(90));

    // 5. Broken seq jump stops cleanly instead of decoding desynchronized garbage
    let mut broken_seq_buf = Vec::new();
    broken_seq_buf.extend_from_slice(&[40, 0, 7]);
    broken_seq_buf.extend_from_slice(&0i32.to_le_bytes());
    broken_seq_buf.extend_from_slice(&[1, 0, 0, 0]);
    append_rare(&mut broken_seq_buf, 99, 4500, 8800); // expected seq=41, got 99!
    let (_rt5, st5) = decode_data_buf(&broken_seq_buf, 1000.0);
    assert!(
        st5.is_none(),
        "broken seq continuity must halt DATA_BUF parsing"
    );
}

#[tokio::test]
async fn test_radiacode_on_reconnect_sends_device_time_and_seeds_initial_temperature() {
    let make_cmd_ok = |cmd: u16, seq: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes());
        r.extend_from_slice(&cmd.to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r
    };
    let make_vs_ok = |seq: u8, payload: &[u8]| -> Vec<u8> {
        let flen = payload.len() as u32;
        let mut r = Vec::new();
        r.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r.extend_from_slice(&flen.to_le_bytes());
        r.extend_from_slice(payload);
        r
    };
    let make_batch_temp_ok = |seq: u8, temp_c: f32| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&12u32.to_le_bytes()); // 4 header + 4 valid_mask + 4 f32 bits
        r.extend_from_slice(&0x082Au16.to_le_bytes()); // RD_VIRT_SFR_BATCH
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes()); // bit 0 valid
        r.extend_from_slice(&temp_c.to_bits().to_le_bytes());
        r
    };

    let link = Arc::new(MockLink::ble_mock("BLE:RadiaCode-110#RC-110-005340"));
    let driver = from_link(link.clone(), "RadiaCode-110#RC-110-005340");
    link.push_incoming(make_cmd_ok(Command::SetExchange as u16, 0));
    link.push_incoming(make_cmd_ok(Command::SetTime as u16, 1));
    link.push_incoming(make_cmd_ok(Command::WrVirtSfr as u16, 2)); // DEVICE_TIME = 0
    link.push_incoming(make_vs_ok(3, b"SpecFormatVersion=1\nSpecSize=1024\n"));
    link.push_incoming(make_batch_temp_ok(4, 23.6));

    driver.on_reconnect().await.unwrap();

    let sent = link.sent_packets();
    assert!(
        sent.len() >= 5,
        "on_reconnect must send SetExchange, SetTime, WrVirtSfr(DEVICE_TIME), RdVirtString(Config), and RdVirtSfrBatch, got {} packets",
        sent.len()
    );
    // Packet 2 must be WR_VIRT_SFR (0x0825) for VSFR::DEVICE_TIME (0x0504) = 0
    assert_eq!(u16::from_le_bytes([sent[2][4], sent[2][5]]), Command::WrVirtSfr as u16);
    assert_eq!(
        u32::from_le_bytes([sent[2][8], sent[2][9], sent[2][10], sent[2][11]]),
        0x0504
    );
    assert_eq!(
        u32::from_le_bytes([sent[2][12], sent[2][13], sent[2][14], sent[2][15]]),
        0
    );

    let status = driver.read_status().await.unwrap();
    assert!(
        (status.temperature - 23.6).abs() < 1e-3,
        "initial temperature from VSFR::TEMP_degC must be seeded on connect, got {}",
        status.temperature
    );
}

#[tokio::test]
async fn test_radiacode_vsfr_hardware_controls_spectrometer_and_rc410_zero() {
    use crate::device_wrapper_base::{SettingKind, SettingValue};

    let make_cmd_ok = |cmd: Command, seq: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes());
        r.extend_from_slice(&(cmd as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r
    };
    let make_vs_ok = |seq: u8, payload: &[u8]| -> Vec<u8> {
        let flen = payload.len() as u32;
        let mut r = Vec::new();
        r.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r.extend_from_slice(&flen.to_le_bytes());
        r.extend_from_slice(payload);
        r
    };
    let make_batch_reply = |seq: u8, mask: u32, words: &[u32]| -> Vec<u8> {
        let body_len = 4 + 4 + (words.len() as u32) * 4;
        let mut r = Vec::new();
        r.extend_from_slice(&body_len.to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtSfrBatch as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&mask.to_le_bytes());
        for &w in words {
            r.extend_from_slice(&w.to_le_bytes());
        }
        r
    };

    // 1. Full RadiaCode-110 spectrometer: all 19 user-facing probed VSFRs valid ((1 << 19) - 1)
    let all_19_mask: u32 = (1u32 << 19) - 1;
    let rc110_words: [u32; 19] = [
        23.5f32.to_bits(), // 0: TempDegC (0x8024)
        1,                 // 1: SoundOn (0x0522)
        0b0000_0101,       // 2: SoundCtrl (0x0520): buttons=1, clicks=0, alarms=1 (bit 2)
        1,                 // 3: VibroOn (0x0531)
        0b0000_0001,       // 4: VibroCtrl (0x0530): buttons=1, alarms=0
        1,                 // 5: LedsOn (0x0545)
        7,                 // 6: DispBrt (0x0511)
        2,                 // 7: DispOffTime (0x0513) -> "15 s"
        1,                 // 8: DispDir (0x0515) -> "Right"
        1,                 // 9: DeviceLang (0x0502) -> "English"
        1,                 // 10: DsUnits (0x8004) -> "Sv"
        0,                 // 11: CrUnits (0x8013) -> "CPS"
        0,                 // 12: UseNsvH (0x800C) -> false
        150,               // 13: DrLev1UrH (0x8000) -> 1.5 uSv/h
        500,               // 14: DrLev2UrH (0x8001) -> 5.0 uSv/h
        10_000,            // 15: DsLev1Ur (0x8014) -> 100.0 uSv
        50_000,            // 16: DsLev2Ur (0x8015) -> 500.0 uSv
        250,               // 17: CrLev1Cp10s (0x8008) -> 25.0 CPS
        1000,              // 18: CrLev2Cp10s (0x8009) -> 100.0 CPS
    ];

    let rc110_link = Arc::new(MockLink::ble_mock("BLE:RadiaCode-110#RC-110-005340"));
    let rc110 = from_link(rc110_link.clone(), "RadiaCode-110#RC-110-005340");
    rc110_link.push_incoming(make_cmd_ok(Command::SetExchange, 0));
    rc110_link.push_incoming(make_cmd_ok(Command::SetTime, 1));
    rc110_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 2));
    rc110_link.push_incoming(make_vs_ok(3, b"SpecFormatVersion=1\nSpecSize=1024\n"));
    rc110_link.push_incoming(make_batch_reply(4, all_19_mask, &rc110_words));
    rc110.on_reconnect().await.unwrap();

    let rc110_info = rc110.info();
    let schema_ids: Vec<&str> = rc110_info.settings_schema.iter().map(|d| d.id).collect();
    for expected in [
        "sound_on",
        "sound_clicks",
        "sound_buttons",
        "sound_alarms",
        "vibro_on",
        "vibro_buttons",
        "vibro_alarms",
        "leds_on",
        "display_brightness",
        "display_off_time",
        "display_direction",
        "device_language",
        "dose_units",
        "count_rate_units",
        "use_nsv_h",
        "alarm_dr_l1_usv_h",
        "alarm_dr_l2_usv_h",
        "alarm_dose_l1_usv",
        "alarm_dose_l2_usv",
        "alarm_cr_l1_cps",
        "alarm_cr_l2_cps",
        "locate_beep",
        "reset_dose",
        "power_off",
        "calibration",
    ] {
        assert!(
            schema_ids.contains(&expected),
            "RC-110 schema missing '{expected}': got {schema_ids:?}"
        );
    }
    let beep_desc = rc110_info
        .settings_schema
        .iter()
        .find(|d| d.id == "locate_beep")
        .unwrap();
    assert_eq!(beep_desc.kind, SettingKind::Action);

    // read_settings refreshes batch VSFRs and returns decoded values
    rc110_link.push_incoming(make_batch_reply(5, all_19_mask, &rc110_words));
    let vals = rc110.read_settings().await.unwrap();
    assert_eq!(vals.get("sound_on"), Some(&SettingValue::Bool(true)));
    assert_eq!(vals.get("sound_clicks"), Some(&SettingValue::Bool(false)));
    assert_eq!(vals.get("sound_buttons"), Some(&SettingValue::Bool(true)));
    assert_eq!(vals.get("sound_alarms"), Some(&SettingValue::Bool(true)));
    assert_eq!(vals.get("display_brightness"), Some(&SettingValue::Int(7)));
    assert_eq!(
        vals.get("display_off_time"),
        Some(&SettingValue::Choice("15 s".into()))
    );
    assert_eq!(
        vals.get("display_direction"),
        Some(&SettingValue::Choice("Right".into()))
    );
    assert_eq!(
        vals.get("device_language"),
        Some(&SettingValue::Choice("English".into()))
    );
    assert_eq!(
        vals.get("dose_units"),
        Some(&SettingValue::Choice("Sv".into()))
    );
    assert_eq!(
        vals.get("count_rate_units"),
        Some(&SettingValue::Choice("CPS".into()))
    );
    assert_eq!(vals.get("alarm_dr_l1_usv_h"), Some(&SettingValue::Float(1.5)));
    assert_eq!(
        vals.get("alarm_dose_l1_usv"),
        Some(&SettingValue::Float(100.0))
    );
    assert_eq!(vals.get("alarm_cr_l1_cps"), Some(&SettingValue::Float(25.0)));

    // apply_setting: enabling sound_clicks preserves sound_buttons (bit 0) and sound_alarms (bit 2) -> 0b0111
    let before = rc110_link.sent_packets().len();
    rc110_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 6));
    rc110
        .apply_setting("sound_clicks", SettingValue::Bool(true))
        .await
        .unwrap();
    let pkt_sc = &rc110_link.sent_packets()[before];
    assert_eq!(u32::from_le_bytes(pkt_sc[8..12].try_into().unwrap()), 0x0520);
    assert_eq!(u32::from_le_bytes(pkt_sc[12..16].try_into().unwrap()), 0b0111);

    // apply_setting: enabling vibro_alarms sets 0xFC without touching bit 1 (CTRL_CLICKS) -> 0xFD
    let before = rc110_link.sent_packets().len();
    rc110_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 7));
    rc110
        .apply_setting("vibro_alarms", SettingValue::Bool(true))
        .await
        .unwrap();
    let pkt_vc = &rc110_link.sent_packets()[before];
    assert_eq!(u32::from_le_bytes(pkt_vc[8..12].try_into().unwrap()), 0x0530);
    assert_eq!(u32::from_le_bytes(pkt_vc[12..16].try_into().unwrap()), 0xFD);

    // apply_setting: locate_beep (PLAY_SIGNAL = 1), reset_dose (DOSE_RESET empty), power_off (DEVICE_ON = 0)
    let before = rc110_link.sent_packets().len();
    rc110_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 8));
    rc110_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 9));
    rc110_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 10));
    rc110
        .apply_setting("locate_beep", SettingValue::Action)
        .await
        .unwrap();
    rc110
        .apply_setting("reset_dose", SettingValue::Action)
        .await
        .unwrap();
    rc110
        .apply_setting("power_off", SettingValue::Action)
        .await
        .unwrap();
    let sent = rc110_link.sent_packets();
    assert_eq!(u32::from_le_bytes(sent[before][8..12].try_into().unwrap()), 0x05E1);
    assert_eq!(u32::from_le_bytes(sent[before][12..16].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(sent[before + 1][8..12].try_into().unwrap()), 0x8007);
    assert_eq!(sent[before + 1].len(), 12, "DOSE_RESET sends 4-byte VSFR ID with no value payload");
    assert_eq!(u32::from_le_bytes(sent[before + 2][8..12].try_into().unwrap()), 0x0503);
    assert_eq!(u32::from_le_bytes(sent[before + 2][12..16].try_into().unwrap()), 0);

    // 2. RadiaCode Zero (RC-410): screenless dosimeter rejects Display bits 6..=9 (mask omits 0x03C0)
    let rc410_mask = all_19_mask & !0b0011_1100_0000;
    let mut rc410_words = Vec::new();
    for (idx, &w) in rc110_words.iter().enumerate() {
        if ((rc410_mask >> idx) & 1) != 0 {
            rc410_words.push(w);
        }
    }
    assert_eq!(rc410_words.len(), 15);

    let rc410_link = Arc::new(MockLink::ble_mock("BLE:RadiaCode Zero#RC-410-000400"));
    let rc410 = from_link(rc410_link.clone(), "RadiaCode Zero#RC-410-000400");
    rc410_link.push_incoming(make_cmd_ok(Command::SetExchange, 0));
    rc410_link.push_incoming(make_cmd_ok(Command::SetTime, 1));
    rc410_link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 2));
    rc410_link.push_incoming(make_vs_ok(3, b"DevType=RC-410\nSpecSize=0\n"));
    rc410_link.push_incoming(make_batch_reply(4, rc410_mask, &rc410_words));
    rc410.on_reconnect().await.unwrap();

    let rc410_ids: Vec<&str> = rc410
        .info()
        .settings_schema
        .iter()
        .map(|d| d.id)
        .collect();
    for supported_on_zero in [
        "sound_on",
        "vibro_on",
        "leds_on",
        "dose_units",
        "alarm_dr_l1_usv_h",
        "locate_beep",
        "reset_dose",
        "power_off",
    ] {
        assert!(
            rc410_ids.contains(&supported_on_zero),
            "RC-410 must expose '{supported_on_zero}', got {rc410_ids:?}"
        );
    }
    for omitted_on_zero in [
        "sound_volume",
        "display_brightness",
        "display_off_time",
        "display_direction",
        "display_backlight",
        "device_language",
        "calibration",
    ] {
        assert!(
            !rc410_ids.contains(&omitted_on_zero),
            "screenless RC-410 must omit '{omitted_on_zero}', got {rc410_ids:?}"
        );
    }
}

#[test]
fn test_decode_vsfr_batch_read_handles_both_dense_and_sparse_partial_masks() {
    use super::protocol::decode_vsfr_batch_read;

    // 5 requested registers, bit 2 unsupported (`valid_mask = 0b11011 = 0x1B`)
    let mask: u32 = 0b1_1011;

    // Case A: Dense 5-word response (`4 + 5 * 4 = 24` bytes) emitted by real firmware
    // (`count` u32 slots in request order, dummy word in unsupported slot 2).
    let mut dense = Vec::new();
    dense.extend_from_slice(&mask.to_le_bytes());
    for w in [10u32, 20, 0xDEAD_BEEF, 40, 50] {
        dense.extend_from_slice(&w.to_le_bytes());
    }
    let decoded_dense = decode_vsfr_batch_read(&dense, 5).unwrap();
    assert_eq!(
        decoded_dense,
        vec![Some(10), Some(20), None, Some(40), Some(50)],
        "dense RD_VIRT_SFR_BATCH payload must not shift registers after an unsupported 0-bit"
    );

    // Case B: Sparse 4-word response (`4 + popcount(mask) * 4 = 20` bytes)
    let mut sparse = Vec::new();
    sparse.extend_from_slice(&mask.to_le_bytes());
    for w in [10u32, 20, 40, 50] {
        sparse.extend_from_slice(&w.to_le_bytes());
    }
    let decoded_sparse = decode_vsfr_batch_read(&sparse, 5).unwrap();
    assert_eq!(
        decoded_sparse,
        vec![Some(10), Some(20), None, Some(40), Some(50)],
        "sparse RD_VIRT_SFR_BATCH payload must unpack valid words into matching bit positions"
    );
}

#[tokio::test]
async fn test_radiacode_subword_extraction_omits_sound_vol_and_verifies_language_write() {
    use crate::device_wrapper_base::SettingValue;

    let make_cmd_ok = |cmd: Command, seq: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes());
        r.extend_from_slice(&(cmd as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r
    };
    let make_vs_ok = |seq: u8, payload: &[u8]| -> Vec<u8> {
        let flen = payload.len() as u32;
        let mut r = Vec::new();
        r.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r.extend_from_slice(&flen.to_le_bytes());
        r.extend_from_slice(payload);
        r
    };
    let make_batch_reply = |seq: u8, mask: u32, words: &[u32]| -> Vec<u8> {
        let body_len = 4 + 4 + (words.len() as u32) * 4;
        let mut r = Vec::new();
        r.extend_from_slice(&body_len.to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtSfrBatch as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&mask.to_le_bytes());
        for &w in words {
            r.extend_from_slice(&w.to_le_bytes());
        }
        r
    };

    // High-byte / high-halfword firmware layout (`<3xB` / `<2xH`):
    // 19 genuine user-facing probed VSFRs (no internal `SOUND_VOL` 0x0521 or `DISP_BACKLT_ON` 0x0516).
    let all_19_mask: u32 = (1u32 << 19) - 1;
    let high_byte_words: [u32; 19] = [
        22.5f32.to_bits(), // 0: TempDegC (0x8024)
        0x0100_0000,       // 1: SoundOn = true (high byte)
        0x0005_0000,       // 2: SoundCtrl = buttons(1) | alarms(4) (high halfword)
        0x0100_0000,       // 3: VibroOn = true (high byte)
        0x0100_0000,       // 4: VibroCtrl = buttons(1) (high byte)
        0x0100_0000,       // 5: LedsOn = true (high byte)
        0x0700_0000,       // 6: DispBrt = 7 (high byte)
        2,                 // 7: DispOffTime = "15 s"
        0x0100_0000,       // 8: DispDir = "Right" (high byte)
        0x0100_0000,       // 9: DeviceLang = "English" (high byte — must NOT decode as "Russian"!)
        0x0100_0000,       // 10: DsUnits = "Sv"
        0x0000_0000,       // 11: CrUnits = "CPS"
        0x0000_0000,       // 12: UseNsvH = false
        100,               // 13: DrLev1UrH
        200,               // 14: DrLev2UrH
        10_000,            // 15: DsLev1Ur
        20_000,            // 16: DsLev2Ur
        150,               // 17: CrLev1Cp10s
        300,               // 18: CrLev2Cp10s
    ];

    let link = Arc::new(MockLink::ble_mock("BLE:RadiaCode-103G#RC-103G-001618"));
    let driver = from_link(link.clone(), "RadiaCode-103G#RC-103G-001618");
    link.push_incoming(make_cmd_ok(Command::SetExchange, 0));
    link.push_incoming(make_cmd_ok(Command::SetTime, 1));
    link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 2));
    link.push_incoming(make_vs_ok(3, b"SpecFormatVersion=1\nSpecSize=1024\n"));
    link.push_incoming(make_batch_reply(4, all_19_mask, &high_byte_words));
    driver.on_reconnect().await.unwrap();

    let schema_ids: Vec<&str> = driver.info().settings_schema.iter().map(|d| d.id).collect();
    assert!(
        !schema_ids.contains(&"sound_volume"),
        "internal piezo trim VSFR SOUND_VOL (0x0521) must not be exposed as a 0..=3 user slider"
    );
    assert!(
        !schema_ids.contains(&"display_backlight"),
        "transient DISP_BACKLT_ON (0x0516) must not be exposed in settings_schema"
    );

    link.push_incoming(make_batch_reply(5, all_19_mask, &high_byte_words));
    let vals = driver.read_settings().await.unwrap();
    assert_eq!(
        vals.get("device_language"),
        Some(&SettingValue::Choice("English".into())),
        "0x0100_0000 in DEVICE_LANG must decode as English, not Russian"
    );
    assert_eq!(vals.get("display_brightness"), Some(&SettingValue::Int(7)));
    assert_eq!(
        vals.get("display_direction"),
        Some(&SettingValue::Choice("Right".into()))
    );
    assert_eq!(vals.get("sound_buttons"), Some(&SettingValue::Bool(true)));
    assert_eq!(vals.get("sound_alarms"), Some(&SettingValue::Bool(true)));
    assert_eq!(vals.get("vibro_buttons"), Some(&SettingValue::Bool(true)));

    // Switching language to Russian: if 4-byte WR_VIRT_SFR leaves readback at 1, driver falls back
    // to WR_VIRT_SFR_BATCH (0x082B) and succeeds once readback confirms 0 ("Russian").
    link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 6)); // WR_VIRT_SFR acks retcode=1
    link.push_incoming(make_batch_reply(7, 1, &[1])); // Readback still 1 (ignored 4-byte WR_VIRT_SFR)
    link.push_incoming(make_cmd_ok(Command::WrVirtSfrBatch, 8)); // WR_VIRT_SFR_BATCH acks valid_mask=1
    link.push_incoming(make_batch_reply(9, 1, &[0])); // Readback now 0 ("Russian"!)
    driver
        .apply_setting("device_language", SettingValue::Choice("Russian".into()))
        .await
        .expect("fallback to WR_VIRT_SFR_BATCH must apply language change");
}

#[tokio::test]
async fn test_radiacode_read_settings_omits_uninitialized_calibration_and_quantizes_f32_writes() {
    use crate::device_wrapper_base::SettingValue;

    let make_cmd_ok = |cmd: Command, seq: u8| -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&8u32.to_le_bytes());
        r.extend_from_slice(&(cmd as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r
    };
    let make_vs_ok = |seq: u8, payload: &[u8]| -> Vec<u8> {
        let flen = payload.len() as u32;
        let mut r = Vec::new();
        r.extend_from_slice(&(4 + 8 + flen).to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtString as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&1u32.to_le_bytes());
        r.extend_from_slice(&flen.to_le_bytes());
        r.extend_from_slice(payload);
        r
    };
    let make_batch_reply = |seq: u8, mask: u32, words: &[u32]| -> Vec<u8> {
        let body_len = 4 + 4 + (words.len() as u32) * 4;
        let mut r = Vec::new();
        r.extend_from_slice(&body_len.to_le_bytes());
        r.extend_from_slice(&(Command::RdVirtSfrBatch as u16).to_le_bytes());
        r.push(0x00);
        r.push(0x80 | seq);
        r.extend_from_slice(&mask.to_le_bytes());
        for &w in words {
            r.extend_from_slice(&w.to_le_bytes());
        }
        r
    };

    let link = Arc::new(MockLink::ble_mock("BLE:RadiaCode-103#RC-103-011143"));
    let driver = from_link(link.clone(), "RadiaCode-103#RC-103-011143");
    let mask_sound_only = 1u32 << 1; // SoundOn
    link.push_incoming(make_cmd_ok(Command::SetExchange, 0));
    link.push_incoming(make_cmd_ok(Command::SetTime, 1));
    link.push_incoming(make_cmd_ok(Command::WrVirtSfr, 2));
    link.push_incoming(make_vs_ok(3, b"SpecFormatVersion=1\nSpecSize=1024\n"));
    link.push_incoming(make_batch_reply(4, mask_sound_only, &[1]));
    driver.on_reconnect().await.unwrap();

    // Before `read_spectrum` or `set_calibration` has observed hardware coefficients,
    // `read_settings` must NOT emit a synthetic `[0.0, 1.0, 0.0]` polynomial that would
    // later flicker to real `[a2, a1, a0]` after the first spectrum poll.
    link.push_incoming(make_batch_reply(5, mask_sound_only, &[1]));
    let initial_settings = driver.read_settings().await.unwrap();
    assert!(
        !initial_settings.contains_key("calibration"),
        "uninitialized calibration must be omitted until read from hardware, got {initial_settings:?}"
    );

    // Writing high-precision f64 coefficients caches the exact f32-rounded values written to
    // hardware so `read_settings` and subsequent `read_spectrum` snapshots never drift.
    let mut wr_cal_ok = Vec::new();
    wr_cal_ok.extend_from_slice(&8u32.to_le_bytes());
    wr_cal_ok.extend_from_slice(&(Command::WrVirtString as u16).to_le_bytes());
    wr_cal_ok.push(0x00);
    wr_cal_ok.push(0x80 | 6);
    wr_cal_ok.extend_from_slice(&1u32.to_le_bytes());
    link.push_incoming(wr_cal_ok);

    let input_coeffs = [0.001_234_567_89, 2.987_654_321, -4.123_456_789];
    driver.set_calibration(&input_coeffs).await.unwrap();

    link.push_incoming(make_batch_reply(7, mask_sound_only, &[1]));
    let after_write = driver.read_settings().await.unwrap();
    let expected_quantized = vec![
        f64::from(input_coeffs[0] as f32),
        f64::from(input_coeffs[1] as f32),
        f64::from(input_coeffs[2] as f32),
    ];
    assert_eq!(
        after_write.get("calibration"),
        Some(&SettingValue::CalibrationPoly(expected_quantized))
    );
}

mod prop_tests {
    use super::super::protocol::{decode_data_buf, decode_spectrum, encode_request};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn prop_radiacode_decoders_never_panic_on_arbitrary_bytes(
            bytes in prop::collection::vec(any::<u8>(), 0..256)
        ) {
            drop(decode_data_buf(&bytes, 1_700_000_000.0));
            drop(decode_spectrum(&bytes, 0));
            drop(decode_spectrum(&bytes, 1));
        }

        #[test]
        fn prop_radiacode_encode_request_has_valid_header_and_length(
            cmd in any::<u16>(),
            seq in 0_u8..32_u8,
            payload in prop::collection::vec(any::<u8>(), 0..64),
        ) {
            let frame = encode_request(cmd, seq, &payload);
            prop_assert_eq!(frame.len(), 8 + payload.len());
            let body_len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
            prop_assert_eq!(body_len, 4 + payload.len());
        }
    }
}
