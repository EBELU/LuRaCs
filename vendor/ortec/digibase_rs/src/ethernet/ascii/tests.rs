use crate::ascii_common::{format_c, format_d, format_g};
use crate::error::DigiBaseError;
use crate::ethernet::DigiBaseE;
use crate::ethernet::registers::REG_SHAPING_RISETIME;
use crate::transport::MockEthernetTransport;

use super::table::{CMD_CLOSE_FILE_FLASH, CMD_OPEN_FILE_FLASH, CMD_SET_PZ};

#[tokio::test]
async fn show_features_and_version_match_protocol_spec() {
    let mut mock = MockEthernetTransport::new();
    mock.set_version_string("DBAE-012");
    let client = DigiBaseE::from_transport(mock);

    let feat = client.send_ascii("SHOW_FEATURES").await.unwrap();
    assert!(feat.is_ok());
    assert_eq!(feat.status, "%000000069");
    assert_eq!(
        feat.data.as_deref(),
        Some("FEATURES 02150635837 01636499468 02712145152 00000528392")
    );

    let ver = client.send_ascii("SHOW_VERSION").await.unwrap();
    assert_eq!(ver.data.as_deref(), Some("$FDBAE-012"));
    let logic = client.send_ascii("SHOW_VERSION_LOGIC").await.unwrap();
    assert_eq!(logic.data.as_deref(), Some("$FFPGA version=1"));
}

#[tokio::test]
async fn hv_disabled_vs_enabled_and_conversion_gain_shaping_fine_gain() {
    let mock = MockEthernetTransport::new();
    let client = DigiBaseE::from_transport(mock);

    // SET_HV while disabled stages target without energizing DAC
    assert!(client.send_ascii("SET_HV 500").await.unwrap().is_ok());
    assert_eq!(client.inner.lock().await.transport.hv_dac(), 0);
    assert!(client.send_ascii("ENABLE_HV").await.unwrap().is_ok());
    assert_eq!(client.inner.lock().await.transport.hv_dac(), 427);
    // SET_HV while enabled writes DAC immediately
    assert!(client.send_ascii("SET_HV 1170").await.unwrap().is_ok());
    assert_eq!(client.inner.lock().await.transport.hv_dac(), 1000);

    // Conversion gain
    assert!(
        client
            .send_ascii("SET_GAIN_CONVERSION 1024")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_GAIN_CONVERSION")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_c(1024).as_str())
    );

    // Trapezoidal shaping + VERIFY_SHAPING_* + rejected SET_SHAPING
    let rise_round = client
        .send_ascii("SET_SHAPING_RISETIME 1.01")
        .await
        .unwrap();
    assert!(rise_round.is_ok());
    assert_eq!(rise_round.status, "%000064079");
    let rise_exact = client
        .send_ascii("SET_SHAPING_RISETIME 1.20")
        .await
        .unwrap();
    assert_eq!(rise_exact.status, "%000000069");

    let flat_exact = client.send_ascii("SET_SHAPING_FLATTOP 0.80").await.unwrap();
    assert_eq!(flat_exact.status, "%000000069");

    assert_eq!(
        client
            .send_ascii("VERIFY_SHAPING_RISETIME 1.00 1")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("SHAP_RISE 000000000001.04")
    );
    assert_eq!(
        client
            .send_ascii("VERIFY_SHAPING_FLATTOP 0.60 -1")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("SHAP_FLAT 000000000000.56")
    );
    assert_eq!(
        client.send_ascii("SET_SHAPING 2").await.unwrap().status,
        "%131129086"
    );

    // Fine gain + VERIFY_GAIN_FINE
    let fg_exact = client.send_ascii("SET_GAIN_FINE 0.5").await.unwrap();
    assert_eq!(fg_exact.status, "%000000069");
    let fg_round = client.send_ascii("SET_GAIN_FINE 0.3333").await.unwrap();
    assert_eq!(fg_round.status, "%000064079");
    let vfg = client.send_ascii("VERIFY_GAIN_FINE 0.5").await.unwrap();
    assert_eq!(vfg.data.as_deref(), Some("GAIN_FINE 0000000000000.5"));
}

