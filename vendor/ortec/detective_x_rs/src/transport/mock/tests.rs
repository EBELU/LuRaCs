//! Unit tests for the stateful USB and HTTP mock transports.

use super::*;
use crate::error::DetectiveXError;
use crate::transport::{DetectiveUsbVariant, HttpMethod, HttpTransport as _, UsbTransport as _};
use crate::types::{AcquisitionMode, ROI_BIT, RetryPolicy};

fn fs_cmd(cmd: u16, rx_len: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    out.extend_from_slice(&cmd.to_le_bytes());
    out.extend_from_slice(&rx_len.to_le_bytes());
    out
}

fn fs_cmd_u32(cmd: u16, rx_len: u16, arg: u32) -> Vec<u8> {
    let mut out = fs_cmd(cmd, rx_len);
    out.extend_from_slice(&arg.to_be_bytes());
    out
}

fn hs_req(start: u32, count: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out
}

#[tokio::test]
async fn mock_usb_check_for_usb_models_all_variants_and_stale_drain() {
    // Detective-X (PID 0x003F): 5-byte probe with stale packet drain first.
    let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
    dx.inject_stale_raw_fs_packet(vec![0xDE, 0xAD, 0xBE, 0xEF]);
    dx.raw_fs_write(&[0x01, 0x9E, 0x00, 0xFF, 0x00])
        .await
        .unwrap();
    let stale = dx.raw_fs_read(256).await.unwrap();
    assert_eq!(stale, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    // Retry with attempt = 1 -> rx_len = 0xFE
    let drain = dx.raw_fs_read(256).await.unwrap();
    assert_eq!(drain.len(), 0xFF);
    dx.raw_fs_write(&[0x01, 0x9E, 0x00, 0xFE, 0x00])
        .await
        .unwrap();
    let synced = dx.raw_fs_read(256).await.unwrap();
    assert_eq!(synced.len(), 0xFE);
    assert_eq!(synced.get(2..5), Some(b"DET".as_slice()));

    // All 6 legacy Detective-family variants use 10-byte probe without dev_seg.
    for variant in DetectiveUsbVariant::ALL {
        if variant.uses_detective_x_framing() {
            continue;
        }
        let mut mock = MockUsbTransport::new(variant);
        let mut probe = [0_u8; 10];
        if let Some(hdr) = probe.get_mut(0..4) {
            hdr.copy_from_slice(&[0x9E, 0x00, 0xFF, 0x00]);
        }
        mock.raw_fs_write(&probe).await.unwrap();
        let rx = mock.raw_fs_read(256).await.unwrap();
        assert_eq!(rx.len(), 0xFF);
        assert_eq!(rx.get(2..5), Some(b"DET".as_slice()));
    }
}

#[tokio::test]
async fn mock_usb_supports_pha_views_list_sample_telemetry_and_fs_fallback() {
    let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
    dx.set_pha_view0(&[10, 0x14_u32 | ROI_BIT, 30]);
    dx.set_pha_view1(&[100, 200, 300]);

    // View 0 HS readout
    let v0 = dx.hs_dialog(&hs_req(0, 3), 12).await.unwrap();
    assert_eq!(
        v0,
        [
            10_u32.to_le_bytes(),
            (0x14_u32 | ROI_BIT).to_le_bytes(),
            30_u32.to_le_bytes()
        ]
        .concat()
    );
    // View 1 (+0x4000) HS readout
    let v1 = dx.hs_dialog(&hs_req(0x4000, 3), 12).await.unwrap();
    assert_eq!(
        v1,
        [
            100_u32.to_le_bytes(),
            200_u32.to_le_bytes(),
            300_u32.to_le_bytes()
        ]
        .concat()
    );

    // SetData (0x014E) 260 B fixed TX writeback
    let mut set_data = Vec::with_capacity(260);
    set_data.extend_from_slice(&0x014E_u16.to_le_bytes());
    set_data.extend_from_slice(&0x0002_u16.to_le_bytes());
    set_data.extend_from_slice(&5_u32.to_be_bytes());
    set_data.extend_from_slice(&2_u32.to_be_bytes());
    set_data.extend_from_slice(&777_u32.to_be_bytes());
    set_data.extend_from_slice(&888_u32.to_be_bytes());
    set_data.resize(260, 0);
    let ack = dx.fs_dialog(&set_data, 2).await.unwrap();
    assert_eq!(ack, vec![0x00, 0x00]);
    assert_eq!(dx.pha_memory().get(5).copied(), Some(777));
    assert_eq!(dx.pha_memory().get(6).copied(), Some(888));

    // List Mode FIFO
    dx.push_list_events(&[0x0000_1111, 0x8000_2222]);
    drop(dx.fs_dialog(&fs_cmd(0x01A8, 2), 2).await.unwrap()); // SET_MODE_LIST
    assert_eq!(dx.operating_mode(), AcquisitionMode::List);
    let list_bytes = dx.hs_dialog(&hs_req(0, 4), 16).await.unwrap();
    assert_eq!(
        list_bytes,
        [0x0000_1111_u32.to_le_bytes(), 0x8000_2222_u32.to_le_bytes()].concat()
    );

    // CoolerStatus (196 B), VMON3 (94 B), HPRDS (47 B)
    let cooler = dx
        .fs_dialog(&fs_cmd_u32(0x01CB, 198, 9), 198)
        .await
        .unwrap();
    assert_eq!(cooler.len(), 198);
    assert_eq!(cooler.get(0..2), Some([0, 0].as_slice()));
    let vmon3 = dx.fs_dialog(&fs_cmd_u32(0x01CB, 96, 3), 96).await.unwrap();
    assert_eq!(vmon3.len(), 96);
    let hprds = dx.fs_dialog(&fs_cmd_u32(0x01CC, 49, 0), 49).await.unwrap();
    assert_eq!(hprds.len(), 49);

    // Original Detective (PID 0x0010): rejects hs_dialog, supports FS QueryData 0x00BB.
    let mut det = MockUsbTransport::new(DetectiveUsbVariant::Detective);
    det.set_pha_view0(&[1, 2, 3, 4]);
    assert!(matches!(
        det.hs_dialog(&hs_req(0, 4), 16).await,
        Err(DetectiveXError::UnsupportedFeature {
            model: "Detective",
            ..
        })
    ));
    let mut qd = fs_cmd(0x00BB, 20);
    qd.extend_from_slice(&0_u32.to_be_bytes());
    qd.extend_from_slice(&4_u32.to_be_bytes());
    let fs_data = det.fs_dialog(&qd, 20).await.unwrap();
    assert_eq!(fs_data.get(0..4), Some([0, 0, 0, 0].as_slice()));
    let mut words = fs_data.chunks_exact(4);
    assert_eq!(words.next(), Some([0, 0, 0, 0].as_slice()));
    let first_word: [u8; 4] = words.next().unwrap().try_into().unwrap();
    let fourth_word: [u8; 4] = words.last().unwrap().try_into().unwrap();
    assert_eq!(u32::from_le_bytes(first_word), 1);
    assert_eq!(u32::from_le_bytes(fourth_word), 4);

    // Fault injection
    det.inject_next_error(DetectiveXError::Usb("simulated stall".to_owned()));
    assert!(matches!(
        det.fs_dialog(&fs_cmd(0x0083, 6), 6).await,
        Err(DetectiveXError::Usb(_))
    ));

    // CRM index 3 is allowed on Detective-X / Detective-X Board and rejected on legacy PIDs.
    let crm3_dx = dx.fs_dialog(&fs_cmd_u32(0x0066, 6, 3), 6).await.unwrap();
    assert_eq!(crm3_dx.get(0..2), Some([0x00, 0x00].as_slice()));
    let crm3_det = det.fs_dialog(&fs_cmd_u32(0x0066, 6, 3), 6).await.unwrap();
    assert_eq!(crm3_det.get(0..2), Some([0x83, 0x80].as_slice()));

    // Sample/InSight HS readout on Detective-X
    dx.set_sample_waveform(vec![0x0000_0064, 0xFFFF_FF9C]);
    drop(dx.fs_dialog(&fs_cmd(0x0044, 2), 2).await.unwrap()); // SET_MODE_SAMPLE
    let sample_bytes = dx.hs_dialog(&hs_req(0, 2), 8).await.unwrap();
    assert_eq!(
        sample_bytes,
        [0x0000_0064_u32.to_le_bytes(), 0xFFFF_FF9C_u32.to_le_bytes()].concat()
    );
}

#[tokio::test]
async fn mock_http_simulates_status_calibration_and_acq_endpoints() {
    let http = MockHttpTransport::new("10.0.0.42/");
    assert_eq!(http.base_url(), "http://10.0.0.42");

    // GET instrumentStatus
    let st = http
        .request(
            HttpMethod::Get,
            "/remote/v1/instrumentStatus",
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
    assert_eq!(st.status, 200);
    let st_json: serde_json::Value = serde_json::from_slice(&st.body).unwrap();
    assert_eq!(
        st_json
            .get("InstrumentStatus")
            .and_then(|val| val.get("Battery")),
        Some(&serde_json::json!(87.6_f64))
    );
    assert_eq!(
        st_json
            .get("InstrumentStatus")
            .and_then(|val| val.get("CrystalTemperature")),
        Some(&serde_json::json!(85.15_f64))
    );

    // GET calibration -> 200, then None -> 404
    let cal = http
        .request(
            HttpMethod::Get,
            "/remote/v1/calibration",
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
    assert_eq!(cal.status, 200);
    http.set_calibration_coefficients(None);
    let cal_missing = http
        .request(
            HttpMethod::Get,
            "/remote/v1/calibration",
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
    assert_eq!(cal_missing.status, 404);

    // PUT start -> 200, second start -> 409, clear -> zeros spectrum
    let start1 = http
        .request(
            HttpMethod::Put,
            "/remote/v1/remote/acq/start",
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap();
    assert_eq!(start1.status, 200);
    assert!(http.is_acquiring());

    let start2 = http
        .request(
            HttpMethod::Put,
            "/remote/v1/remote/acq/start",
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap();
    assert_eq!(start2.status, 409);

    let clear = http
        .request(
            HttpMethod::Put,
            "/remote/v1/remote/acq/clear",
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap();
    assert_eq!(clear.status, 200);
    let spec = http
        .request(
            HttpMethod::Get,
            "/remote/v1/measurement/spectrum",
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
    let spec_json: serde_json::Value = serde_json::from_slice(&spec.body).unwrap();
    assert_eq!(
        spec_json
            .get("Measurement")
            .and_then(|val| val.get("Spectrum"))
            .and_then(|val| val.get("LiveTime")),
        Some(&serde_json::json!("PT0S"))
    );
    assert_eq!(http.requests().len(), 7);
}

#[tokio::test]
async fn mock_http_simulates_dose_and_503_fault_injection() {
    let http = MockHttpTransport::new("10.0.0.42/");

    // Transient 503 injection
    http.inject_transient_503();
    let err = http
        .request(
            HttpMethod::Get,
            "/remote/v1/measurement/doseCountRate",
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        DetectiveXError::Http {
            status: Some(503),
            retryable: true,
            ..
        }
    ));

    // Subsequent doseCountRate succeeds
    let dose = http
        .request(
            HttpMethod::Get,
            "/remote/v1/measurement/doseCountRate",
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
    assert_eq!(dose.status, 200);
    let dose_json: serde_json::Value = serde_json::from_slice(&dose.body).unwrap();
    let entries = dose_json
        .get("Measurement")
        .and_then(|val| val.get("CountDoseData"))
        .and_then(serde_json::Value::as_array)
        .unwrap();
    assert_eq!(
        entries.first().and_then(|val| val.get("DetectorType")),
        Some(&serde_json::json!("Gamma"))
    );
    assert_eq!(
        entries.get(1).and_then(|val| val.get("DetectorType")),
        Some(&serde_json::json!("Neutron"))
    );
    assert_eq!(http.requests().len(), 2);
}
