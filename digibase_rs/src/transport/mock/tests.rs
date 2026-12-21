use std::time::Duration;

use super::codec::{read_u16_le, read_u32_le, write_slice};
use super::{MockEthernetTransport, MockUsbTransport};
use crate::error::DigiBaseError;
use crate::transport::{
    DigiBaseUsbVariant, EthernetTransport as _, UsbFraming, UsbPipe, UsbTransport as _,
};
use crate::types::RetryPolicy;

#[tokio::test]
async fn mock_usb_standard_fpga_polarity_and_loading() {
    // Standard: unconfigured -> rx[0] == 0, configured -> rx[0] == 1.
    let mut std_mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::Standard);
    let cfg_before = std_mock
        .exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &[0x06], 2)
        .await
        .unwrap();
    assert_eq!(cfg_before.first().copied(), Some(0));

    // LoadFPGA before InitFPGA must fail.
    let _err = std_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            &[0x05, 0xFF, 0x62],
            1,
        )
        .await
        .unwrap_err();

    std_mock
        .exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &[0x04], 2)
        .await
        .unwrap();
    std_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            &[0x05, 0xFF, 0x62, 0x3F],
            1,
        )
        .await
        .unwrap();
    let cfg_after = std_mock
        .exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &[0x06], 2)
        .await
        .unwrap();
    assert_eq!(cfg_after.first().copied(), Some(1));
    assert_eq!(std_mock.fpga_bitstream_received(), &[0xFF, 0x62, 0x3F]);
}

#[tokio::test]
async fn mock_usb_rh_fpga_polarity_loading_and_sys_opcodes() {
    // RH: opposite polarity! unconfigured -> rx[0] == 1, configured -> rx[0] == 0.
    let mut rh_mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::RadiationHardened);
    rh_mock.set_firmware_version(7);
    rh_mock.set_seu_status(0x2A);

    let rh_before = rh_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::UsbDialogPadByte,
            &[0x06, 0x00, 0x02, 0x00],
            2,
        )
        .await
        .unwrap();
    assert_eq!(rh_before.first().copied(), Some(1));

    rh_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::UsbDialogPadByte,
            &[0x04, 0x00, 0x02, 0x00],
            2,
        )
        .await
        .unwrap();
    rh_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            &[0x05, 0x00, 0x02, 0x00, 0xAA, 0xBB],
            2,
        )
        .await
        .unwrap();
    let rh_after = rh_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::UsbDialogPadByte,
            &[0x06, 0x00, 0x02, 0x00],
            2,
        )
        .await
        .unwrap();
    assert_eq!(rh_after.first().copied(), Some(0));
    assert_eq!(rh_mock.fpga_bitstream_received(), &[0xAA, 0xBB]);

    // RH HardwareResetFPGA (0x11), QueryVersion (0x12), GetFPGASEUStatus (0x13).
    rh_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::UsbDialogPadByte,
            &[0x11, 0x00, 0x02, 0x00],
            2,
        )
        .await
        .unwrap();
    assert_eq!(rh_mock.fpga_hardware_reset_count(), 1);

    let ver = rh_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::UsbDialogPadByte,
            &[0x12, 0x00, 0x06, 0x00],
            6,
        )
        .await
        .unwrap();
    assert_eq!(ver, vec![0x00, 0x00, 0x00, 0x00, 0x00, 0x07]);

    let seu = rh_mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            &[0x13, 0x00, 0x03, 0x00],
            3,
        )
        .await
        .unwrap();
    assert_eq!(seu, vec![0x00, 0x00, 0x2A]);
}

