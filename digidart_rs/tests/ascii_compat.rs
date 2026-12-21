//! End-to-end CONNECTIONS-32 ASCII compatibility integration tests across USB `DigiDart`,
//! USB `DigiDartLf`, and RS-232 `DigiDart`.

#[cfg(test)]
mod tests {
    use digidart::ascii::format::{
        format_c, format_d, format_g, format_j, format_m, format_n, format_percent, format_ulong2,
        format_ulong4,
    };
    use digidart::protocol::opcodes;
    use digidart::protocol::status::{CONF_MASK, DeviceStatus, FeatureMask};
    use digidart::transport::mock::{MockHandle, MockTransport};
    use digidart::{
        ChannelWindow, DigiDart, DigiDartError, DigiDartModel, PowerUpAlert, TransportKind,
    };

    fn padded_cstr(text: &str, len: usize) -> Vec<u8> {
        let mut buf = vec![0_u8; len];
        let bytes = text.as_bytes();
        if let Some(dst) = buf.get_mut(..bytes.len()) {
            dst.copy_from_slice(bytes);
        }
        buf
    }

    fn words_be(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_be_bytes()).collect()
    }

    #[test]
    fn percent_and_dollar_checksum_vectors() {
        assert_eq!(format_percent(0, 0), "%000000069\r");
        assert_eq!(format_percent(0, 5), "%000005074\r");
        assert_eq!(format_percent(0, 16), "%000016076\r");
        assert_eq!(format_percent(0, 32), "%000032074\r");
        assert_eq!(format_percent(0, 48), "%000048081\r");
        assert_eq!(format_percent(0, 64), "%000064079\r");
        assert_eq!(format_percent(1, 0), "%001000070\r");
        assert_eq!(format_percent(3, 0), "%003000072\r");
        assert_eq!(format_percent(129, 1), "%129001082\r");
        assert_eq!(format_percent(130, 128), "%130128084\r");
        assert_eq!(format_percent(131, 135), "%131135083\r");

        assert_eq!(format_c(50), "$C00050092\n");
        assert_eq!(format_g(1), "$G0000000001076\n");
        assert_eq!(format_n(10, 54, 17), "$N010054017052\n");
        assert_eq!(
            format_m(&DeviceStatus::default()),
            "$M000000000000000000000000000000017\n"
        );
    }

    async fn assert_local_window_checksums(dart: &DigiDart<MockTransport>, handle: &MockHandle) {
        // Local abbreviations & checksums (zero wire traffic for invalid checksum).
        let bad_cs = dart.send_ascii("SET_WINDOW 0,16384,210").await.unwrap();
        assert_eq!(bad_cs.dollar, None);
        assert_eq!(bad_cs.percent, "%130128084\r");
        assert_eq!(bad_cs.macro_code, 130);
        assert_eq!(bad_cs.micro_code, 128);
        assert_eq!(bad_cs.warnings.raw(), 0);
        assert_eq!(handle.recorded_exchanges(), Vec::new());

        // Valid trailing checksum sets local window without wire traffic.
        let good_cs = dart.send_ascii("SET_WINDOW 0,16384,209").await.unwrap();
        assert_eq!(good_cs.percent, "%000000069\r");
        assert_eq!(
            dart.window().await.unwrap(),
            ChannelWindow {
                start: 0,
                length: 0x4000,
            }
        );
        assert_eq!(handle.recorded_exchanges(), Vec::new());
    }

    async fn assert_local_window_abbreviations(dart: &DigiDart<MockTransport>) {
        // Abbreviated SET_WINDOW updates host-local window visible to typed API.
        let abbr_win = dart.send_ascii("SE_WIN 512,1024").await.unwrap();
        assert_eq!(abbr_win.percent, "%000000069\r");
        assert_eq!(
            dart.window().await.unwrap(),
            ChannelWindow {
                start: 512,
                length: 1_024,
            }
        );
        let show_win = dart.send_ascii("SH_WIN").await.unwrap();
        assert_eq!(
            show_win.dollar.as_deref(),
            Some(format_d(512, 1_024).as_str())
        );

        // Typed set_window() is visible to ASCII SHOW_WINDOW and 0-arg CLEAR_ROI.
        dart.set_window(256, 2_048).await.unwrap();
        assert_eq!(
            dart.send_ascii("SHOW_WINDOW")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_d(256, 2_048).as_str())
        );
    }

    async fn assert_local_identity_and_masks(dart: &DigiDart<MockTransport>) {
        // Local identity/list/constant responses.
        assert_eq!(
            dart.send_ascii("SHOW_DEVICE")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$A001246\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_TRIGGER_SPECIAL")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$A000245\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_REMOTE")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$IF\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_SNUM")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$FDD-99\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_CONFIGURATION_MASK")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_ulong2("CONF_MASK", CONF_MASK[0], CONF_MASK[1]).as_str())
        );
        assert_eq!(
            dart.send_ascii("SHOW_FEATURES")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_ulong4("FEATURES", FeatureMask::DIGIDART.words()).as_str())
        );
    }

    fn push_usb_session_script(handle: &MockHandle) {
        handle.push_exchange_raw(0, 0, vec![]); // ENAB_OVER_PRES
        handle.push_exchange_raw(0, 0, words_be(&[0, 0, 0, 0])); // SH_STAT ($M zero vector)
        handle.push_exchange_raw(0, 0, words_be(&[50])); // SHOW_ACTIVE ($C00050092)
        handle.push_exchange_raw(0, 0, words_be(&[1])); // SHOW_LIVE ($G0000000001076)
        handle.push_exchange_raw(0, 0, words_be(&[10, 54, 17])); // SHOW_DATE ($N010054017052)
        handle.push_exchange_raw(0, 0, words_be(&[1])); // SHOW_OVERFLOW_PRESET ($IT)
        handle.push_exchange_raw(0, 0, padded_cstr("USB-CFG", 128)); // SHOW_CONFIGURATION ($J)
        handle.push_exchange_raw(0, 0, vec![]); // CLEAR_ROI using local window (256, 2048)
        handle.push_exchange_raw(3, 48, vec![]); // START with BatteryDataLost + combined warnings
        // Shared SHOW_SPECTRUM_RAW block cache across ASCII + typed + recall invalidation:
        let mut raw_block = vec![0_u8; 2_usize.saturating_add(opcodes::RAW_SPECTRUM_BLOCK_BYTES)];
        if let Some(dst) = raw_block.get_mut(2..6) {
            dst.copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        }
        if let Some(dst) = raw_block.get_mut(66..68) {
            dst.copy_from_slice(&[0x12, 0x34]);
        }
        if let Some(dst) = raw_block.get_mut(130..132) {
            dst.copy_from_slice(&[0xCA, 0xFE]);
        }
        handle.push_exchange_raw(0, 0, raw_block.clone()); // initial SHOW_SPECTRUM_RAW 0,0
        handle.push_exchange_raw(0, 0, vec![]); // stored_spectra().recall(1) invalidates cache
        handle.push_exchange_raw(0, 0, raw_block); // re-fetch after invalidation
        handle.push_exchange_raw(131, 135, vec![]); // firmware error -> Ok(AsciiResponse)
        handle.push_exchange_err(DigiDartError::Timeout); // transport error -> Err
    }

    async fn assert_usb_ascii_status_queries(dart: &DigiDart<MockTransport>) {
        assert_eq!(
            dart.send_ascii("ENAB_OVER_PRES").await.unwrap().percent,
            "%000000069\r"
        );
        assert_eq!(
            dart.send_ascii("SH_STAT").await.unwrap().dollar.as_deref(),
            Some("$M000000000000000000000000000000017\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_ACTIVE")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$C00050092\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_LIVE")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$G0000000001076\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_DATE")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$N010054017052\n")
        );
    }

    async fn assert_usb_ascii_config_and_start(dart: &DigiDart<MockTransport>) {
        assert_eq!(
            dart.send_ascii("SHOW_OVERFLOW_PRESET")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$IT\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_CONFIGURATION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_j("USB-CFG").as_str())
        );
        assert_eq!(
            dart.send_ascii("CLEAR_ROI").await.unwrap().percent,
            "%000000069\r"
        );

        // Warnings & power-up alert reported via ASCII are visible on typed DigiDart accessors.
        let start_resp = dart.send_ascii("START").await.unwrap();
        assert_eq!(start_resp.percent, format_percent(3, 48));
        assert_eq!(
            start_resp.power_up_alert,
            Some(PowerUpAlert::BatteryDataLost)
        );
        assert!(dart.last_warnings().await.hv_disabled());
        assert!(dart.last_warnings().await.not_pole_zeroed());
        assert_eq!(
            dart.take_power_up_alert().await,
            Some(PowerUpAlert::BatteryDataLost)
        );
    }

    async fn assert_usb_ascii_cache(dart: &DigiDart<MockTransport>, handle: &MockHandle) {
        // Shared sample_block_cache: 1st fetch populates cache, next ASCII + typed reads hit cache.
        let raw0 = dart.send_ascii("SHOW_SPECTRUM_RAW 0,0").await.unwrap();
        assert!(raw0.dollar.unwrap().starts_with("$FDEADBEEF"));
        let count_after_first = handle.recorded_exchanges().len();
        let raw64 = dart.send_ascii("SHOW_SPECTRUM_RAW 0,64").await.unwrap();
        assert!(raw64.dollar.unwrap().starts_with("$F1234"));
        let typed_slice = dart.amplifier().read_spectrum_raw(0, 128).await.unwrap();
        assert_eq!(typed_slice.get(..2), Some(&[0xCA, 0xFE][..]));
        assert_eq!(handle.recorded_exchanges().len(), count_after_first);

        // recall() invalidates the shared cache so next ASCII read fetches again.
        dart.stored_spectra().recall(1).await.unwrap();
        let raw_again = dart.send_ascii("SHOW_SPECTRUM_RAW 0,0").await.unwrap();
        assert!(raw_again.dollar.unwrap().starts_with("$FDEADBEEF"));
        assert_eq!(
            handle.recorded_exchanges().len(),
            count_after_first.saturating_add(2)
        );
    }

    async fn assert_usb_ascii_errors_and_clear_roi(
        dart: &DigiDart<MockTransport>,
        handle: &MockHandle,
    ) {
        // Firmware execution error returns Ok(AsciiResponse) with dollar: None and empty warnings.
        let fw_err = dart.send_ascii("CLEAR_ALL").await.unwrap();
        assert_eq!(fw_err.dollar, None);
        assert_eq!(fw_err.percent, "%131135083\r");
        assert_eq!(fw_err.macro_code, 131);
        assert_eq!(fw_err.micro_code, 135);
        assert_eq!(fw_err.warnings.raw(), 0);
        assert_eq!(fw_err.power_up_alert, None);

        // Transport timeout must return Err(DigiDartError::Timeout).
        assert_eq!(
            dart.send_ascii("SHOW_LIVE").await.unwrap_err(),
            DigiDartError::Timeout
        );

        // Verify wire payloads of key mixed commands.
        let log = handle.recorded_exchanges();
        let clear_roi = log
            .iter()
            .find(|entry| entry.opcode == opcodes::CLEAR_ROI)
            .unwrap();
        assert_eq!(clear_roi.payload, words_be(&[256, 2_048]));
    }

    #[tokio::test]
    async fn usb_session_abbreviations_checksums_formats_and_mixed_typed_calls() {
        let mut mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        mock.set_serial_number(Some("DD-99".to_owned()));
        let handle = mock.handle();

        let dart = DigiDart::from_transport(mock);
        assert_local_window_checksums(&dart, &handle).await;
        assert_local_window_abbreviations(&dart).await;
        assert_local_identity_and_masks(&dart).await;
        push_usb_session_script(&handle);
        assert_usb_ascii_status_queries(&dart).await;
        assert_usb_ascii_config_and_start(&dart).await;
        assert_usb_ascii_cache(&dart, &handle).await;
        assert_usb_ascii_errors_and_clear_roi(&dart, &handle).await;
    }

    #[tokio::test]
    async fn syntax_validation_and_stub_errors_return_ok_percent_records() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let dart = DigiDart::from_transport(mock);

        let cases = [
            // %129001..%129007, %129132
            ("ZZZZ", "%129001082\r".to_owned()),
            ("SHOW_ZZZZ", format_percent(129, 2)),
            ("ZZZZ_YYYY", format_percent(129, 3)),
            ("SHOW_GAIN_ZZZZ", format_percent(129, 4)),
            ("ZZZZ_GAIN_YYYY", format_percent(129, 5)),
            ("SHOW_ZZZZ_YYYY", format_percent(129, 6)),
            ("ZZZZ_YYYY_XXXX", format_percent(129, 7)),
            ("SHOW_GAIN_ALL", format_percent(129, 132)),
            // %131128..%131130 (MINMAX out-of-range for args 1, 2, 3)
            ("SET_DATE 32,1,26", format_percent(131, 128)),
            ("SET_DATE 1,13,26", format_percent(131, 129)),
            ("SET_DATE 1,1,100", format_percent(131, 130)),
            // Extra pure-digit token at max_args + 1 is parsed as an optional trailing checksum
            ("SHOW_LIVE 1", format_percent(130, 128)),
            // Argument count mismatch (too many and too few)
            ("SHOW_LIVE 1,2", format_percent(131, 132)),
            ("SET_DATE 1,1", format_percent(131, 132)),
            // All 9 unimplemented command stubs return %131133081\r
            ("SET_CONFIGURATION_UART", "%131133081\r".to_owned()),
            ("SHOW_MARKER", "%131133081\r".to_owned()),
            ("WRITE", "%131133081\r".to_owned()),
            ("READ", "%131133081\r".to_owned()),
            ("TEST_PZADJUST 0", "%131133081\r".to_owned()),
            ("WRITE_FILE_FLASH", "%131133081\r".to_owned()),
            ("READ_FILE_FLASH", "%131133081\r".to_owned()),
            ("ERASE_FILE_FLASH", "%131133081\r".to_owned()),
            ("EEPROM", "%131133081\r".to_owned()),
        ];

        for (cmd, expected) in cases {
            let resp = dart.send_ascii(cmd).await.unwrap();
            assert_eq!(resp.dollar, None, "unexpected dollar line for {cmd:?}");
            assert_eq!(resp.percent, expected, "wrong percent code for {cmd:?}");
            assert_eq!(resp.warnings.raw(), 0);
            assert_eq!(resp.power_up_alert, None);
        }

        assert_eq!(
            handle.recorded_exchanges(),
            Vec::new(),
            "syntax/validation/stub errors must emit zero wire traffic"
        );
    }

    fn push_usb_classic_divergence_script(usb_handle: &MockHandle) {
        usb_handle.push_exchange_raw(0, 0, vec![]); // STOP_OPTIMIZE 0x00AA
        usb_handle.push_exchange_raw(0, 0, vec![]); // STOP_PZADJUST_AUTOMATIC 0x00AB
        usb_handle.push_exchange_raw(0, 0, vec![]); // SET_DELAY_COLLECTION 0.5 -> 5
        usb_handle.push_exchange_raw(0, 0, words_be(&[5])); // SHOW_DELAY_COLLECTION -> 0.5
        usb_handle.push_exchange_raw(0, 0, vec![]); // SET_GAIN_ADJUSTMENT 10 -> -10
        usb_handle.push_exchange_raw(0, 0, vec![]); // SET_GATE_INHIBIT 0x0116
        usb_handle.push_exchange_raw(0, 0, words_be(&[100, 250])); // SHOW_ROI_MDA 0-arg (empty payload)
        usb_handle.push_exchange_raw(0, 0, padded_cstr("UCFG", 128)); // SHOW_CONFIGURATION arg0=0, 128 B
        usb_handle.push_exchange_raw(0, 0, padded_cstr("DV1", 128)); // SHOW_DETECTOR_VERSION raw (no $F)
        let mut raw_block = vec![0_u8; 2_usize.saturating_add(opcodes::RAW_SPECTRUM_BLOCK_BYTES)];
        if let Some(dst) = raw_block.get_mut(2..4) {
            dst.copy_from_slice(&[0xAB, 0xCD]);
        }
        usb_handle.push_exchange_raw(0, 0, raw_block); // SHOW_SPECTRUM_RAW 0,0
        usb_handle.push_exchange_raw(0, 0, words_be(&[0])); // LIST_GAIN_CONVERSION (special=false)
    }

    async fn assert_usb_classic_divergence_controls(dart: &DigiDart<MockTransport>) {
        dart.send_ascii("STOP_OPTIMIZE").await.unwrap();
        dart.send_ascii("SET_DELAY_COLLECTION 0.5").await.unwrap();
        assert!(
            dart.send_ascii("SHOW_DELAY_COLLECTION")
                .await
                .unwrap()
                .dollar
                .unwrap()
                .contains("0.5")
        );
        dart.send_ascii("SET_GAIN_ADJUSTMENT 10").await.unwrap();
        dart.send_ascii("SET_GATE_INHIBIT").await.unwrap();
        assert_eq!(
            dart.send_ascii("SHOW_ROI_MDA")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_d(100, 250).as_str())
        );
        assert_eq!(
            dart.send_ascii("SHOW_CONFIGURATION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_j("UCFG").as_str())
        );
    }

    async fn assert_usb_classic_divergence_queries(dart: &DigiDart<MockTransport>) {
        assert_eq!(
            dart.send_ascii("SHOW_DETECTOR_VERSION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("DV1\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_SNUM")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$FUSB-SN\n")
        );
        assert!(
            dart.send_ascii("SHOW_SPECTRUM_RAW 0,0")
                .await
                .unwrap()
                .dollar
                .unwrap()
                .starts_with("$FABCD")
        );
        assert_eq!(
            dart.send_ascii("LIST_GAIN_CONVERSION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("GAIN_CONV 512 1024 2048 4096 8192 16384\n")
        );
        // RS-232-only START_DOIDENT rejected on USB.
        assert_eq!(
            dart.send_ascii("START_DOIDENT").await.unwrap().percent,
            format_percent(129, 2)
        );
    }

    fn assert_usb_classic_divergence_wire_log(usb_handle: &MockHandle) {
        let ulog = usb_handle.recorded_exchanges();
        assert_eq!(
            ulog.first().map(|entry| entry.opcode),
            Some(opcodes::STOP_OPTIMIZE)
        );
        assert_eq!(
            ulog.get(1).map(|entry| entry.opcode),
            Some(opcodes::STOP_PZADJUST_AUTOMATIC)
        );
        assert_eq!(
            ulog.get(4).map(|entry| entry.payload.as_slice()),
            Some(&(-10_i32).to_be_bytes()[..])
        );
        assert_eq!(
            ulog.get(5).map(|entry| entry.opcode),
            Some(opcodes::SET_GATE_INHIBIT_USB)
        );
        assert_eq!(
            ulog.get(6).map(|entry| entry.opcode),
            Some(opcodes::SHOW_ROI_MDA)
        );
        assert_eq!(
            ulog.get(6).map(|entry| entry.payload.as_slice()),
            Some(&[][..])
        );
        assert_eq!(
            ulog.get(7).map(|entry| entry.opcode),
            Some(opcodes::SHOW_CONFIGURATION)
        );
        assert_eq!(
            ulog.get(7).map(|entry| entry.payload.as_slice()),
            Some(words_be(&[0]).as_slice())
        );
        assert_eq!(
            ulog.get(7).map(|entry| entry.expected_rx_payload_len),
            Some(128)
        );
    }

    async fn verify_usb_classic_ascii_divergences() {
        let mut usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        usb.set_serial_number(Some("USB-SN".to_owned()));
        let usb_handle = usb.handle();
        let dart = DigiDart::from_transport(usb);

        push_usb_classic_divergence_script(&usb_handle);
        assert_usb_classic_divergence_controls(&dart).await;
        assert_usb_classic_divergence_queries(&dart).await;
        assert_usb_classic_divergence_wire_log(&usb_handle);
    }

    async fn verify_usb_lf_ascii_divergences() {
        let lf = DigiDart::from_transport(MockTransport::new(
            TransportKind::Usb,
            DigiDartModel::DigiDartLf,
        ));
        assert_eq!(
            lf.send_ascii("LIST_GAIN_CONVERSION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("GAIN_CONV 512 1024 2048\n")
        );
        assert_eq!(
            lf.send_ascii("SHOW_FEATURES")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_ulong4("FEATURES", FeatureMask::DIGIDART_LF.words()).as_str())
        );
    }

    fn push_rs232_divergence_script(ser_handle: &MockHandle) {
        ser_handle.push_exchange_raw(0, 0, vec![]); // STOP_OPTIMIZE 0x00AA only
        ser_handle.push_exchange_raw(0, 0, vec![]); // SET_DELAY_COLLECTION 0.5 -> 5
        ser_handle.push_exchange_raw(0, 0, words_be(&[5])); // SHOW_DELAY_COLLECTION -> 0.25
        ser_handle.push_exchange_raw(0, 0, vec![]); // SET_GAIN_ADJUSTMENT 10 -> +10
        ser_handle.push_exchange_raw(0, 0, vec![]); // SET_GATE_INHIBIT 0x0122
        ser_handle.push_exchange_raw(0, 0, words_be(&[100, 250])); // SHOW_ROI_MDA 0-arg (peak=0 u32_be)
        ser_handle.push_exchange_raw(0, 0, padded_cstr("SCFG", 96)); // SHOW_CONFIGURATION no-arg, 96 B
        ser_handle.push_exchange_raw(0, 0, padded_cstr("DV2", 32)); // SHOW_DETECTOR_VERSION ($F prefix)
        ser_handle.push_exchange_raw(0, 0, padded_cstr("RS-SN001", 8)); // SHOW_SNUM remote 8 B
        ser_handle.push_exchange_raw(0, 0, vec![]); // START_DOIDENT
        ser_handle.push_exchange_raw(0, 0, words_be(&[1])); // LIST_GAIN_CONVERSION (special=true)
    }

    async fn assert_rs232_divergence_controls(serial_dart: &DigiDart<MockTransport>) {
        serial_dart.send_ascii("STOP_OPTIMIZE").await.unwrap();
        serial_dart
            .send_ascii("SET_DELAY_COLLECTION 0.5")
            .await
            .unwrap();
        assert!(
            serial_dart
                .send_ascii("SHOW_DELAY_COLLECTION")
                .await
                .unwrap()
                .dollar
                .unwrap()
                .contains("0.25")
        );
        serial_dart
            .send_ascii("SET_GAIN_ADJUSTMENT 10")
            .await
            .unwrap();
        serial_dart.send_ascii("SET_GATE_INHIBIT").await.unwrap();
        assert_eq!(
            serial_dart
                .send_ascii("SHOW_ROI_MDA")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_d(100, 250).as_str())
        );
        assert_eq!(
            serial_dart
                .send_ascii("SHOW_CONFIGURATION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_j("SCFG").as_str())
        );
    }

    async fn assert_rs232_divergence_queries(serial_dart: &DigiDart<MockTransport>) {
        assert_eq!(
            serial_dart
                .send_ascii("SHOW_DETECTOR_VERSION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$FDV2\n")
        );
        assert_eq!(
            serial_dart
                .send_ascii("SHOW_SNUM")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$FRS-SN001\n")
        );
        assert_eq!(
            serial_dart
                .send_ascii("SHOW_SPECTRUM_RAW 0,0")
                .await
                .unwrap()
                .percent,
            format_percent(129, 4)
        );
        assert_eq!(
            serial_dart
                .send_ascii("START_DOIDENT")
                .await
                .unwrap()
                .percent,
            "%000000069\r"
        );
        assert_eq!(
            serial_dart
                .send_ascii("LIST_GAIN_CONVERSION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("GAIN_CONV 512 1024 2048 4096 8192 16384 32768\n")
        );
        assert_eq!(
            serial_dart
                .send_ascii("SHOW_FEATURES")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some(format_ulong4("FEATURES", FeatureMask::RS232.words()).as_str())
        );
    }

    fn assert_rs232_divergence_wire_log(ser_handle: &MockHandle) {
        let slog = ser_handle.recorded_exchanges();
        assert_eq!(slog.len(), 11);
        assert_eq!(
            slog.first().map(|entry| entry.opcode),
            Some(opcodes::STOP_OPTIMIZE)
        );
        assert_eq!(
            slog.get(3).map(|entry| entry.payload.as_slice()),
            Some(&10_i32.to_be_bytes()[..])
        );
        assert_eq!(
            slog.get(4).map(|entry| entry.opcode),
            Some(opcodes::SET_GATE_INHIBIT_SERIAL)
        );
        assert_eq!(
            slog.get(5).map(|entry| entry.opcode),
            Some(opcodes::SHOW_ROI_MDA)
        );
        assert_eq!(
            slog.get(5).map(|entry| entry.payload.as_slice()),
            Some(words_be(&[0]).as_slice())
        );
        assert_eq!(
            slog.get(6).map(|entry| entry.opcode),
            Some(opcodes::SHOW_CONFIGURATION)
        );
        assert_eq!(
            slog.get(6).map(|entry| entry.payload.as_slice()),
            Some(&[][..])
        );
        assert_eq!(
            slog.get(6).map(|entry| entry.expected_rx_payload_len),
            Some(96)
        );
        assert_eq!(
            slog.get(8).map(|entry| entry.opcode),
            Some(opcodes::SHOW_SNUM_SERIAL)
        );
        assert_eq!(
            slog.get(8).map(|entry| entry.expected_rx_payload_len),
            Some(8)
        );
        assert_eq!(
            slog.get(9).map(|entry| entry.opcode),
            Some(opcodes::START_DOIDENT)
        );
    }

    async fn verify_rs232_ascii_divergences() {
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser.handle();
        let serial_dart = DigiDart::from_transport(ser);

        push_rs232_divergence_script(&ser_handle);
        assert_rs232_divergence_controls(&serial_dart).await;
        assert_rs232_divergence_queries(&serial_dart).await;
        assert_rs232_divergence_wire_log(&ser_handle);
    }

    #[tokio::test]
    async fn full_usb_lf_and_rs232_ascii_divergences() {
        verify_usb_classic_ascii_divergences().await;
        verify_usb_lf_ascii_divergences().await;
        verify_rs232_ascii_divergences().await;
    }
}