#[tokio::test]
async fn presets_rois_view_and_set_data_preserve_roi_bits() {
    let mut mock = MockEthernetTransport::new();
    mock.set_pha_channel(10, 100);
    mock.set_pha_channel(11, 200);
    let client = DigiBaseE::from_transport(mock);

    // Integral & Peak presets
    assert!(
        client
            .send_ascii("SET_INTEGRAL_PRESET 50000")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_INTEGRAL_PRESET")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_g(50000).as_str())
    );
    assert!(
        client
            .send_ascii("SET_PEAK_PRESET 2500")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_PEAK_PRESET")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_g(2500).as_str())
    );

    // ROIs + SET_DATA preserving ROI bit 31!
    assert!(client.send_ascii("SET_ROI 10 2").await.unwrap().is_ok());
    assert_eq!(
        client.send_ascii("SHOW_ROI").await.unwrap().data.as_deref(),
        Some(format_d(10, 2).as_str())
    );
    assert!(
        client
            .send_ascii("SET_DATA 10 2 777")
            .await
            .unwrap()
            .is_ok()
    );
    let spec = client
        .acquisition()
        .read_spectrum_range(10, 3)
        .await
        .unwrap();
    assert_eq!(spec.counts, vec![777, 777, 0]);
    assert_eq!(spec.roi_flags, vec![true, true, false]);

    assert!(client.send_ascii("CLEAR_ROI 10 2").await.unwrap().is_ok());
    assert_eq!(
        client.send_ascii("SHOW_ROI").await.unwrap().data.as_deref(),
        Some(format_d(0, 0).as_str())
    );

    // View
    assert!(client.send_ascii("SET_VIEW 1").await.unwrap().is_ok());
    assert_eq!(
        client
            .send_ascii("SHOW_VIEW")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_g(1).as_str())
    );
}

#[tokio::test]
async fn dio_telemetry_register_passthrough_and_error_codes() {
    let mut mock = MockEthernetTransport::new();
    mock.set_det_temp_raw(256); // ~23.4626 C
    mock.set_pcb_temp_raw(0x0C80); // 25.00 C
    mock.set_reg_u16(0x3000, 0x0020); // digital input high
    let client = DigiBaseE::from_transport(mock);

    // DIO
    assert_eq!(
        client
            .send_ascii("SHOW_INPUT")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_c(1).as_str())
    );
    assert!(client.send_ascii("SET_OUTPUT 1").await.unwrap().is_ok());
    assert_eq!(
        client
            .send_ascii("SHOW_OUTPUT")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_c(1).as_str())
    );

    // Telemetry & Registers
    let dt = client
        .send_ascii("SHOW_DETECTOR_TEMPERATURE")
        .await
        .unwrap();
    assert!(dt.data.as_deref().unwrap().starts_with("DET_TEMP "));
    let bt = client.send_ascii("SHOW_PCB_TEMPERATURE").await.unwrap();
    assert_eq!(bt.data.as_deref(), Some("$F25.00"));
    let reg = client
        .send_ascii(&format!("SHOW_REGISTER {REG_SHAPING_RISETIME}"))
        .await
        .unwrap();
    assert_eq!(reg.data.as_deref(), Some("REGISTER 00000000025"));

    // Passthrough DDCmd0 / DDCmd1: OPEN_FILE_FLASH (0x0022), CLOSE_FILE_FLASH (0x0009), SET_PZADJUST (0x0046)
    client.inner.lock().await.transport.clear_exchanges();
    assert!(client.send_ascii("OPEN_FILE_FLASH").await.unwrap().is_ok());
    assert!(
        client
            .send_ascii("CLOSE_FILE_FLASH 1")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("SET_PZADJUST 1234")
            .await
            .unwrap()
            .is_ok()
    );
    {
        let ex = client.inner.lock().await.transport.exchanges().to_vec();
        assert_eq!(ex.len(), 3, "expected 3 exchanges");
        let mut ex_iter = ex.iter();
        let ex0 = ex_iter.next().unwrap();
        let ex1 = ex_iter.next().unwrap();
        let ex2 = ex_iter.next().unwrap();
        let empty_bytes: [u8; 0] = [];
        assert_eq!(ex0.cmd_id, CMD_OPEN_FILE_FLASH);
        assert_eq!(ex0.payload, empty_bytes);
        assert_eq!(ex1.cmd_id, CMD_CLOSE_FILE_FLASH);
        assert_eq!(ex1.payload, 1_u32.to_be_bytes());
        assert_eq!(ex2.cmd_id, CMD_SET_PZ);
        assert_eq!(ex2.payload, 1234_u32.to_be_bytes());
    }

    // Error codes: %129001082 unrecognized, %131129086 invalid range, %131133081 wrong arg count
    assert_eq!(
        client.send_ascii("BOGUS_CMD").await.unwrap().status,
        "%129001082"
    );
    assert_eq!(
        client.send_ascii("SET_HV 5000").await.unwrap().status,
        "%131129086"
    );
    assert_eq!(
        client.send_ascii("SET_ROI 10").await.unwrap().status,
        "%131133081"
    );
}