#[tokio::test]
async fn mock_usb_state_strobes_and_pha_readout() {
    let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
    mock.set_pha_channel(0, 123);
    mock.set_pha_channel(10, 456);

    // SetHardwareState clears FineGainSet bit 23, OffsetSet bit 15, ULD bit 15.
    let mut tx = vec![0x00];
    let mut state = *mock.hardware_state();
    write_slice(
        &mut state,
        16,
        &(0x0030_0000_u32 | 0x0080_0000_u32).to_le_bytes(),
    );
    write_slice(&mut state, 40, &(0x0200_u16 | 0x8000_u16).to_le_bytes());
    write_slice(&mut state, 64, &(0x0064_u16 | 0x8000_u16).to_le_bytes());
    tx.extend_from_slice(&state);

    let ack = mock
        .exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &tx, 1)
        .await
        .unwrap();
    assert_eq!(ack, vec![0x01]);

    let got = mock
        .exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &[0x01], 81)
        .await
        .unwrap();
    assert_eq!(got.len(), 81);
    assert_eq!(read_u32_le(&got, 16), Some(0x0030_0000));
    assert_eq!(read_u32_le(&got, 12), Some(0x0030_0000));
    assert_eq!(read_u16_le(&got, 40), Some(512));
    assert_eq!(read_u16_le(&got, 64), Some(100));
    assert_eq!(read_u16_le(&got, 62), Some(100));

    // PHA readout via 0x80.
    let pha = mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            &[0x80],
            4097,
        )
        .await
        .unwrap();
    assert_eq!(pha.len(), 4096);
    assert_eq!(read_u32_le(&pha, 0), Some(123));
    assert_eq!(read_u32_le(&pha, 40), Some(456));

    // Standard ClearData (0x02) zeroes PHA memory.
    let mut clear_tx = vec![0_u8; 4097];
    if let Some(first) = clear_tx.first_mut() {
        *first = 0x02;
    }
    mock.exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &clear_tx, 1)
        .await
        .unwrap();
    assert_eq!(mock.pha_memory().get(10).copied(), Some(0));
}

#[tokio::test]
async fn mock_usb_list_insight_and_fault_injection() {
    let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
    mock.set_insight_samples(&[0x0080_0001, 0x007F_FFFF]);

    // Switch to List Mode (Control bit 0 = 0) and drain FIFO.
    mock.push_list_words(&[0xAAAA_BBBB, 0x8000_0099]);
    let mut list_tx = vec![0x00];
    let mut list_state = *mock.hardware_state();
    list_state[0] &= !0x01;
    list_tx.extend_from_slice(&list_state);
    mock.exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &list_tx, 1)
        .await
        .unwrap();
    let list_bytes = mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            &[0x80],
            1024,
        )
        .await
        .unwrap();
    assert_eq!(list_bytes.len(), 8);
    assert_eq!(read_u32_le(&list_bytes, 0), Some(0xAAAA_BBBB));
    assert_eq!(read_u32_le(&list_bytes, 4), Some(0x8000_0099));

    // InSight waveform via 0x03.
    let wfm = mock
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            &[0x03],
            4112,
        )
        .await
        .unwrap();
    assert_eq!(wfm.len(), 1024);
    assert_eq!(read_u32_le(&wfm, 0), Some(0x0080_0001));

    // Fault injection.
    mock.inject_next_error(DigiBaseError::Timeout(Duration::from_secs(1)));
    assert!(matches!(
        mock.exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &[0x01], 81)
            .await,
        Err(DigiBaseError::Timeout(_))
    ));
}

#[tokio::test]
async fn mock_ethernet_registers_and_mmgetdata() {
    let mut mock = MockEthernetTransport::new();
    mock.set_pha_channel(5, 0x8000_0042);
    mock.push_list_words(&[0x0102_0304, 0x8000_0001]);

    // ReadReg (600): addr BE, val LE, 26 B RX.
    let rx = mock
        .mm_cmd(
            600,
            &0x3100_u16.to_be_bytes(),
            26,
            RetryPolicy::Idempotent,
            None,
        )
        .await
        .unwrap();
    assert_eq!(rx.len(), 26);
    assert_eq!(read_u16_le(&rx, 2), Some(0x0004));

    // SetReg (601) + ReadReg (600).
    let mut set_payload = Vec::new();
    set_payload.extend_from_slice(&0x3114_u16.to_be_bytes());
    set_payload.extend_from_slice(&0x002A_u16.to_le_bytes());
    mock.mm_cmd(601, &set_payload, 26, RetryPolicy::NonIdempotent, None)
        .await
        .unwrap();
    assert_eq!(mock.reg_u16(0x3114), 0x002A);

    // ReadRegL (602) on 0x351A returns halfword count (2 words = 4 halfwords).
    let fifo_cnt = mock
        .mm_cmd(
            602,
            &0x351A_u16.to_be_bytes(),
            24,
            RetryPolicy::Idempotent,
            None,
        )
        .await
        .unwrap();
    assert_eq!(fifo_cnt.len(), 24);
    assert_eq!(read_u32_le(&fifo_cnt, 2), Some(4));

    // PHA MMGetData (0x00BB): start=5, count=1.
    let mut get_pha = vec![0x00, 0x00];
    get_pha.extend_from_slice(&5_u16.to_le_bytes());
    get_pha.extend_from_slice(&1_u16.to_le_bytes());
    let pha_rx = mock
        .mm_cmd(0x00BB, &get_pha, 4, RetryPolicy::Idempotent, None)
        .await
        .unwrap();
    assert_eq!(read_u32_le(&pha_rx, 0), Some(0x8000_0042));

    // Switch to List Mode (0x3002 bit 2) and drain FIFO via 0x00BB.
    let mut list_mode = Vec::new();
    list_mode.extend_from_slice(&0x3002_u16.to_be_bytes());
    list_mode.extend_from_slice(&0x1004_u16.to_le_bytes());
    mock.mm_cmd(601, &list_mode, 26, RetryPolicy::NonIdempotent, None)
        .await
        .unwrap();
    let mut get_list = vec![0x00, 0x00, 0x00, 0x00];
    get_list.extend_from_slice(&2_u16.to_le_bytes());
    let list_rx = mock
        .mm_cmd(0x00BB, &get_list, 8, RetryPolicy::NonIdempotent, None)
        .await
        .unwrap();
    assert_eq!(read_u32_le(&list_rx, 0), Some(0x0102_0304));
    assert_eq!(read_u32_le(&list_rx, 4), Some(0x8000_0001));
    assert_eq!(mock.reg_u32(0x351A), 0);
}

