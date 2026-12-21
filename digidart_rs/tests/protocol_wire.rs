//! End-to-end wire-protocol integration tests verifying `digidart` strictly through its
//! public API against USB bulk, RS-232 serial, and ORTEC `digiDART` device wire-protocol rules.

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use digidart::protocol::opcodes;
    use digidart::transport::mock::{MockHandle, MockTransport};
    use digidart::transport::{
        decode_serial_spectrum_chunk, decode_usb_spectrum_chunk, encode_serial_frame,
        encode_usb_frame, encode_usb_frame_raw_rx,
    };
    use digidart::{
        DigiDart, DigiDartError, DigiDartModel, GateMode, Polarity, PowerUpAlert, RetryPolicy,
        TransportKind,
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

    fn floats_be(vals: &[f32]) -> Vec<u8> {
        vals.iter().flat_map(|val| val.to_be_bytes()).collect()
    }

    fn push_usb_e2e_responses(handle: &MockHandle) {
        // 1. status(): live=250 (5.0s), true=300 (6.0s), active=1, hw=HV enabled(2)|PZ needed(4)|opt needed(5)
        //    (bit 1 == 0 => HV overload active-low!)
        let hw_status = (1_u32 << 2_u32) | (1_u32 << 4_u32) | (1_u32 << 5_u32);
        handle.push_exchange_raw(0, 0, words_be(&[250, 300, 1, hw_status]));
        // 2. hv(): hv_reading, set_target_voltage(2500), enable, set_polarity(Positive),
        //    voltage_limits (SHOW_NAI=0 -> Ge 0..=5000), list_shutdown_modes (remote 0x0394)
        handle.push_exchange_raw(
            0,
            0,
            words_be(&[2_500, (1_u32 << 1_u32) | (1_u32 << 2_u32)]),
        );
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, words_be(&[0]));
        handle.push_exchange_raw(0, 0, padded_cstr("TTL ORTEC SMART", 32));
        // 3. amplifier(): set_fine_gain(0.1 -> clamped 88437), set_blr(50.0 -> raw 4),
        //    blr(raw=4 -> 51.0), set_shaping_risetime(1.6 -> raw 8), set_shaping_flattop(0.8 -> raw 8),
        //    set_delay_collection(0.5 -> raw 5), stop_optimize (0x00AA + 0x00AB)
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, words_be(&[4]));
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        // 4. adc(): list_conversion_gains (SHOW_CGAIN_SPECIAL=1), live_time, true_time,
        //    dead_time_percent (SHOW_STATUS), set_gate_mode(Inhibit -> 0x0116)
        handle.push_exchange_raw(0, 0, words_be(&[1]));
        handle.push_exchange_raw(0, 0, words_be(&[500]));
        handle.push_exchange_raw(0, 0, words_be(&[625]));
        handle.push_exchange_raw(0, 0, words_be(&[400, 500, 1, 1_u32 << 1_u32]));
        handle.push_exchange_raw(0, 0, vec![]);
        // 5. presets(): set_live_preset_duration(10s -> 500), set_mda_preset(1.5, None -> peak=20),
        //    wait_preset (USB-only 0x0121)
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, words_be(&[12]));
        // 6. start(): combined warning (48 = not_pole_zeroed | hv_disabled) + BatteryDataLost (macro=3)
        handle.push_exchange_raw(3, 48, vec![]);
        // Follow-up status with SelftestPassed (macro=1) must NOT downgrade latched BatteryDataLost.
        handle.push_exchange_raw(
            1,
            0,
            words_be(&[255, 305, 1, (1_u32 << 1_u32) | (1_u32 << 2_u32)]),
        );
        // Clean query (macro=0) must NOT clear latched BatteryDataLost until take_power_up_alert().
        handle.push_exchange_raw(0, 0, words_be(&[260]));
        // 7. read_spectrum(0..10_000): mocked full slice with ROI bits set
        let mut words = vec![0_u32; 10_000];
        if let Some(slot) = words.first_mut() {
            *slot = 42;
        }
        if let Some(slot) = words.get_mut(1) {
            *slot = 0x8000_002A;
        }
        if let Some(slot) = words.get_mut(8_192) {
            *slot = 0x8000_1234;
        }
        if let Some(slot) = words.get_mut(9_999) {
            *slot = 0x7FFF_FFFF;
        }
        handle.push_read_channels(Ok(words));
        // 8. stop()
        handle.push_exchange_raw(0, 5, vec![]);
        // 9. stored_spectra(): store_live, recall(2), clear_all, directory(2)
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, padded_cstr("CS137_REF", 128));
        // 10. nuclide_report(): set_nuclide_coefficient(1, 2.5), nuclide(1), set_roi_nuclide(1, 100, 50)
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, floats_be(&[12.5, 99.0]));
        handle.push_exchange_raw(0, 0, vec![]);
        // 11. device(): date (2026-12-20), set_date(1999, 12, 31), set_date(2087, 1, 2),
        //     battery_status (2 monitors: index 0 non-battery, index 1 battery),
        //     destructive commands (initialize, reset, erase_flash_full, power_off, set_serial_number)
        handle.push_exchange_raw(0, 0, words_be(&[20, 12, 26]));
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, words_be(&[2]));
        handle.push_exchange_raw(0, 0, padded_cstr("Core Temp", 128));
        handle.push_exchange_raw(0, 0, padded_cstr("Battery Voltage", 128));
        handle.push_exchange_raw(0, 0, padded_cstr("7.42 V", 128));
        handle.push_exchange_raw(0, 0, vec![]); // initialize
        handle.push_exchange_raw(0, 0, vec![]); // reset
        handle.push_exchange_raw(0, 0, vec![]); // erase_flash_full
        handle.push_exchange_raw(0, 0, vec![]); // power_off
        handle.push_exchange_raw(0, 0, vec![]); // set_serial_number
    }

    async fn assert_usb_e2e_status(dart: &DigiDart<MockTransport>) {
        let st = dart.status().await.unwrap();
        assert_eq!(st.live_time(), Duration::from_secs(5));
        assert_eq!(st.true_time(), Duration::from_secs(6));
        assert!(st.is_active());
        assert!(st.hv_overload());
        assert!(st.hv_enabled());
        assert!(st.pole_zero_needed());
        assert!(st.optimize_needed());
    }

    async fn assert_usb_e2e_hv(dart: &DigiDart<MockTransport>) {
        let hv = dart.hv().hv_reading().await.unwrap();
        assert_eq!(hv.voltage, 2_500);
        assert!(hv.enabled());
        assert!(!hv.overloaded());
        dart.hv().set_target_voltage(2_500).await.unwrap();
        dart.hv().enable().await.unwrap();
        dart.hv().set_polarity(Polarity::Positive).await.unwrap();
        let limits = dart.hv().voltage_limits().await.unwrap();
        assert_eq!((limits.min_volts, limits.max_volts), (0, 5_000));
        assert_eq!(
            dart.hv().list_shutdown_modes().await.unwrap(),
            "TTL ORTEC SMART"
        );
    }

    async fn assert_usb_e2e_amp(dart: &DigiDart<MockTransport>) {
        let fg = dart.amplifier().set_fine_gain(0.1).await.unwrap();
        assert!(fg.warnings.value_rounded());
        let blr_set = dart.amplifier().set_blr(50.0).await.unwrap();
        assert!((blr_set.value - 50.0).abs() < 1e-6_f64);
        assert!((dart.amplifier().blr().await.unwrap() - 51.0).abs() < 1e-6_f64);
        dart.amplifier().set_shaping_risetime(1.6).await.unwrap();
        dart.amplifier().set_shaping_flattop(0.8).await.unwrap();
        dart.amplifier().set_delay_collection(0.5).await.unwrap();
        dart.amplifier().stop_optimize().await.unwrap();
    }

    async fn assert_usb_e2e_adc_and_presets(dart: &DigiDart<MockTransport>) {
        assert_eq!(
            dart.adc().list_conversion_gains().await.unwrap(),
            &[512, 1024, 2048, 4096, 8192, 0x4000, 0x8000]
        );
        assert_eq!(
            dart.adc().live_time().await.unwrap(),
            Duration::from_secs(10)
        );
        assert_eq!(
            dart.adc().true_time().await.unwrap(),
            Duration::from_millis(12_500)
        );
        assert!((dart.adc().dead_time_percent().await.unwrap() - 20.0).abs() < 1e-9_f64);
        dart.adc().set_gate_mode(GateMode::Inhibit).await.unwrap();

        dart.presets()
            .set_live_preset_duration(Duration::from_secs(10))
            .await
            .unwrap();
        dart.presets().set_mda_preset(1.5, None).await.unwrap();
        assert_eq!(dart.presets().wait_preset().await.unwrap(), 12);
    }

    async fn assert_usb_e2e_start(dart: &DigiDart<MockTransport>) {
        let started = dart.start().await.unwrap();
        assert!(started.warnings.not_pole_zeroed());
        assert!(started.warnings.hv_disabled());
        assert_eq!(started.power_up_alert, Some(PowerUpAlert::BatteryDataLost));
        assert_eq!(dart.last_warnings().await.raw(), 48);

        // SelftestPassed and clean query must preserve latched BatteryDataLost.
        let _ = dart.status().await.unwrap();
        let _ = dart.adc().live_time_ticks().await.unwrap();
        assert_eq!(
            dart.take_power_up_alert().await,
            Some(PowerUpAlert::BatteryDataLost)
        );
        assert_eq!(dart.take_power_up_alert().await, None);
    }

    async fn assert_usb_e2e_spectrum(dart: &DigiDart<MockTransport>) {
        let spec = dart.read_spectrum(0..10_000).await.unwrap();
        assert_eq!(spec.start_channel, 0);
        assert_eq!(spec.counts.len(), 10_000);
        assert_eq!(spec.roi_flags.len(), 10_000);
        assert_eq!(
            (
                spec.counts.first().copied(),
                spec.roi_flags.first().copied()
            ),
            (Some(42), Some(false))
        );
        assert_eq!(
            (spec.counts.get(1).copied(), spec.roi_flags.get(1).copied()),
            (Some(42), Some(true))
        );
        assert_eq!(
            (
                spec.counts.get(8_192).copied(),
                spec.roi_flags.get(8_192).copied()
            ),
            (Some(0x1234), Some(true))
        );
        assert_eq!(
            (
                spec.counts.get(9_999).copied(),
                spec.roi_flags.get(9_999).copied()
            ),
            (Some(0x7FFF_FFFF), Some(false))
        );

        let stopped = dart.stop().await.unwrap();
        assert!(stopped.warnings.already_started_or_stopped());
    }

    async fn assert_usb_e2e_stored_and_nuclide(dart: &DigiDart<MockTransport>) {
        dart.stored_spectra().store_live().await.unwrap();
        dart.stored_spectra().recall(2).await.unwrap();
        dart.stored_spectra().clear_all().await.unwrap();
        assert_eq!(
            dart.stored_spectra().directory(2).await.unwrap(),
            "CS137_REF"
        );
        assert!(matches!(
            dart.stored_spectra().clear(2).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));

        dart.nuclide_report()
            .set_nuclide_coefficient(1, 2.5)
            .await
            .unwrap();
        let nuc = dart.nuclide_report().nuclide(1).await.unwrap();
        assert!((nuc.rate - 12.5).abs() < 1e-6_f32);
        assert!((nuc.activity - 99.0).abs() < 1e-6_f32);
        dart.nuclide_report()
            .set_roi_nuclide(1, 100, 50)
            .await
            .unwrap();
    }

    async fn assert_usb_e2e_date_and_battery(dart: &DigiDart<MockTransport>) {
        let date = dart.device().date().await.unwrap();
        assert_eq!((date.day, date.month, date.year), (20, 12, 26));
        assert_eq!(date.full_year(), 2026);
        assert!(matches!(
            dart.device().set_date(1987, 12, 31).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            dart.device().set_date(2088, 1, 1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        dart.device().set_date(1999, 12, 31).await.unwrap();
        dart.device().set_date(2087, 1, 2).await.unwrap();
    }

    async fn assert_usb_e2e_battery_and_maintenance(dart: &DigiDart<MockTransport>) {
        let battery = dart.device().battery_status().await.unwrap();
        assert_eq!(battery.monitors.len(), 1);
        assert_eq!(battery.monitors.first().map(|mon| mon.index), Some(1));
        assert_eq!(
            battery.monitors.first().map(|mon| mon.label.as_str()),
            Some("Battery Voltage")
        );
        assert_eq!(
            battery.monitors.first().map(|mon| mon.value.as_str()),
            Some("7.42 V")
        );

        dart.device().initialize().await.unwrap();
        dart.device().reset().await.unwrap();
        dart.device().erase_flash_full().await.unwrap();
        dart.device().power_off().await.unwrap();
        dart.device().set_serial_number("NEW-SN").await.unwrap();
    }

    fn assert_usb_e2e_wire_log_payloads(handle: &MockHandle) {
        let log = handle.recorded_exchanges();
        let by_opcode = |op: u16| log.iter().find(|entry| entry.opcode == op).unwrap();

        assert_eq!(by_opcode(opcodes::SET_HV_POLARITY).payload, words_be(&[1]));
        assert_eq!(
            by_opcode(opcodes::LIST_SHUTDOWN).expected_rx_payload_len,
            32
        );
        assert_eq!(
            by_opcode(opcodes::SET_GAIN_FINE).payload,
            88_437_u32.to_be_bytes().to_vec()
        );
        assert_eq!(by_opcode(opcodes::SET_BLRESTORE).payload, words_be(&[4]));
        assert_eq!(
            by_opcode(opcodes::SET_SHAPING_RISETIME).payload,
            words_be(&[8])
        );
        assert_eq!(
            by_opcode(opcodes::SET_SHAPING_FLATTOP).payload,
            words_be(&[8])
        );
        assert_eq!(
            by_opcode(opcodes::SET_DELAY_COLLECTION).payload,
            words_be(&[5])
        );

        // USB STOP_OPTIMIZE must send 0x00AA followed immediately by 0x00AB.
        let opt_idx = log
            .iter()
            .position(|entry| entry.opcode == opcodes::STOP_OPTIMIZE)
            .unwrap();
        assert_eq!(
            log.get(opt_idx.saturating_add(1)).map(|entry| entry.opcode),
            Some(opcodes::STOP_PZADJUST_AUTOMATIC)
        );
    }

    fn assert_usb_e2e_wire_log_policies(handle: &MockHandle) {
        let log = handle.recorded_exchanges();
        let by_opcode = |op: u16| log.iter().find(|entry| entry.opcode == op).unwrap();

        assert!(
            log.iter()
                .any(|entry| entry.opcode == opcodes::SET_GATE_INHIBIT_USB)
        );
        let mut mda_exp = 1.5_f32.to_be_bytes().to_vec();
        mda_exp.extend_from_slice(&20_u32.to_be_bytes());
        assert_eq!(by_opcode(opcodes::SET_MDA_PRESET).payload, mda_exp);

        let mut nuc_coef = 2.5_f32.to_be_bytes().to_vec();
        nuc_coef.extend_from_slice(&1_u32.to_be_bytes());
        assert_eq!(
            by_opcode(opcodes::SET_NUCLIDE_COEFFICIENT).payload,
            nuc_coef
        );
        assert_eq!(
            by_opcode(opcodes::SET_ROI_NUCLIDE).payload,
            words_be(&[100, 50, 1])
        );

        // SET_DATE encodes (day, month, year_2digit) using 1988..=2087 sliding window.
        let date_writes: Vec<&[u8]> = log
            .iter()
            .filter(|entry| entry.opcode == opcodes::SET_DATE)
            .map(|entry| entry.payload.as_slice())
            .collect();
        assert_eq!(
            date_writes,
            vec![
                words_be(&[31, 12, 99]).as_slice(),
                words_be(&[2, 1, 87]).as_slice(),
            ]
        );

        // Every destructive/identity command must enforce RetryPolicy::Never.
        for op in [
            opcodes::INITIALIZE,
            opcodes::RESET,
            opcodes::ERASE_FLASH_FULL,
            opcodes::OFF,
            opcodes::SET_SNUM,
        ] {
            assert_eq!(by_opcode(op).retry, RetryPolicy::Never);
        }

        let reads = handle.recorded_channel_reads();
        assert_eq!(reads.len(), 1);
        assert_eq!(reads.first().map(|read| read.start_channel), Some(0));
        assert_eq!(reads.first().map(|read| read.count), Some(10_000));
    }

    #[tokio::test]
    async fn usb_end_to_end_session_workflow() {
        let mut mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        mock.set_serial_number(Some("DD-USB-001".to_owned()));
        let handle = mock.handle();

        let dart = DigiDart::from_transport(mock);

        // Zero-traffic connect: attaching mid-acquisition must never probe the instrument.
        assert_eq!(dart.transport_kind(), TransportKind::Usb);
        assert_eq!(dart.model(), DigiDartModel::DigiDart);
        assert_eq!(handle.recorded_exchanges(), Vec::new());
        assert_eq!(handle.recorded_channel_reads(), Vec::new());

        // Local identity/capabilities send zero wire traffic.
        assert_eq!(dart.device().serial_number().await.unwrap(), "DD-USB-001");
        assert_eq!(dart.device().features().count_ones(), 41);
        assert_eq!(
            dart.device().configuration_mask(),
            [0x7FFF_FFFF, 0x8000_0000]
        );
        let info = dart.device().model_info();
        assert_eq!(info.transport, TransportKind::Usb);
        assert_eq!(info.model, DigiDartModel::DigiDart);
        assert_eq!(info.features, dart.device().features());
        assert_eq!(handle.recorded_exchanges(), Vec::new());

        push_usb_e2e_responses(&handle);
        assert_usb_e2e_status(&dart).await;
        assert_usb_e2e_hv(&dart).await;
        assert_usb_e2e_amp(&dart).await;
        assert_usb_e2e_adc_and_presets(&dart).await;
        assert_usb_e2e_start(&dart).await;
        assert_usb_e2e_spectrum(&dart).await;
        assert_usb_e2e_stored_and_nuclide(&dart).await;
        assert_usb_e2e_date_and_battery(&dart).await;
        assert_usb_e2e_battery_and_maintenance(&dart).await;
        assert_usb_e2e_wire_log_payloads(&handle);
        assert_usb_e2e_wire_log_policies(&handle);
    }

    async fn verify_lf_model_divergences() {
        // DigiDart-LF conversion gains require zero wire traffic; features differ from classic.
        let lf_mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDartLf);
        let lf_handle = lf_mock.handle();
        let lf = DigiDart::from_transport(lf_mock);
        assert_eq!(lf.device().features().count_ones(), 39);
        assert_eq!(
            lf.adc().list_conversion_gains().await.unwrap(),
            &[512, 1024, 2048]
        );
        assert!(matches!(
            lf.adc().set_conversion_gain(4_096).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(lf_handle.recorded_exchanges(), Vec::new());
    }

    fn push_rs232_transport_divergence_script(ser_handle: &MockHandle) {
        ser_handle.push_exchange_raw(0, 0, vec![]); // stop_optimize (0x00AA only)
        ser_handle.push_exchange_raw(0, 0, vec![]); // set_gate_mode(Inhibit -> 0x0122)
        ser_handle.push_exchange_raw(0, 0, vec![]); // set_gain_adjustment(-500) un-negated
        ser_handle.push_exchange_raw(0, 0, vec![]); // set_zero_adjustment(-12) un-negated
        ser_handle.push_exchange_raw(0, 0, vec![]); // set_threshold_negative(-100) un-negated
        ser_handle.push_exchange_raw(0, 0, vec![]); // set_fine_gain(0.25) exact & unclamped on RS-232
        ser_handle.push_exchange_raw(0, 0, vec![]); // set_delay_collection(0.5 -> 5)
        ser_handle.push_exchange_raw(0, 0, words_be(&[5])); // delay_collection() -> 0.25
        ser_handle.push_exchange_raw(0, 0, padded_cstr("SER12345", 8)); // serial_number (remote 8 B)
        ser_handle.push_exchange_raw(0, 0, padded_cstr("CFG96", 96)); // configuration (no-arg 96 B)
    }

    async fn assert_rs232_transport_divergence_calls(ser: &DigiDart<MockTransport>) {
        ser.amplifier().stop_optimize().await.unwrap();
        ser.adc().set_gate_mode(GateMode::Inhibit).await.unwrap();
        ser.stabilizer().set_gain_adjustment(-500).await.unwrap();
        ser.stabilizer().set_zero_adjustment(-12).await.unwrap();
        ser.amplifier().set_threshold_negative(-100).await.unwrap();
        let fg = ser.amplifier().set_fine_gain(0.25).await.unwrap();
        assert!(!fg.warnings.value_rounded());
        ser.amplifier().set_delay_collection(0.5).await.unwrap();
        assert!((ser.amplifier().delay_collection().await.unwrap() - 0.25).abs() < 1e-6_f64);
    }

    async fn assert_rs232_transport_divergence_queries(ser: &DigiDart<MockTransport>) {
        assert_eq!(ser.device().serial_number().await.unwrap(), "SER12345");
        assert_eq!(ser.device().configuration().await.unwrap(), "CFG96");

        // USB-only APIs fail loudly with UnsupportedModel on RS-232.
        assert!(matches!(
            ser.presets().wait_preset().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            ser.stored_spectra().directory(0).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
    }

    fn assert_rs232_transport_divergence_log_head(
        slog: &[digidart::transport::mock::RecordedExchange],
    ) {
        assert_eq!(slog.len(), 10);
        assert_eq!(
            slog.first().map(|entry| entry.opcode),
            Some(opcodes::STOP_OPTIMIZE)
        );
        assert_eq!(
            slog.get(1).map(|entry| entry.opcode),
            Some(opcodes::SET_GATE_INHIBIT_SERIAL)
        );
        assert_eq!(
            slog.get(2).map(|entry| entry.payload.as_slice()),
            Some(&(-500_i32).to_be_bytes()[..])
        );
        assert_eq!(
            slog.get(3).map(|entry| entry.payload.as_slice()),
            Some(&(-12_i32).to_be_bytes()[..])
        );
        assert_eq!(
            slog.get(4).map(|entry| entry.payload.as_slice()),
            Some(&(-100_i32).to_be_bytes()[..])
        );
    }

    fn assert_rs232_transport_divergence_log_tail(
        slog: &[digidart::transport::mock::RecordedExchange],
    ) {
        let fg_bytes: [u8; 4] = slog
            .get(5)
            .map_or(&[][..], |entry| entry.payload.as_slice())
            .try_into()
            .unwrap();
        let fg_raw = u32::from_be_bytes(fg_bytes);
        assert_eq!(fg_raw, 49_152);
        assert_eq!(
            slog.get(6).map(|entry| entry.payload.as_slice()),
            Some(words_be(&[5]).as_slice())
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
            Some(opcodes::SHOW_CONFIGURATION)
        );
        assert_eq!(
            slog.get(9).map(|entry| entry.payload.as_slice()),
            Some(&[][..])
        );
        assert_eq!(
            slog.get(9).map(|entry| entry.expected_rx_payload_len),
            Some(96)
        );
    }

    async fn verify_rs232_transport_divergences() {
        // RS-232 behavioral divergences against MockTransport.
        let ser_mock = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser_mock.handle();
        let ser = DigiDart::from_transport(ser_mock);
        assert_eq!(ser.device().features().count_ones(), 42);
        assert!(ser.device().features().is_feature(32)); // MIOFEAT_DOWNLOAD
        assert!(!ser.device().features().is_feature(94)); // NOT MIOFEAT_RS232

        push_rs232_transport_divergence_script(&ser_handle);
        assert_rs232_transport_divergence_calls(&ser).await;
        assert_rs232_transport_divergence_queries(&ser).await;
        let slog = ser_handle.recorded_exchanges();
        assert_rs232_transport_divergence_log_head(&slog);
        assert_rs232_transport_divergence_log_tail(&slog);
    }

    #[tokio::test]
    async fn digidart_lf_and_rs232_model_and_transport_divergences() {
        verify_lf_model_divergences().await;
        verify_rs232_transport_divergences().await;
    }

    fn assert_usb_dialog_hex_vectors() {
        // USB framing vectors
        assert_eq!(encode_usb_frame(0x00A5, &[], 0), [0xA5, 0x00, 0x02, 0x00]);
        assert_eq!(encode_usb_frame(0x00A9, &[], 0), [0xA9, 0x00, 0x02, 0x00]);
        assert_eq!(
            encode_usb_frame(0x0002, &words_be(&[0, 0x8000]), 0),
            [
                0x02, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00
            ]
        );
        assert_eq!(
            encode_usb_frame(0x0048, &words_be(&[100, 250]), 0),
            [
                0x48, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0xFA
            ]
        );
        assert_eq!(encode_usb_frame(0x0093, &[], 16), [0x93, 0x00, 0x12, 0x00]);
        assert_eq!(encode_usb_frame(0x007D, &[], 4), [0x7D, 0x00, 0x06, 0x00]);
        assert_eq!(
            encode_usb_frame(0x0036, &88_437_u32.to_be_bytes(), 0),
            [0x36, 0x00, 0x02, 0x00, 0x00, 0x01, 0x59, 0x75]
        );
        assert_eq!(
            encode_usb_frame(0x004B, &8_u32.to_be_bytes(), 0),
            [0x4B, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x08]
        );
        assert_eq!(
            encode_usb_frame(0x004A, &8_u32.to_be_bytes(), 0),
            [0x4A, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x08]
        );
        assert_eq!(
            encode_usb_frame(0x0030, &5_u32.to_be_bytes(), 0),
            [0x30, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x05]
        );
        assert_eq!(encode_usb_frame(0x0116, &[], 0), [0x16, 0x01, 0x02, 0x00]);
        assert_eq!(
            encode_usb_frame(0x00C5, b"ABC\0", 0),
            [0xC5, 0x00, 0x02, 0x00, 0x41, 0x42, 0x43, 0x00]
        );
    }

    fn assert_usb_query_data_hex_vectors() {
        // USB 64-byte boundary pad: 4 B hdr + 59 x 'A' + NUL = 64 B -> appended 0x00 (65 B total).
        let mut snum_payload = vec![0x41_u8; 59];
        snum_payload.push(0x00);
        let padded = encode_usb_frame(0x004F, &snum_payload, 0);
        assert_eq!(padded.len(), 65);
        assert_eq!(padded.get(..4), Some(&[0x4F, 0x00, 0x02, 0x00][..]));
        assert_eq!(padded.get(63..), Some(&[0x00, 0x00][..]));

        // USB bulk spectrum read & SHOW_SPECTRUM_RAW vectors
        assert_eq!(
            encode_usb_frame_raw_rx(0x00BB, &words_be(&[0, 8_192]), 8_192 * 4 + 4),
            [
                0xBB, 0x00, 0x04, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00
            ]
        );
        assert_eq!(
            encode_usb_frame_raw_rx(0x00BB, &words_be(&[8_192, 128]), 128 * 4 + 4),
            [
                0xBB, 0x00, 0x04, 0x02, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x80
            ]
        );
        assert_eq!(
            encode_usb_frame_raw_rx(0x0126, &words_be(&[0, 1_024]), 1_024 * 4 + 4),
            [
                0x26, 0x01, 0x04, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00
            ]
        );

        // USB 16-bit compressed ([0x00, 0x01]) LE decode vectors (index 0 must NOT be skipped).
        let compressed = [
            0x00, 0x01, 0x00, 0x00, // compressed header
            0x2A, 0x00, // 0x002A -> 42 (ROI=false)
            0x2A, 0x80, // 0x802A -> 0x8000_002A (ROI=true)
            0xFF, 0x7F, // 0x7FFF -> 0x7FFF_FFFF (sign-extended)
            0xFF, 0xFF, // 0xFFFF -> 0xFFFF_FFFF (ROI + sign-extended)
        ];
        assert_eq!(
            decode_usb_spectrum_chunk(&compressed, 4).unwrap(),
            vec![0x0000_002A, 0x8000_002A, 0x7FFF_FFFF, 0xFFFF_FFFF]
        );

        // USB 32-bit uncompressed LE spectrum decode
        let mut usb32 = vec![0x00, 0x00, 0x00, 0x00];
        usb32.extend_from_slice(&0x0000_0123_u32.to_le_bytes());
        usb32.extend_from_slice(&0x8000_0456_u32.to_le_bytes());
        assert_eq!(
            decode_usb_spectrum_chunk(&usb32, 2).unwrap(),
            vec![0x0000_0123, 0x8000_0456]
        );
    }

    fn assert_serial_wire_hex_vectors() {
        // RS-232 10-byte framing vectors
        assert_eq!(
            encode_serial_frame(0x00A5, &[], 0),
            [0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x02, 0xA5, 0x00]
        );
        assert_eq!(
            encode_serial_frame(0x0093, &[], 16),
            [0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x12, 0x93, 0x00]
        );
        assert_eq!(
            encode_serial_frame(0x0048, &words_be(&[100, 250]), 0),
            [
                0x00, 0x00, 0x00, 0x12, 0x00, 0x00, 0x00, 0x02, 0x48, 0x00, 0x00, 0x00, 0x00, 0x64,
                0x00, 0x00, 0x00, 0xFA
            ]
        );
        assert_eq!(
            encode_serial_frame(0x0122, &[], 0),
            [0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x02, 0x22, 0x01]
        );
        assert_eq!(
            encode_serial_frame(0x00BB, &words_be(&[0]), 512),
            [
                0x00, 0x00, 0x00, 0x0E, 0x00, 0x00, 0x02, 0x02, 0xBB, 0x00, 0x00, 0x00, 0x00, 0x00
            ]
        );
        assert_eq!(
            encode_serial_frame(0x00BB, &words_be(&[128]), 512),
            [
                0x00, 0x00, 0x00, 0x0E, 0x00, 0x00, 0x02, 0x02, 0xBB, 0x00, 0x00, 0x00, 0x00, 0x80
            ]
        );

        // RS-232 0x00BB BE spectrum decode
        let mut ser_chunk = vec![0x00, 0x00];
        ser_chunk.extend_from_slice(&0x0000_0123_u32.to_be_bytes());
        ser_chunk.extend_from_slice(&0x8000_0456_u32.to_be_bytes());
        assert_eq!(
            decode_serial_spectrum_chunk(&ser_chunk, 2).unwrap(),
            vec![0x0000_0123, 0x8000_0456]
        );
    }

    #[test]
    fn wire_hex_vectors_match_frame_codecs() {
        assert_usb_dialog_hex_vectors();
        assert_usb_query_data_hex_vectors();
        assert_serial_wire_hex_vectors();
    }

    #[cfg(feature = "serial")]
    async fn read_serial_req(io: &mut tokio::io::DuplexStream) -> (u16, u32, Vec<u8>) {
        use tokio::io::AsyncReadExt as _;

        let mut hdr = [0_u8; 10];
        io.read_exact(&mut hdr).await.unwrap();
        let tx_len = usize::try_from(u32::from_be_bytes(hdr[0..4].try_into().unwrap())).unwrap();
        let rx_len = u32::from_be_bytes(hdr[4..8].try_into().unwrap());
        let opcode = u16::from_le_bytes([hdr[8], hdr[9]]);
        let mut payload = vec![0_u8; tx_len.saturating_sub(10)];
        io.read_exact(&mut payload).await.unwrap();
        (opcode, rx_len, payload)
    }

    #[cfg(feature = "serial")]
    async fn expect_serial_req_and_reply(
        server_io: &mut tokio::io::DuplexStream,
        expected_op: u16,
        expected_rx_len: u32,
        expected_payload: &[u8],
        reply_payload: &[u8],
    ) {
        use tokio::io::AsyncWriteExt as _;

        let (op, rx_len, payload) = read_serial_req(server_io).await;
        assert_eq!(op, expected_op);
        assert_eq!(rx_len, expected_rx_len);
        assert_eq!(payload, expected_payload);
        let mut resp = vec![0x00, 0x00];
        resp.extend_from_slice(reply_payload);
        server_io.write_all(&resp).await.unwrap();
    }

    #[cfg(feature = "serial")]
    async fn run_mock_serial_peer(
        mut server_io: tokio::io::DuplexStream,
        server_req1_received: std::sync::Arc<tokio::sync::Notify>,
        server_req1_cancelled: std::sync::Arc<tokio::sync::Notify>,
        server_stale_sent: std::sync::Arc<tokio::sync::Notify>,
    ) {
        use tokio::io::AsyncWriteExt as _;

        // 1. SHOW_STATUS (0x0093)
        expect_serial_req_and_reply(
            &mut server_io,
            opcodes::SHOW_STATUS,
            18,
            &[],
            &words_be(&[100, 125, 1, (1_u32 << 1_u32) | (1_u32 << 2_u32)]),
        )
        .await;
        // 2. SHOW_VERSION (0x009E, 32 B RS-232)
        expect_serial_req_and_reply(
            &mut server_io,
            opcodes::SHOW_VERSION,
            34,
            &[],
            &padded_cstr("FW-2.34", 32),
        )
        .await;
        // 3. SHOW_CONFIGURATION (0x0061, no-arg, 96 B RS-232)
        expect_serial_req_and_reply(
            &mut server_io,
            opcodes::SHOW_CONFIGURATION,
            98,
            &[],
            &padded_cstr("SERIAL-CFG-96", 96),
        )
        .await;
        // 4. SHOW_SNUM (0x0092, 8 B RS-232)
        expect_serial_req_and_reply(
            &mut server_io,
            opcodes::SHOW_SNUM_SERIAL,
            10,
            &[],
            &padded_cstr("RS000042", 8),
        )
        .await;
        // 5. SET_GAIN_ADJUSTMENT (-500, un-negated on RS-232)
        expect_serial_req_and_reply(
            &mut server_io,
            opcodes::SET_GAIN_ADJUSTMENT,
            2,
            &(-500_i32).to_be_bytes(),
            &[],
        )
        .await;

        // 6. read_spectrum(0..300): 3 chunks of 128 channels (0, 128, 256)
        for chunk_start in [0_u32, 128, 256] {
            let mut chunk_words = Vec::with_capacity(512);
            for idx in 0..128_u32 {
                let ch = chunk_start.saturating_add(idx);
                let roi_bit = if ch % 3 == 0 { 0x8000_0000 } else { 0 };
                let val = ch.saturating_mul(10).saturating_add(7);
                chunk_words.extend_from_slice(&(roi_bit | val).to_be_bytes());
            }
            expect_serial_req_and_reply(
                &mut server_io,
                opcodes::READ_DATA,
                514,
                &chunk_start.to_be_bytes(),
                &chunk_words,
            )
            .await;
        }

        // 7. Cancelled in-flight SHOW_VERSION: notify client, wait for drop, inject stale bytes.
        let (cancelled_op, cancelled_rx_len, _) = read_serial_req(&mut server_io).await;
        assert_eq!(
            (cancelled_op, cancelled_rx_len),
            (opcodes::SHOW_VERSION, 34)
        );
        server_req1_received.notify_one();
        server_req1_cancelled.notified().await;
        server_io
            .write_all(&[0xDE, 0xAD, 0xBE, 0xEF, 0x99])
            .await
            .unwrap();
        server_stale_sent.notify_one();

        // 8. After client drains stale bytes, answer SHOW_STATUS cleanly.
        expect_serial_req_and_reply(
            &mut server_io,
            opcodes::SHOW_STATUS,
            18,
            &[],
            &words_be(&[500, 600, 0, 1_u32 << 1_u32]),
        )
        .await;
    }

    #[cfg(feature = "serial")]
    #[tokio::test]
    async fn serial_transport_duplex_end_to_end_and_desync_recovery() {
        use std::sync::Arc;

        use digidart::{SerialConfig, SerialTransport};
        use tokio::sync::Notify;

        let (client_io, server_io) = tokio::io::duplex(4_096);
        let config = SerialConfig {
            read_timeout: Duration::from_millis(250),
            read_per_byte_timeout: Duration::from_millis(1),
            write_timeout: Duration::from_millis(250),
            max_retries: 2,
            drain_timeout: Duration::from_millis(80),
            ..SerialConfig::default()
        };
        let transport = SerialTransport::from_io(client_io, config);
        let dart = DigiDart::from_transport(transport);

        let req1_received = Arc::new(Notify::new());
        let req1_cancelled = Arc::new(Notify::new());
        let stale_sent = Arc::new(Notify::new());
        let server = tokio::spawn(run_mock_serial_peer(
            server_io,
            Arc::clone(&req1_received),
            Arc::clone(&req1_cancelled),
            Arc::clone(&stale_sent),
        ));

        let st = dart.status().await.unwrap();
        assert_eq!(st.live_time(), Duration::from_secs(2));
        assert_eq!(st.true_time(), Duration::from_millis(2_500));
        assert!(st.is_active());
        assert!(st.hv_enabled());
        assert!(!st.hv_overload());

        assert_eq!(dart.device().version().await.unwrap(), "FW-2.34");
        assert_eq!(
            dart.device().configuration().await.unwrap(),
            "SERIAL-CFG-96"
        );
        assert_eq!(dart.device().serial_number().await.unwrap(), "RS000042");
        dart.stabilizer().set_gain_adjustment(-500).await.unwrap();

        let spec = dart.read_spectrum(0..300).await.unwrap();
        assert_eq!(spec.start_channel, 0);
        assert_eq!(spec.counts.len(), 300);
        assert_eq!(spec.roi_flags.len(), 300);
        for ch in 0..300_u32 {
            let idx = usize::try_from(ch).unwrap_or(0);
            assert_eq!(spec.counts.get(idx).copied(), Some(ch * 10 + 7));
            assert_eq!(spec.roi_flags.get(idx).copied(), Some(ch % 3 == 0));
        }

        // Cancel an in-flight query deterministically after the peer receives the request.
        let device = dart.device();
        let unexpected = tokio::select! {
            res = device.version() => Some(res),
            () = req1_received.notified() => None,
        };
        assert!(
            unexpected.is_none(),
            "expected mid-flight cancellation, got {unexpected:?}"
        );
        req1_cancelled.notify_one();
        stale_sent.notified().await;

        let recovered = dart.status().await.unwrap();
        assert_eq!(recovered.live_ticks, 500);
        assert_eq!(recovered.true_ticks, 600);
        assert!(!recovered.is_active());

        server.await.unwrap();
    }

    #[cfg(feature = "serde")]
    fn assert_serde_round_trip<T>(value: &T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(value).unwrap();
        let decoded: T = serde_json::from_str(&json).unwrap();
        assert_eq!(&decoded, value);
    }

    #[cfg(feature = "serde")]
    fn serde_round_trip_core_types() {
        #[cfg(feature = "ascii")]
        use digidart::ChannelWindow;
        use digidart::{
            DetectorMode, DeviceStatus, FeatureMask, FineGainRange, HvLimits, HvReading,
            MdaCoefficients, OperatingMode, PeakAlignment, PoleZeroState, RoiBounds,
            SampleThreshold, SampleTrigger, ShutdownMode, SmartDetectorInfo, Spectrum,
            StateOfHealth, StepRange,
        };

        assert_serde_round_trip(&Spectrum {
            start_channel: 128,
            counts: vec![1, 2, 3, 42],
            roi_flags: vec![false, true, false, true],
        });
        #[cfg(feature = "ascii")]
        assert_serde_round_trip(&ChannelWindow {
            start: 256,
            length: 1_024,
        });
        assert_serde_round_trip(&DeviceStatus::from_words([10, 20, 1, 6]));
        assert_serde_round_trip(&StateOfHealth::from_raw(0));
        assert_serde_round_trip(&FeatureMask::DIGIDART);
        assert_serde_round_trip(&HvReading {
            voltage: 2_500,
            status: 6,
        });
        assert_serde_round_trip(&HvLimits {
            min_volts: 0,
            max_volts: 5_000,
        });
        assert_serde_round_trip(&Polarity::Negative);
        assert_serde_round_trip(&ShutdownMode::Smart1);
        assert_serde_round_trip(&SmartDetectorInfo {
            present: true,
            serial_number: "SD-01".to_owned(),
            model: "GEM-30".to_owned(),
            version: "1.0".to_owned(),
            recommended_voltage: "+3200".to_owned(),
            temperature_c: -185.5,
            dim_enabled: true,
            state_of_health: StateOfHealth::from_raw(0),
        });
        let fg_range = FineGainRange {
            min_value: 88_437.0 / 196_608.0,
            max_value: 196_607.0 / 196_608.0,
            min_index: 88_437,
            max_index: 196_607,
        };
        let fg_decoded: FineGainRange =
            serde_json::from_str(&serde_json::to_string(&fg_range).unwrap()).unwrap();
        assert_eq!(fg_decoded.min_index, fg_range.min_index);
        assert_eq!(fg_decoded.max_index, fg_range.max_index);
        assert!((fg_decoded.min_value - fg_range.min_value).abs() < 1e-15_f64);
        assert!((fg_decoded.max_value - fg_range.max_value).abs() < 1e-15_f64);
        assert_serde_round_trip(&StepRange {
            min: 0.3,
            max: 2.4,
            min_raw: 3,
            max_raw: 24,
        });
        assert_serde_round_trip(&PoleZeroState {
            enabled: true,
            value: 1_024,
        });
        assert_serde_round_trip(&OperatingMode::Sample);
        assert_serde_round_trip(&SampleTrigger::Pkd);
        assert_serde_round_trip(&SampleThreshold {
            enabled: true,
            value: -42,
        });
        assert_serde_round_trip(&GateMode::Anticoincidence);
        assert_serde_round_trip(&MdaCoefficients {
            coeff_a: 1.0,
            coeff_b: 2.0,
            coeff_c: 3.0,
        });
        assert_serde_round_trip(&RoiBounds {
            start: 100,
            length: 50,
        });
        assert_serde_round_trip(&DetectorMode::NaI);
        assert_serde_round_trip(&PeakAlignment {
            auto: true,
            value: 3,
        });
    }

    #[cfg(feature = "serde")]
    fn serde_round_trip_status_and_transport_types() {
        #[cfg(feature = "ascii")]
        use digidart::AsciiResponse;
        use digidart::{
            BackdoorResponse, BatteryStatus, CommandOutcome, DeviceDate, DeviceTime, FeatureMask,
            FirmwareError, FirmwareErrorKind, FirmwareWarnings, ModelInfo, MonitorReading,
            NuclideReading, Radix, RawResponse, RoundedOutcome, classify_status,
        };

        assert_serde_round_trip(&NuclideReading {
            rate: 12.5,
            activity: 99.0,
        });
        assert_serde_round_trip(&ModelInfo {
            transport: TransportKind::Usb,
            model: DigiDartModel::DigiDartLf,
            features: FeatureMask::DIGIDART_LF,
        });
        let monitor = MonitorReading {
            index: 1,
            label: "Battery Voltage".to_owned(),
            value: "7.42 V".to_owned(),
        };
        assert_serde_round_trip(&monitor);
        assert_serde_round_trip(&BatteryStatus {
            monitors: vec![monitor],
        });
        assert_serde_round_trip(&DeviceDate {
            day: 20,
            month: 12,
            year: 26,
        });
        assert_serde_round_trip(&DeviceTime {
            hour: 22,
            minute: 50,
            second: 44,
        });
        assert_serde_round_trip(&Radix::Binary);
        let outcome = classify_status(3, 48).unwrap();
        assert_serde_round_trip(&outcome);
        assert_serde_round_trip(&BackdoorResponse {
            outcome,
            value: Some(0xDEAD_BEEF),
        });
        assert_serde_round_trip(&BackdoorResponse {
            outcome,
            value: None,
        });
        assert_serde_round_trip(&RoundedOutcome::from_outcome(88_437_u32, outcome));
        assert_serde_round_trip(&FirmwareWarnings::from_raw(48));
        assert_serde_round_trip(&PowerUpAlert::BatteryDataLost);
        let fw_err: FirmwareError = classify_status(131, 135).unwrap_err();
        assert_eq!(fw_err.kind, FirmwareErrorKind::AcquisitionInProgress);
        assert_serde_round_trip(&fw_err);
        assert_serde_round_trip(&DigiDartError::Firmware(fw_err));
        assert_serde_round_trip(&TransportKind::Serial);
        assert_serde_round_trip(&DigiDartModel::DigiDart);
        assert_serde_round_trip(&RetryPolicy::Never);
        assert_serde_round_trip(&RawResponse {
            macro_code: 0,
            micro_code: 64,
            payload: vec![1, 2, 3, 4],
        });
        #[cfg(feature = "ascii")]
        assert_serde_round_trip(&AsciiResponse {
            dollar: Some("$A001246\n".to_owned()),
            percent: "%000000069\r".to_owned(),
            macro_code: 0,
            micro_code: 0,
            warnings: FirmwareWarnings::empty(),
            power_up_alert: None,
        });
        let _: CommandOutcome = outcome;
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_across_public_types() {
        serde_round_trip_core_types();
        serde_round_trip_status_and_transport_types();
    }
}