#[tokio::test]
async fn counters_presets_and_stabilizers_guards() {
    let client = DigiBaseE::from_transport(MockEthernetTransport::new());

    // Live/True set & show (20 ms ticks <-> 10 ms hardware registers)
    assert!(client.send_ascii("SET_LIVE 50").await.unwrap().is_ok());
    assert!(client.send_ascii("SET_TRUE 60").await.unwrap().is_ok());
    assert_eq!(
        client.send_ascii("SH_LI").await.unwrap().data.as_deref(),
        Some(format_g(50).as_str())
    );
    assert_eq!(
        client.send_ascii("SH_TR").await.unwrap().data.as_deref(),
        Some(format_g(60).as_str())
    );
    assert!(
        client
            .send_ascii("SET_LIVE_PRESET 100")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_LIVE_REMAINING")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_g(50).as_str())
    );

    // Stabilizer active guard (%131136084)
    assert!(
        client
            .send_ascii("SET_GAIN_CHANNEL 500")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("SET_GAIN_WIDTH 11")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("ENABLE_GAIN_STABILIZATION")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SET_GAIN_CHANNEL 400")
            .await
            .unwrap()
            .status,
        "%131136084"
    );
    assert!(
        client
            .send_ascii("INITIALIZE_GAIN_STABILIZATION")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_GAIN_STABILIZATION")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("$IF")
    );
}

#[tokio::test]
async fn gate_pur_insight_crm_window_device_and_flash_save() {
    let mut mock = MockEthernetTransport::new();
    mock.set_reg_u32(0x0100, 12345); // CRM
    let client = DigiBaseE::from_transport(mock);

    // Gate, PUR, InSight controls, CRM, Window, Device, Segment, Flash SAVE
    assert!(client.send_ascii("SET_GATE 3").await.unwrap().is_ok());
    assert_eq!(
        client
            .send_ascii("SHOW_GATE")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("$F3CoinGate")
    );
    assert!(client.send_ascii("ENABLE_PUR").await.unwrap().is_ok());
    assert_eq!(
        client.send_ascii("SHOW_PUR").await.unwrap().data.as_deref(),
        Some("$IT")
    );
    assert!(
        client
            .send_ascii("SET_TRIGGER_SAMPLE 2")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_TRIGGER_SAMPLE")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("$F2PKD")
    );
    assert!(
        client
            .send_ascii("SET_ROI_SAMPLE 128")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_ROI_SAMPLE")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_c(128).as_str())
    );
    assert_eq!(
        client.send_ascii("SHOW_CRM").await.unwrap().data.as_deref(),
        Some("CRM 00000012345")
    );
    assert!(
        client
            .send_ascii("SET_WINDOW 50 100")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_WINDOW")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_d(50, 100).as_str())
    );
    assert_eq!(
        client
            .send_ascii("SHOW_DEVICE")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("$A001246")
    );
    assert_eq!(
        client
            .send_ascii("SHOW_SEGMENT")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("$A001246")
    );
    assert!(client.send_ascii("SAVE").await.unwrap().is_ok());
    assert_eq!(client.inner.lock().await.transport.flash_commit_count(), 1);
}

#[tokio::test]
async fn overflow_preset_auto_pz_blr_and_busy_guards() {
    let client = DigiBaseE::from_transport(MockEthernetTransport::new());

    // Overflow preset & auto PZ/BLR passthroughs
    assert!(
        client
            .send_ascii("ENABLE_OVERFLOW_PRESET")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("DISABLE_OVERFLOW_PRESET")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("ENABLE_PZADJUST_AUTOMATIC")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("DISABLE_PZADJUST_AUTOMATIC")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("ENABLE_BLRESTORE_AUTOMATIC")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("DISABLE_BLRESTORE_AUTOMATIC")
            .await
            .unwrap()
            .is_ok()
    );

    // Busy guard (%131135083) while acquiring
    assert!(client.send_ascii("START").await.unwrap().is_ok());
    assert_eq!(
        client.send_ascii("CLEAR_ALL").await.unwrap().status,
        "%131135083"
    );
    assert!(client.send_ascii("STOP").await.unwrap().is_ok());
    assert!(client.send_ascii("CLEAR_ALL").await.unwrap().is_ok());
}