#[tokio::test]
async fn mock_ethernet_telemetry_flash_fpga_and_validation() {
    let mut mock = MockEthernetTransport::new();
    mock.set_hv_actual_raw(400);
    mock.set_det_temp_raw(512);
    mock.set_pcb_temp_raw(0x0C80);
    mock.set_fpga_status(1);

    // HV, Temp, Flash, FPGA status & recovery, DeviceInfo.
    mock.mm_cmd(
        0x003B,
        &500_u16.to_be_bytes(),
        2,
        RetryPolicy::NonIdempotent,
        None,
    )
    .await
    .unwrap();
    assert_eq!(mock.hv_dac(), 500);
    let hv_enb = mock
        .mm_cmd(0x0076, &[], 24, RetryPolicy::Idempotent, None)
        .await
        .unwrap();
    assert_eq!(
        hv_enb
            .get(2..6)
            .and_then(|slice| slice.try_into().ok())
            .map(u32::from_be_bytes),
        Some(1)
    );
    let hv_act = mock
        .mm_cmd(0x0077, &[], 24, RetryPolicy::Idempotent, None)
        .await
        .unwrap();
    assert_eq!(
        hv_act
            .get(2..6)
            .and_then(|slice| slice.try_into().ok())
            .map(u32::from_be_bytes),
        Some(400)
    );

    let pcb = mock
        .mm_cmd(0x01F4, &[], 2, RetryPolicy::Idempotent, None)
        .await
        .unwrap();
    assert_eq!(read_u16_le(&pcb, 0), Some(0x0C80));

    mock.mm_cmd(
        0x002C,
        b"HV_TARG\x00750\0",
        2,
        RetryPolicy::NonIdempotent,
        None,
    )
    .await
    .unwrap();
    mock.mm_cmd(0x2AFB, &[], 1, RetryPolicy::NonIdempotent, None)
        .await
        .unwrap();
    assert_eq!(mock.flash_commit_count(), 1);
    assert_eq!(
        mock.flash_params().get("HV_TARG").map(String::as_str),
        Some("750")
    );

    let fpga_bad = mock
        .mm_cmd(0x2AFA, &[], 1, RetryPolicy::Idempotent, None)
        .await
        .unwrap();
    assert_eq!(fpga_bad, vec![1]);
    mock.mm_cmd(
        0x2713,
        &[],
        1,
        RetryPolicy::NonIdempotent,
        Some(Duration::from_secs(20)),
    )
    .await
    .unwrap();
    assert_eq!(mock.fpga_recovery_count(), 1);
    assert_eq!(
        mock.mm_cmd(0x2AFA, &[], 1, RetryPolicy::Idempotent, None)
            .await
            .unwrap(),
        vec![0]
    );

    let dev_info = mock
        .mm_cmd(0x2714, &[], 104, RetryPolicy::Idempotent, None)
        .await
        .unwrap();
    let parsed = crate::transport::parse_discovery_reply(
        "192.168.1.50".parse().unwrap(),
        41598,
        &dev_info,
    )
    .unwrap();
    assert_eq!(parsed.name, "DIGIBASEE");
    assert_eq!(parsed.mac_address, [0x00, 0x0A, 0x2D, 0x00, 0x00, 0x01]);
}

