//! Public-boundary wire integration tests for USB `Detective-X` (`PID 0x003F`) and all 6
//! legacy `Detective`-family variants.
//!
//! Compiles and runs identically across all Cargo feature combinations (`--no-default-features`
//! through `--all-features`).

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use detective_x::transport::{
        BoxFuture, MockUsbTransport, UsbExchangeKind, default_cooler_status_bytes,
        default_hprds_bytes, default_vmon3_bytes,
    };
    use detective_x::usb::{
        MAX_LIST_CHUNK_BYTES_DETECTIVE_X, MAX_LIST_CHUNK_BYTES_LEGACY,
        MAX_SET_DATA_CHUNK_CHANNELS, PHA_VIEW1_OFFSET, SET_DATA_TX_LEN, opcodes,
    };
    use detective_x::{
        AcquisitionMode, AudioVolume, CalibrationInterval, ClickerSensitivity, DEV_SEG_DETECTIVE_X,
        DetectiveUsbVariant, DetectiveXError, DetectiveXUsb, GateMode, InstrumentClock, ListEvent,
        PID_DETECTIVE, PID_DETECTIVE_200, PID_DETECTIVE_X, PID_DETECTIVE_X_BOARD, PID_IDM_200,
        PID_LDM, PID_MICRO_DETECTIVE, PhaView, Polarity, ROI_BIT, Result, RetryPolicy,
        SampleTriggerMode, UsbTransport, frame_fs_dialog_tx, frame_hs_dialog_tx,
        needs_hs_zlp_drain,
    };

    /// Wrapper transport that rejects `SHOW_VMON_BINARY` (`0x01CB`) to verify fallback to
    /// `SHOW_DETECTOR_TEMPERATURE` (`0x00FC`).
    struct RejectVmonBinaryTransport {
        inner: MockUsbTransport,
    }

    impl UsbTransport for RejectVmonBinaryTransport {
        fn fs_dialog<'transport>(
            &'transport mut self,
            tx: &'transport [u8],
            expected_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            if tx.first_chunk::<2>().copied().map(u16::from_le_bytes)
                == Some(opcodes::SHOW_VMON_BINARY)
            {
                return Box::pin(async { Ok(vec![0x83, 0x85]) });
            }
            self.inner.fs_dialog(tx, expected_rx_len)
        }

        fn hs_dialog<'transport>(
            &'transport mut self,
            tx: &'transport [u8],
            max_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            self.inner.hs_dialog(tx, max_rx_len)
        }

        fn raw_fs_read(&mut self, max_rx_len: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
            self.inner.raw_fs_read(max_rx_len)
        }

        fn raw_fs_write<'transport>(
            &'transport mut self,
            tx: &'transport [u8],
        ) -> BoxFuture<'transport, Result<()>> {
            self.inner.raw_fs_write(tx)
        }

        fn serial_number(&self) -> Option<&str> {
            self.inner.serial_number()
        }

        fn variant(&self) -> DetectiveUsbVariant {
            self.inner.variant()
        }
    }

    fn fs_dialog_opcodes(mock: &MockUsbTransport) -> Vec<u16> {
        mock.exchanges()
            .iter()
            .filter(|exchange| exchange.kind == UsbExchangeKind::FsDialog)
            .filter_map(|exchange| {
                exchange
                    .tx
                    .first_chunk::<2>()
                    .copied()
                    .map(u16::from_le_bytes)
            })
            .collect()
    }

    fn verify_variant_framing(variant: DetectiveUsbVariant, is_dx: bool) {
        // Verify FS and HS TX framing helpers match Detective-X vs legacy wire rules.
        let fs_4b = [0x83_u8, 0x00, 0x06, 0x00];
        let framed_fs = frame_fs_dialog_tx(variant, &fs_4b);
        let hs_8b = [0x00_u8, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00];
        let framed_hs = frame_hs_dialog_tx(variant, &hs_8b);
        if is_dx {
            // Detective-X FS dialog: dev_seg = 0x01 + nCmdLen + 0x00 pad (= nCmdLen + 2)
            assert_eq!(framed_fs.len(), fs_4b.len().saturating_add(2));
            assert_eq!(framed_fs.first().copied(), Some(DEV_SEG_DETECTIVE_X));
            assert_eq!(framed_fs.get(1..5), Some(&fs_4b[..]));
            assert_eq!(framed_fs.get(5).copied(), Some(0x00));

            // 62-byte unframed command -> 62 + 2 == 64 -> extra 0x00 pad -> 65 bytes
            let fs_62b = vec![0xAA_u8; 62];
            let framed_62 = frame_fs_dialog_tx(variant, &fs_62b);
            assert_eq!(framed_62.len(), 65);
            assert_eq!(framed_62.first().copied(), Some(DEV_SEG_DETECTIVE_X));
            assert_eq!(framed_62.get(63).copied(), Some(0x00));
            assert_eq!(framed_62.get(64).copied(), Some(0x00));

            // Detective-X HS dialog: 9-byte OUT with dev_seg = 0x01
            assert_eq!(framed_hs.len(), 9);
            assert_eq!(framed_hs.first().copied(), Some(DEV_SEG_DETECTIVE_X));
            assert_eq!(framed_hs.get(1..9), Some(&hs_8b[..]));
        } else {
            // Legacy Detective FS dialog: 0-byte prefix, pad only on len % 64 == 0
            assert_eq!(framed_fs, fs_4b);
            let fs_64b = vec![0xBB_u8; 64];
            let framed_64 = frame_fs_dialog_tx(variant, &fs_64b);
            assert_eq!(framed_64.len(), 65);
            assert_eq!(framed_64.get(64).copied(), Some(0x00));

            // Legacy Detective HS dialog: 8-byte OUT without dev_seg
            assert_eq!(framed_hs, hs_8b);
        }
    }

    fn verify_variant_check_writes_and_fs(
        variant: DetectiveUsbVariant,
        inner_mock: &MockUsbTransport,
        is_dx: bool,
    ) {
        let check_writes: Vec<&[u8]> = inner_mock
            .exchanges()
            .iter()
            .filter(|exchange| exchange.kind == UsbExchangeKind::RawFsWrite)
            .map(|exchange| exchange.tx.as_slice())
            .collect();
        assert!(
            check_writes.len() >= 2,
            "{variant:?}: expected retry after stale packet"
        );
        let mut cw_iter = check_writes.iter();
        let first_write = cw_iter.next().unwrap();
        let second_write = cw_iter.next().unwrap();
        if is_dx {
            assert_eq!(*first_write, &[0x01, 0x9E, 0x00, 0xFF, 0x00]);
            assert_eq!(*second_write, &[0x01, 0x9E, 0x00, 0xFE, 0x00]);
        } else {
            assert_eq!(first_write.len(), 10);
            assert_eq!(first_write.get(0..4), Some(&[0x9E, 0x00, 0xFF, 0x00][..]));
            assert_eq!(second_write.len(), 10);
            assert_eq!(second_write.get(0..4), Some(&[0x9E, 0x00, 0xFE, 0x00][..]));
        }

        let first_fs = inner_mock
            .exchanges()
            .iter()
            .find(|exchange| exchange.kind == UsbExchangeKind::FsDialog)
            .unwrap();
        if is_dx {
            assert_eq!(first_fs.wire_tx.first().copied(), Some(DEV_SEG_DETECTIVE_X));
            assert_eq!(first_fs.wire_tx.len(), first_fs.tx.len().saturating_add(2));
        } else {
            assert_eq!(first_fs.wire_tx, first_fs.tx);
        }
    }

    fn verify_variant_hs_or_query_data(
        variant: DetectiveUsbVariant,
        inner_mock: &MockUsbTransport,
        is_dx: bool,
        uses_hs: bool,
    ) {
        let hs_exchanges: Vec<_> = inner_mock
            .exchanges()
            .iter()
            .filter(|exchange| exchange.kind == UsbExchangeKind::HsDialog)
            .collect();
        if uses_hs {
            assert!(
                !hs_exchanges.is_empty(),
                "{variant:?} must use HS data pipe"
            );
            let mut hs_iter = hs_exchanges.iter();
            let first_hs = hs_iter.next().unwrap();
            if is_dx {
                assert_eq!(first_hs.wire_tx.len(), 9);
                assert_eq!(first_hs.wire_tx.first().copied(), Some(DEV_SEG_DETECTIVE_X));
                let second_hs = hs_iter.next().unwrap();
                assert_eq!(second_hs.wire_tx.len(), 9);
                let v1_start = u32::from_le_bytes(*second_hs.tx.first_chunk::<4>().unwrap());
                assert_eq!(v1_start, PHA_VIEW1_OFFSET);
            } else {
                assert_eq!(first_hs.wire_tx.len(), 8);
            }
        } else {
            assert!(
                hs_exchanges.is_empty(),
                "PID 0x0010 Detective must never call HS data pipe"
            );
            let used_fs_query_data = fs_dialog_opcodes(inner_mock).contains(&opcodes::QUERY_DATA);
            assert!(
                used_fs_query_data,
                "PID 0x0010 Detective must fall back to FS QueryData (0x00BB)"
            );
        }
    }

    #[tokio::test]
    async fn all_7_usb_variants_wire_framing_check_for_usb_and_data_paths() {
        let expected_pids = [
            (DetectiveUsbVariant::Detective, PID_DETECTIVE, false, false),
            (
                DetectiveUsbVariant::MicroDetective,
                PID_MICRO_DETECTIVE,
                false,
                true,
            ),
            (
                DetectiveUsbVariant::Detective200,
                PID_DETECTIVE_200,
                false,
                true,
            ),
            (DetectiveUsbVariant::Ldm, PID_LDM, false, true),
            (DetectiveUsbVariant::Idm200, PID_IDM_200, false, true),
            (
                DetectiveUsbVariant::DetectiveXBoard,
                PID_DETECTIVE_X_BOARD,
                false,
                true,
            ),
            (DetectiveUsbVariant::DetectiveX, PID_DETECTIVE_X, true, true),
        ];

        for (variant, pid, is_dx, uses_hs) in expected_pids {
            assert_eq!(variant.pid(), pid);
            assert_eq!(DetectiveUsbVariant::from_pid(pid), Some(variant));
            assert_eq!(variant.uses_detective_x_framing(), is_dx);
            assert_eq!(variant.uses_dev_seg_prefix(), is_dx);
            assert_eq!(variant.uses_high_speed_get_data(), uses_hs);

            verify_variant_framing(variant, is_dx);

            // Connect with a stale USB buffer queued to verify CheckForUSB retry & probe length.
            let mut mock = MockUsbTransport::new(variant);
            mock.inject_stale_raw_fs_packet(vec![0xDE, 0xAD, 0xBE, 0xEF]);
            mock.set_pha_view0(&[11, 0x16_u32 | ROI_BIT, 33, 44]);
            mock.set_pha_view1(&[101, 202, 303, 404]);

            let client = DetectiveXUsb::connect_transport(mock).await.unwrap();
            assert_eq!(client.variant(), variant);

            // Read View 0 PHA range and verify FS vs HS path
            let v0 = client
                .acquisition()
                .read_spectrum_range(PhaView::View0, 0, 4)
                .await
                .unwrap();
            assert_eq!(v0.counts, vec![11, 22, 33, 44]);
            assert_eq!(v0.roi_flags, vec![false, true, false, false]);

            // View 1 (+0x4000) is supported ONLY on Detective-X (PID 0x003F)
            let v1_res = client
                .acquisition()
                .read_spectrum_range(PhaView::View1, 0, 4)
                .await;
            if is_dx {
                let v1 = v1_res.unwrap();
                assert_eq!(v1.counts, vec![101, 202, 303, 404]);
            } else {
                assert!(matches!(
                    v1_res,
                    Err(DetectiveXError::UnsupportedFeature {
                        feature: "PHA View 1 (+0x4000)",
                        ..
                    })
                ));
            }

            let inner_mock = client.into_inner();
            verify_variant_check_writes_and_fs(variant, &inner_mock, is_dx);
            verify_variant_hs_or_query_data(variant, &inner_mock, is_dx, uses_hs);
        }

        // Verify trailing ZLP drain predicate boundaries
        assert!(!needs_hs_zlp_drain(0, 512));
        assert!(needs_hs_zlp_drain(512, 512));
        assert!(needs_hs_zlp_drain(4096, 512));
        assert!(!needs_hs_zlp_drain(516, 512));
        assert!(needs_hs_zlp_drain(64, 64));
    }

    #[tokio::test]
    async fn connect_transport_is_strictly_non_destructive_preserving_hv_acq_spectrum_and_presets()
    {
        for variant in DetectiveUsbVariant::ALL {
            let mut mock = MockUsbTransport::new(variant);
            mock.set_pha_view0(&[500, 0x03E8_u32 | ROI_BIT, 1_500, 2_000]);
            mock.set_timers_ticks(250, 300); // 5.0 s live, 6.0 s real

            let pre = DetectiveXUsb::from_transport(mock);
            pre.hv().set_target(4_200).await.unwrap();
            pre.hv().enable().await.unwrap();
            pre.presets()
                .set_live_time(Duration::from_secs(60))
                .await
                .unwrap();
            pre.presets()
                .set_real_time(Duration::from_secs(90))
                .await
                .unwrap();
            pre.acquisition().start().await.unwrap();

            let mut pre_transport = pre.into_inner();
            pre_transport.clear_exchanges();

            let connect_client = DetectiveXUsb::connect_transport(pre_transport)
                .await
                .unwrap();

            // Confirm zero mutating opcodes and zero HS frames were sent during connect_transport.
            let post_transport = connect_client.into_inner();
            let allowed_probes = [
                opcodes::SHOW_MODE,
                opcodes::SHOW_MODE_MCA,
                opcodes::SHOW_FEATURES,
                opcodes::SHOW_GAIN_CONVERSION,
                opcodes::SHOW_SNUM,
            ];
            for ex in post_transport.exchanges() {
                assert_ne!(
                    ex.kind,
                    UsbExchangeKind::HsDialog,
                    "connect_transport must not issue HS data transfers on {variant:?}"
                );
                if ex.kind == UsbExchangeKind::FsDialog {
                    let bytes = ex
                        .tx
                        .first_chunk::<2>()
                        .copied()
                        .expect("FS probe exchange must contain a 2-byte opcode");
                    let opcode = u16::from_le_bytes(bytes);
                    assert!(
                        allowed_probes.contains(&opcode),
                        "unexpected non-probe opcode 0x{opcode:04X} during connect_transport on {variant:?}"
                    );
                }
            }

            // Re-wrap transport without re-running connect and confirm all instrument state survived.
            let reconnected = DetectiveXUsb::from_transport(post_transport);
            assert!(reconnected.hv().is_enabled().await.unwrap());
            assert_eq!(reconnected.hv().target().await.unwrap(), 4_200);
            assert!(reconnected.acquisition().is_running().await.unwrap());
            let presets = reconnected.presets().status().await.unwrap();
            assert_eq!(presets.live_time, Some(Duration::from_secs(60)));
            assert_eq!(presets.real_time, Some(Duration::from_secs(90)));

            let spec = reconnected
                .acquisition()
                .read_spectrum_range(PhaView::View0, 0, 4)
                .await
                .unwrap();
            assert_eq!(spec.counts, vec![500, 1_000, 1_500, 2_000]);
            assert_eq!(spec.roi_flags, vec![false, true, false, false]);
            assert_eq!(
                reconnected.acquisition().live_time().await.unwrap(),
                Duration::from_secs(5)
            );
            assert_eq!(
                reconnected.acquisition().real_time().await.unwrap(),
                Duration::from_secs(6)
            );
        }
    }

    #[tokio::test]
    async fn hv_bit_0x04_gate_single_frame_blrestore_and_idm200_shaping_rules() {
        // 1) HV status bit 0x04: negative polarity while disabled MUST report enabled == false!
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();
        client.hv().set_polarity(Polarity::Negative).await.unwrap();
        client.hv().set_target(3_000).await.unwrap();
        client.hv().disable().await.unwrap();
        assert!(
            !client.hv().is_enabled().await.unwrap(),
            "negative polarity (bit 0) with bit 2 clear must not report HV enabled"
        );
        let st_off = client.hv().status().await.unwrap();
        assert!(!st_off.enabled);
        assert_eq!(st_off.polarity, Some(Polarity::Negative));
        assert_eq!(st_off.actual_volts, 0.0_f64);

        client.hv().enable().await.unwrap();
        assert!(client.hv().is_enabled().await.unwrap());
        let st_on = client.hv().status().await.unwrap();
        assert!(st_on.enabled);
        assert_eq!(st_on.actual_volts, 3_000.0_f64);

        // 2) SET_GATE emits strictly a single frame with ZERO fallthrough into SET_VOLTAGE_COOLER (0x01A7).
        let mut mock_gate = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        mock_gate.clear_exchanges();
        let gate_client = DetectiveXUsb::from_transport(mock_gate);
        for mode in [
            GateMode::Off,
            GateMode::Coincident,
            GateMode::Anticoincident,
            GateMode::Inhibit,
        ] {
            gate_client.gate().set_mode(mode).await.unwrap();
            assert_eq!(gate_client.gate().mode().await.unwrap(), mode);
        }
        let gate_mock = gate_client.into_inner();
        let gate_ops = fs_dialog_opcodes(&gate_mock);
        assert_eq!(
            gate_ops,
            vec![
                opcodes::SET_GATE_OFF,
                opcodes::SHOW_GATE,
                opcodes::SET_GATE_COINCIDENT,
                opcodes::SHOW_GATE,
                opcodes::SET_GATE_ANTICOINCIDENT,
                opcodes::SHOW_GATE,
                opcodes::SET_GATE_INHIBIT,
                opcodes::SHOW_GATE,
            ]
        );
        assert!(!gate_ops.contains(&opcodes::SET_VOLTAGE_COOLER));

        // 3) SET_BLRESTORE exponential quantization & inverse decode
        let blr_client = DetectiveXUsb::connect_transport(MockUsbTransport::new(
            DetectiveUsbVariant::DetectiveX,
        ))
        .await
        .unwrap();
        let exact_blr = blr_client.amp().set_bl_restore(10.0).await.unwrap();
        assert!(!exact_blr.is_rounded());
        assert!((blr_client.amp().bl_restore().await.unwrap() - 10.0).abs() < 1e-9_f64);
        let rounded_blr = blr_client.amp().set_bl_restore(50.4).await.unwrap();
        assert!(rounded_blr.is_rounded());
        assert_eq!(rounded_blr.applied, 50.0_f64);
        let _blr_low_err = blr_client.amp().set_bl_restore(9.9).await.unwrap_err();
        let _blr_high_err = blr_client.amp().set_bl_restore(100.1).await.unwrap_err();

        // 4) IDM-200 ver[3] == 'M' shaping rise time enforces 3.2..=23.0 us vs standard 0.8..=23.0 us
        let idm_m = DetectiveXUsb::connect_transport(
            MockUsbTransport::new(DetectiveUsbVariant::Idm200).with_version("DETM-350"),
        )
        .await
        .unwrap();
        assert!((idm_m.shaping().rise_time_min_us().await.unwrap() - 3.2).abs() < 1e-9_f64);
        assert!(matches!(
            idm_m.shaping().set_rise_time_us(3.0).await,
            Err(DetectiveXError::InvalidParameter {
                name: "shaping_risetime_us",
                ..
            })
        ));
        let ok_idm = idm_m.shaping().set_rise_time_us(3.2).await.unwrap();
        assert!(!ok_idm.is_rounded());
        assert!((idm_m.shaping().rise_time_us().await.unwrap() - 3.2).abs() < 1e-9_f64);

        let idm_non_m = DetectiveXUsb::connect_transport(
            MockUsbTransport::new(DetectiveUsbVariant::Idm200).with_version("DETX-350"),
        )
        .await
        .unwrap();
        assert!((idm_non_m.shaping().rise_time_min_us().await.unwrap() - 0.8).abs() < 1e-9_f64);
        let _ok_non_m = idm_non_m.shaping().set_rise_time_us(0.8).await.unwrap();
    }

    #[tokio::test]
    async fn cooler_vmon3_hprds_telemetry_and_show_detector_temperature_fallback() {
        let mut mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        mock.set_cooler_status_bytes(default_cooler_status_bytes());
        mock.set_vmon3_bytes(default_vmon3_bytes());
        mock.set_hprds_bytes(default_hprds_bytes());
        mock.set_detector_temp_k(88.15);

        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();
        let cooler = client.cooler().status().await.unwrap();
        assert!((cooler.detector_temp - 88.15_f64).abs() < 1e-3_f64);
        assert_eq!(cooler.cooler_fan_speed, 3_000_i32);
        assert!(cooler.cooler_enabled);
        assert_eq!(cooler.serial, "CL-MOCK-01");

        let vmon3 = client.cooler().vmon3().await.unwrap();
        assert_eq!(vmon3.batt_life, 92);
        assert_eq!(vmon3.p3r3_mv, 3_300);
        assert_eq!(vmon3.n12_mv, -12_020);
        assert!((vmon3.detector_temp - 88.15_f64).abs() < 1e-3_f64);
        assert_eq!(vmon3.neutron_description, "He-3 Mock");

        let hprds = client.cooler().hprds().await.unwrap();
        assert_eq!(hprds.true_time_ticks, 500);
        assert_eq!(hprds.live_time_ticks, 490);
        assert_eq!(hprds.gammas, 420);
        assert_eq!(hprds.neutrons, 3);
        assert!((hprds.dose - 0.15_f32).abs() < 1e-5_f32);

        let temp_c = client
            .cooler()
            .crystal_temperature_c()
            .await
            .unwrap()
            .unwrap();
        assert!((temp_c - (-185.0)).abs() < 1e-2_f64);

        // Fallback when SHOW_VMON_BINARY (0x01CB) returns CommandRejected
        let mut fb_mock = MockUsbTransport::new(DetectiveUsbVariant::Detective);
        fb_mock.set_detector_temp_k(93.15);
        let fb_client =
            DetectiveXUsb::connect_transport(RejectVmonBinaryTransport { inner: fb_mock })
                .await
                .unwrap();
        assert!(matches!(
            fb_client.cooler().status().await,
            Err(DetectiveXError::CommandRejected {
                macro_code: 0x83,
                micro_code: 0x85,
            })
        ));
        let fb_temp = fb_client
            .cooler()
            .crystal_temperature_c()
            .await
            .unwrap()
            .unwrap();
        assert!((fb_temp - (-180.0)).abs() < 1e-2_f64);
        let fb_tel = fb_client.cooler().telemetry().await.unwrap();
        assert!((fb_tel.crystal_temp_c.unwrap() - (-180.0)).abs() < 1e-2_f64);
    }

    async fn verify_nuclide_controls(client: &DetectiveXUsb<MockUsbTransport>) {
        // NuclideControl: clear_nuclides (0x00D0), cal interval (0x015C / 0x015D), report lines (1-arg 0x016D)
        let report = client.nuclide().report().await.unwrap();
        assert_eq!(report, vec!["Cs-137 (661.7 keV) CONF=98%"]);
        client
            .nuclide()
            .set_calibration_interval(CalibrationInterval::Minutes120)
            .await
            .unwrap();
        assert_eq!(
            client.nuclide().calibration_interval().await.unwrap(),
            CalibrationInterval::Minutes120
        );
        client.nuclide().clear_nuclides().await.unwrap();
        assert_eq!(client.nuclide().isotope_count().await.unwrap(), 0);
        assert_eq!(
            client.nuclide().isotopes().await.unwrap(),
            Vec::<String>::new()
        );
    }

    async fn verify_audio_controls(client: &DetectiveXUsb<MockUsbTransport>) {
        // AudioControl
        client
            .audio()
            .set_headphone_volume(AudioVolume::Loud)
            .await
            .unwrap();
        assert_eq!(
            client.audio().headphone_volume().await.unwrap(),
            AudioVolume::Loud
        );
        client
            .audio()
            .set_speaker_volume(AudioVolume::Mute)
            .await
            .unwrap();
        assert_eq!(
            client.audio().speaker_volume().await.unwrap(),
            AudioVolume::Mute
        );
        client.audio().set_clicker_enabled(false).await.unwrap();
        assert!(!client.audio().clicker_enabled().await.unwrap());
        client
            .audio()
            .set_clicker_sensitivity(ClickerSensitivity::Maximum)
            .await
            .unwrap();
        assert_eq!(
            client.audio().clicker_sensitivity().await.unwrap(),
            ClickerSensitivity::Maximum
        );
    }

    async fn verify_insight_positive_and_auto(client: &DetectiveXUsb<MockUsbTransport>) {
        client.insight().set_auto_threshold(false).await.unwrap();
        assert!(!client.insight().auto_threshold().await.unwrap());
        client
            .insight()
            .set_positive_threshold(0x00FF_FFFF)
            .await
            .unwrap();
        assert_eq!(
            client.insight().positive_threshold().await.unwrap(),
            0x00FF_FFFF
        );
        assert!(matches!(
            client.insight().set_positive_threshold(0x0100_0000).await,
            Err(DetectiveXError::InvalidParameter {
                name: "positive_threshold",
                ..
            })
        ));
    }

    async fn verify_insight_negative_and_trigger(client: &DetectiveXUsb<MockUsbTransport>) {
        client
            .insight()
            .set_negative_threshold(-0x007F_FFFC_i32)
            .await
            .unwrap();
        assert_eq!(
            client.insight().negative_threshold().await.unwrap(),
            -0x007F_FFFC_i32
        );
        assert!(matches!(
            client.insight().set_negative_threshold(-0x007F_FFFD).await,
            Err(DetectiveXError::InvalidParameter {
                name: "negative_threshold",
                ..
            })
        ));
        assert!(matches!(
            client.insight().set_negative_threshold(1).await,
            Err(DetectiveXError::InvalidParameter {
                name: "negative_threshold",
                ..
            })
        ));
        client
            .insight()
            .set_trigger_mode(SampleTriggerMode::PeakDetect)
            .await
            .unwrap();
        assert_eq!(
            client.insight().trigger_mode().await.unwrap(),
            SampleTriggerMode::PeakDetect
        );
    }

    async fn verify_system_clock_control(client: &DetectiveXUsb<MockUsbTransport>) {
        // SystemControl: SET_DATE / SHOW_DATE wire order (day, month, year_2digit)
        let target_clock = InstrumentClock {
            year: 2026,
            month: 12,
            day: 21,
            hour: 17,
            minute: 45,
            second: 9,
        };
        client.system().set_clock(target_clock).await.unwrap();
        assert_eq!(client.system().clock().await.unwrap(), target_clock);
    }

    #[tokio::test]
    async fn nuclide_audio_insight_and_system_date_controls_wire_verification() {
        let initial_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let initial_client = DetectiveXUsb::connect_transport(initial_mock)
            .await
            .unwrap();
        let mut raw = initial_client.into_inner();
        raw.clear_exchanges();
        let client = DetectiveXUsb::from_transport(raw);

        verify_nuclide_controls(&client).await;
        verify_audio_controls(&client).await;
        verify_insight_positive_and_auto(&client).await;
        verify_insight_negative_and_trigger(&client).await;
        verify_system_clock_control(&client).await;

        // Verify exact wire opcodes and payloads
        let recorded_mock = client.into_inner();
        let find_fs = |op: u16| {
            recorded_mock
                .exchanges()
                .iter()
                .find(|exchange| {
                    exchange.kind == UsbExchangeKind::FsDialog
                        && exchange
                            .tx
                            .first_chunk::<2>()
                            .copied()
                            .map(u16::from_le_bytes)
                            == Some(op)
                })
                .expect("expected opcode on wire")
        };

        // SHOW_REPORT_LINES (0x016D) sends 1-arg (8-byte TX: 4B header + u32 BE arg)
        assert_eq!(find_fs(opcodes::SHOW_REPORT_LINES).tx.len(), 8);
        let _clear_ex = find_fs(opcodes::CLEAR_NUCLIDE_ALL);
        let _set_cal_ex = find_fs(opcodes::SET_CALIBRATION_INTERVAL);
        let _show_cal_ex = find_fs(opcodes::SHOW_CALIBRATION_INTERVAL);
        let _show_auto_ex = find_fs(opcodes::SHOW_THRESHOLD_AUTOMATIC);
        let _show_pos_ex = find_fs(opcodes::SHOW_THRESHOLD_POSITIVE);
        let _show_neg_ex = find_fs(opcodes::SHOW_THRESHOLD_NEGATIVE);

        // SET_DATE (0x002D) sends [day, month, year_2digit] = [21, 12, 26] in big-endian u32s
        let set_date_tx = &find_fs(opcodes::SET_DATE).tx;
        assert_eq!(set_date_tx.len(), 16);
        assert_eq!(
            set_date_tx
                .get(4..8)
                .and_then(|slice| slice.try_into().ok())
                .map(u32::from_be_bytes),
            Some(21)
        );
        assert_eq!(
            set_date_tx
                .get(8..12)
                .and_then(|slice| slice.try_into().ok())
                .map(u32::from_be_bytes),
            Some(12)
        );
        assert_eq!(
            set_date_tx
                .get(12..16)
                .and_then(|slice| slice.try_into().ok())
                .map(u32::from_be_bytes),
            Some(26)
        );
    }

    async fn verify_set_data_62_ch_chunking() {
        let initial_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::from_transport(initial_mock);

        let words: Vec<u32> = (0..130_u32)
            .map(|idx| {
                let val = idx.saturating_add(10);
                if idx % 5 == 0 { val | ROI_BIT } else { val }
            })
            .collect();
        client.acquisition().set_data(10, &words).await.unwrap();

        let readback = client
            .acquisition()
            .read_spectrum_range(PhaView::View0, 10, 130)
            .await
            .unwrap();
        assert_eq!(readback.with_roi_bits(), words);

        let recorded_mock = client.into_inner();
        let set_data_frames: Vec<_> = recorded_mock
            .exchanges()
            .iter()
            .filter(|exchange| {
                exchange.kind == UsbExchangeKind::FsDialog
                    && exchange
                        .tx
                        .first_chunk::<2>()
                        .copied()
                        .map(u16::from_le_bytes)
                        == Some(opcodes::SET_DATA)
            })
            .collect();
        assert_eq!(set_data_frames.len(), 3);
        assert_eq!(MAX_SET_DATA_CHUNK_CHANNELS, 62);
        let chunk_sizes: Vec<u32> = set_data_frames
            .iter()
            .map(|frame| {
                assert_eq!(frame.tx.len(), SET_DATA_TX_LEN);
                frame
                    .tx
                    .get(8..12)
                    .and_then(|slice| slice.try_into().ok())
                    .map(u32::from_be_bytes)
                    .expect("4-byte chunk count")
            })
            .collect();
        assert_eq!(chunk_sizes, vec![62, 62, 6]);
    }

    #[tokio::test]
    async fn set_data_62_ch_chunking_preserves_rois_and_usb_list_stream_preserves_raw_fifo() {
        // 1) SetData (0x014E): 130 channels -> 3 fixed 260-byte TX chunks (62 + 62 + 6), preserving ROI bits!
        verify_set_data_62_ch_chunking().await;

        // 2) UsbListStream preserves raw FIFO words verbatim — including words resembling FILETIME tags!
        let sentinel_fifo = [
            0x0100_0001_u32,
            0x0200_0002_u32,
            0x0300_0003_u32,
            0x8000_00FF_u32,
            0x0000_1234_u32,
        ];
        let mut dx_list = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        dx_list.push_list_events(&sentinel_fifo);
        let dx_client = DetectiveXUsb::connect_transport(dx_list).await.unwrap();
        dx_client
            .acquisition()
            .set_mode(AcquisitionMode::List)
            .await
            .unwrap();

        // Requesting > 0x1FFC bytes on Detective-X clamps cleanly to <= 0x1FFC bytes (4094 u16 words).
        let mut stream = dx_client.list_mode().stream(0x0001_0000);
        let batch = stream.next_batch().await.unwrap().expect("non-empty batch");
        assert!(batch.host_filetime.is_some());
        assert_eq!(batch.bytes_read, sentinel_fifo.len().saturating_mul(4));
        let raw_events: Vec<u32> = batch.events.iter().copied().map(ListEvent::raw).collect();
        assert_eq!(raw_events, sentinel_fifo);
        assert_eq!(stream.total_events(), 5);
        assert_eq!(stream.total_bytes(), 20);
        // Drained FIFO returns Ok(None)
        assert!(stream.next_batch().await.unwrap().is_none());

        let dx_mock = dx_client.into_inner();
        let hs_list = dx_mock
            .exchanges()
            .iter()
            .find(|exchange| exchange.kind == UsbExchangeKind::HsDialog)
            .unwrap();
        let requested_u16_words = hs_list
            .tx
            .get(4..8)
            .and_then(|slice| slice.try_into().ok())
            .map(u32::from_le_bytes)
            .expect("4-byte u16 word count") as usize;
        assert_eq!(
            requested_u16_words.saturating_mul(2),
            MAX_LIST_CHUNK_BYTES_DETECTIVE_X
        );

        // 3) Legacy High-Speed variant (MicroDetective) allows > 0x1FFC up to 0xFFFC bytes;
        //    original Detective (PID 0x0010) rejects List Mode with UnsupportedFeature!
        let mut md_mock = MockUsbTransport::new(DetectiveUsbVariant::MicroDetective);
        md_mock.push_list_events(&[0x0000_0042]);
        let md_client = DetectiveXUsb::connect_transport(md_mock).await.unwrap();
        md_client
            .acquisition()
            .set_mode(AcquisitionMode::List)
            .await
            .unwrap();
        let md_batch = md_client.list_mode().read_batch(0x0001_0000).await.unwrap();
        assert_eq!(md_batch.events, vec![ListEvent::from_raw(0x0000_0042)]);
        let md_inner = md_client.into_inner();
        let md_hs = md_inner
            .exchanges()
            .iter()
            .find(|exchange| exchange.kind == UsbExchangeKind::HsDialog)
            .unwrap();
        let md_u16_words = md_hs
            .tx
            .get(4..8)
            .and_then(|slice| slice.try_into().ok())
            .map(u32::from_le_bytes)
            .expect("4-byte u16 word count") as usize;
        assert_eq!(
            md_u16_words.saturating_mul(2),
            MAX_LIST_CHUNK_BYTES_LEGACY
        );

        let det_client =
            DetectiveXUsb::connect_transport(MockUsbTransport::new(DetectiveUsbVariant::Detective))
                .await
                .unwrap();
        assert!(matches!(
            det_client
                .acquisition()
                .set_mode(AcquisitionMode::List)
                .await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                feature: "List Mode",
            })
        ));
        assert!(matches!(
            det_client.list_mode().read_batch(64).await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                feature: "List Mode",
            })
        ));
    }

    #[tokio::test]
    async fn retry_policy_retries_idempotent_queries_but_never_non_idempotent_mutations() {
        let mut mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        mock.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(25)));
        let client = DetectiveXUsb::from_transport(mock);
        assert_eq!(client.retry_policy(), RetryPolicy::Idempotent);
        assert_eq!(client.amp().coarse_gain().await.unwrap(), 1);

        let mut mock2 = client.into_inner();
        mock2.clear_exchanges();
        mock2.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(25)));
        let client2 = DetectiveXUsb::from_transport(mock2);
        assert!(matches!(
            client2.acquisition().clear().await,
            Err(DetectiveXError::Timeout(_))
        ));
        assert_eq!(
            client2.into_inner().exchanges().len(),
            1,
            "non-idempotent clear must never retry"
        );
    }
}