#[tokio::test]
async fn window_clamping_and_gain_adjustment() {
    let mut mock = MockEthernetTransport::new();
    mock.set_pha_channel(50, 100);
    mock.set_pha_channel(51, 200);
    mock.set_pha_channel(100, 999);
    let client = DigiBaseE::from_transport(mock);

    // 1. SHOW_INTEGRAL 2048 0 returns Ok(%131129086), NOT Err!
    let bad_span = client.send_ascii("SHOW_INTEGRAL 2048 0").await.unwrap();
    assert!(!bad_span.is_ok());
    assert_eq!(bad_span.status, "%131129086");

    // 2. 0-arg SHOW_INTEGRAL falls back to session window when no ROIs are marked,
    //    and SET_WINDOW clamps when conversion gain shrinks.
    assert!(client.send_ascii("SET_WINDOW 50 10").await.unwrap().is_ok());
    assert_eq!(
        client
            .send_ascii("SHOW_INTEGRAL")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_g(300).as_str())
    );
    assert!(
        client
            .send_ascii("SET_WINDOW 200 100")
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        client
            .send_ascii("SET_GAIN_CONVERSION 256")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client
            .send_ascii("SHOW_WINDOW")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_d(200, 56).as_str())
    );

    // 3. SET_GAIN_ADJUSTMENT preserves SHOW_GAIN_FINE (0x3106) and updates SHOW_GAIN_ADJUSTMENT!
    assert!(
        client
            .send_ascii("SET_GAIN_FINE 0.8")
            .await
            .unwrap()
            .is_ok()
    );
    let fg_before = client.send_ascii("SHOW_GAIN_FINE").await.unwrap().data;
    assert!(
        client
            .send_ascii("SET_GAIN_ADJUSTMENT -10")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        client.send_ascii("SHOW_GAIN_FINE").await.unwrap().data,
        fg_before
    );
    assert_eq!(
        client
            .send_ascii("SHOW_GAIN_ADJUSTMENT")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("GAIN_ADJ -0000000010")
    );
}

#[tokio::test]
async fn threshold_sample_formatting_and_rounding() {
    let client = DigiBaseE::from_transport(MockEthernetTransport::new());

    // 4. SET_THRESHOLD_SAMPLE (normalized fractional negative, integer negative, rounding warning)
    //    and SHOW_THRESHOLD_SAMPLE (0x0097)
    let t_frac = client
        .send_ascii("SET_THRESHOLD_SAMPLE -0.25")
        .await
        .unwrap();
    assert!(t_frac.is_ok());
    assert_eq!(t_frac.status, "%000000069");
    assert_eq!(
        client
            .send_ascii("SHOW_THRESHOLD_SAMPLE")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("THR_ENA -0002097152")
    );

    let t_int = client
        .send_ascii("SET_THRESHOLD_SAMPLE -1000")
        .await
        .unwrap();
    assert_eq!(t_int.status, "%000000069");
    assert_eq!(
        client
            .send_ascii("SHOW_THRESHOLD_SAMPLE")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("THR_ENA -0000001000")
    );

    let t_frac_round = client.send_ascii("SET_THRESHOLD_SAMPLE 0.1").await.unwrap();
    assert!(t_frac_round.is_ok());
    assert_eq!(t_frac_round.status, "%000064079");

    let t_round = client
        .send_ascii("SET_THRESHOLD_SAMPLE 100.4")
        .await
        .unwrap();
    assert_eq!(t_round.status, "%000064079");
    assert_eq!(
        client
            .send_ascii("SET_THRESHOLD_SAMPLE 9000000")
            .await
            .unwrap()
            .status,
        "%131129086"
    );
}

#[tokio::test]
async fn range_validation_initialize_comm_errors_and_io_propagation() {
    let mut mock = MockEthernetTransport::new();
    mock.set_flash_param("SerialNum", "KEEP-ME-123");
    let client = DigiBaseE::from_transport(mock);

    assert_eq!(
        client
            .send_ascii("SET_DATA 2048 0 100")
            .await
            .unwrap()
            .status,
        "%131129086"
    );
    assert_eq!(
        client.send_ascii("CLEAR_DATA 2048 0").await.unwrap().status,
        "%131129086"
    );

    // INITIALIZE resets registers to defaults while preserving SerialNum!
    assert!(client.send_ascii("INITIALIZE").await.unwrap().is_ok());
    assert_eq!(
        client
            .send_ascii("SHOW_GAIN_CONVERSION")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some(format_c(2048).as_str())
    );
    assert_eq!(
        client
            .send_ascii("SHOW_SNUM")
            .await
            .unwrap()
            .data
            .as_deref(),
        Some("$FKEEP-ME-123")
    );

    // %130 communication errors (bad checksum & oversized record)
    assert_eq!(
        client.send_ascii("SET_HV 500 000").await.unwrap().status,
        "%130128084"
    );
    assert_eq!(
        client
            .send_ascii(&format!("SET_SNUM {}", "X".repeat(600)))
            .await
            .unwrap()
            .status,
        "%130129085"
    );

    // SHOW_SNUM propagates transport I/O errors as Err (never swallowed)
    client
        .inner
        .lock()
        .await
        .transport
        .inject_next_error(DigiBaseError::Io(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "disconnected",
        )));
    assert!(matches!(
        client.send_ascii("SHOW_SNUM").await,
        Err(DigiBaseError::Io(_))
    ));
}