#[tokio::test]
async fn mock_ethernet_length_validation_and_offset_latch() {
    let mut mock = MockEthernetTransport::new();

    // Strict wire reply length enforcement.
    assert!(matches!(
        mock.mm_cmd(
            600,
            &0x3100_u16.to_be_bytes(),
            24,
            RetryPolicy::Idempotent,
            None
        )
        .await,
        Err(DigiBaseError::Protocol(_))
    ));
    assert!(matches!(
        mock.mm_cmd(
            602,
            &0x351A_u16.to_be_bytes(),
            26,
            RetryPolicy::Idempotent,
            None
        )
        .await,
        Err(DigiBaseError::Protocol(_))
    ));
    assert!(matches!(
        mock.mm_cmd(0x2714, &[], 32, RetryPolicy::Idempotent, None)
            .await,
        Err(DigiBaseError::Protocol(_))
    ));
    assert!(matches!(
        mock.mm_cmd(0x01F4, &[], 4, RetryPolicy::Idempotent, None)
            .await,
        Err(DigiBaseError::Protocol(_))
    ));
    assert!(matches!(
        mock.mm_cmd(0x0093, &[], 14, RetryPolicy::Idempotent, None)
            .await,
        Err(DigiBaseError::Protocol(_))
    ));

    // SetRegL(0x3102) syncs low 16 bits into regs_u16[0x3102] for 0x310A latch coherence.
    let mut set_off_l = Vec::new();
    set_off_l.extend_from_slice(&0x3102_u16.to_be_bytes());
    set_off_l.extend_from_slice(&0x0000_0123_u32.to_le_bytes());
    mock.mm_cmd(603, &set_off_l, 24, RetryPolicy::NonIdempotent, None)
        .await
        .unwrap();
    let mut latch = Vec::new();
    latch.extend_from_slice(&0x310A_u16.to_be_bytes());
    latch.extend_from_slice(&1_u16.to_le_bytes());
    mock.mm_cmd(601, &latch, 26, RetryPolicy::NonIdempotent, None)
        .await
        .unwrap();
    let act_off = mock
        .mm_cmd(
            600,
            &0x310C_u16.to_be_bytes(),
            26,
            RetryPolicy::Idempotent,
            None,
        )
        .await
        .unwrap();
    assert_eq!(read_u16_le(&act_off, 2), Some(0x0123));
}

#[tokio::test]
async fn mock_usb_enforces_strict_pipe_and_variant_rules() {
    let mut std_mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
    // Standard rejects HighSpeed for MCA opcodes and rejects RH HS ClearData (0x04).
    assert!(matches!(
        std_mock
            .exchange(UsbPipe::HighSpeed, UsbFraming::SendCommandZlp, &[0x01], 81)
            .await,
        Err(DigiBaseError::Protocol(_))
    ));
    assert!(matches!(
        std_mock
            .exchange(UsbPipe::HighSpeed, UsbFraming::SendCommandZlp, &[0x04], 1)
            .await,
        Err(DigiBaseError::UnsupportedFeature { .. })
    ));

    let mut rh_mock = MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened);
    // RH rejects FullSpeed for MCA opcodes (0x00/0x01/0x03/0x80) and rejects Standard 0x02.
    assert!(matches!(
        rh_mock
            .exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &[0x01], 81)
            .await,
        Err(DigiBaseError::Protocol(_))
    ));
    assert!(matches!(
        rh_mock
            .exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &[0x80], 64)
            .await,
        Err(DigiBaseError::Protocol(_))
    ));
    let mut clear_std = vec![0_u8; 4097];
    if let Some(first) = clear_std.first_mut() {
        *first = 0x02;
    }
    assert!(matches!(
        rh_mock
            .exchange(
                UsbPipe::FullSpeed,
                UsbFraming::SendCommandZlp,
                &clear_std,
                1
            )
            .await,
        Err(DigiBaseError::UnsupportedFeature { .. })
    ));
    // RH accepts HighSpeed for 0x01 and 0x04.
    let _hs_state = rh_mock
        .exchange(UsbPipe::HighSpeed, UsbFraming::SendCommandZlp, &[0x01], 81)
        .await
        .unwrap();
    let _hs_clear = rh_mock
        .exchange(UsbPipe::HighSpeed, UsbFraming::SendCommandZlp, &[0x04], 1)
        .await
        .unwrap();
}
