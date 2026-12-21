//! Public-boundary CONNECTIONS-32 ASCII compatibility integration tests through
//! [`DetectiveXUsb::send_ascii`].
//!
//! Compiles and runs identically across all Cargo feature combinations.

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use detective_x::transport::{BoxFuture, MockUsbTransport, UsbExchangeKind};
    use detective_x::usb::{MIOFEAT_PINGPONG_W3_BIT, opcodes};
    use detective_x::{
        DetectiveUsbVariant, DetectiveXError, DetectiveXUsb, Result, RetryPolicy, UsbTransport,
        format_status, ortec_checksum,
    };

    /// Wrapper rejecting `SHOW_FEATURES` (`0x039E`) to exercise the fallback feature mask and
    /// `MIOFEAT_PINGPONG` (`>= 305`) version augmentation.
    struct RejectFeaturesTransport {
        inner: MockUsbTransport,
    }

    impl UsbTransport for RejectFeaturesTransport {
        fn fs_dialog<'transport>(
            &'transport mut self,
            tx: &'transport [u8],
            expected_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            if tx.first_chunk::<2>().copied().map(u16::from_le_bytes)
                == Some(opcodes::SHOW_FEATURES)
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

    fn assert_valid_status_checksum(status: &str) {
        assert_eq!(
            status.len(),
            10,
            "status record must be 10 bytes: `{status}`"
        );
        assert!(status.starts_with('%'));
        let body = status.get(..7).expect("7-byte status body");
        let checksum_str = status.get(7..10).expect("3-byte status checksum");
        let expected = ortec_checksum(body);
        let actual: u8 = checksum_str.parse().expect("numeric status checksum");
        assert_eq!(actual, expected, "bad ORTEC checksum in `{status}`");
    }

    fn format_d(first: u16, second: u16) -> String {
        let body = format!("$D{first:05}{second:05}");
        format!("{body}{:03}", ortec_checksum(&body))
    }

    fn parse_feature_words(data: Option<&str>) -> Vec<u32> {
        data.unwrap()
            .strip_prefix("FEATURES ")
            .unwrap()
            .split_whitespace()
            .map(|word| word.parse::<u32>().unwrap())
            .collect()
    }

    fn fs_opcodes(mock: &MockUsbTransport) -> Vec<u16> {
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

    #[tokio::test]
    async fn protocol_vs_transport_error_boundary_and_rounding_warnings() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Unrecognized command -> Ok(%129001082)
        let unk = client.send_ascii("TOTALLY_UNKNOWN_CMD").await.unwrap();
        assert!(!unk.is_ok());
        assert_eq!(unk.macro_code, 129);
        assert_eq!(unk.micro_code, 1);
        assert_eq!(unk.status, format_status(129, 1));
        assert_valid_status_checksum(&unk.status);

        // Bad checksum -> Ok(%130128084)
        let bad_cs = client.send_ascii("SET_HV 2500 000").await.unwrap();
        assert!(!bad_cs.is_ok());
        assert_eq!(bad_cs.macro_code, 130);
        assert_eq!(bad_cs.micro_code, 128);
        assert_eq!(bad_cs.status, "%130128084");
        assert_valid_status_checksum(&bad_cs.status);

        // Oversized line (> 512 bytes) -> Ok(%130129085)
        let oversized = format!("SHOW_VERSION {}", "A".repeat(520));
        let over = client.send_ascii(&oversized).await.unwrap();
        assert!(!over.is_ok());
        assert_eq!(over.macro_code, 130);
        assert_eq!(over.micro_code, 129);
        assert_valid_status_checksum(&over.status);

        // Invalid range -> Ok(%131129086); wrong arity -> Ok(%131133081)
        let bad_arg = client.send_ascii("SET_HV 9999").await.unwrap();
        assert_eq!(bad_arg.status, "%131129086");
        assert_valid_status_checksum(&bad_arg.status);

        let wrong_arity = client.send_ascii("SET_HV").await.unwrap();
        assert_eq!(wrong_arity.status, "%131133081");
        assert_valid_status_checksum(&wrong_arity.status);

        // Quantization rounding warning -> Ok(%000064079)
        let rounded = client
            .send_ascii("SET_SHAPING_RISETIME 12.1")
            .await
            .unwrap();
        assert!(rounded.is_ok());
        assert_eq!(rounded.macro_code, 0);
        assert_eq!(rounded.micro_code, 64);
        assert_eq!(rounded.status, "%000064079");
        assert_valid_status_checksum(&rounded.status);

        // Device CommandRejected -> Ok(%<mac><mic><cs>)
        let mut inner_rej = client.into_inner();
        inner_rej.inject_next_error(DetectiveXError::CommandRejected {
            macro_code: 131,
            micro_code: 135,
        });
        let rej_client = DetectiveXUsb::from_transport(inner_rej);
        let dev_rej = rej_client.send_ascii("START").await.unwrap();
        assert!(!dev_rej.is_ok());
        assert_eq!(dev_rej.macro_code, 131);
        assert_eq!(dev_rej.micro_code, 135);
        assert_eq!(dev_rej.status, "%131135083");
        assert_valid_status_checksum(&dev_rej.status);

        // Genuine transport error -> Err(DetectiveXError)
        let mut inner_timeout = rej_client.into_inner();
        inner_timeout.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(50)));
        let timeout_client = DetectiveXUsb::from_transport(inner_timeout)
            .with_retry_policy(RetryPolicy::NonIdempotent);
        assert!(matches!(
            timeout_client.send_ascii("SHOW_VERSION").await,
            Err(DetectiveXError::Timeout(_))
        ));
    }

    #[tokio::test]
    async fn show_hprds_vs_show_hprds_binary_verbatim_13_field_format() {
        let mut raw = Vec::with_capacity(47);
        raw.extend_from_slice(&11_u32.to_be_bytes()); // 1: truetime
        raw.extend_from_slice(&12_u32.to_be_bytes()); // 2: livetime
        raw.extend_from_slice(&13_u32.to_be_bytes()); // 3: gm
        raw.extend_from_slice(&14_u32.to_be_bytes()); // 4: neutrons
        raw.extend_from_slice(&18_u32.to_be_bytes()); // 8: gammas
        raw.extend_from_slice(&21_u32.to_be_bytes()); // 11: ExtCnts
        raw.extend_from_slice(&22_u32.to_be_bytes()); // 12: ExtCnts2
        raw.extend_from_slice(&20_u32.to_be_bytes()); // 10: gm2
        raw.extend_from_slice(&16_u32.to_be_bytes()); // 6: crm
        raw.extend_from_slice(&19_u32.to_be_bytes()); // 9: SequenceNumber
        raw.extend_from_slice(&3.50_f32.to_be_bytes()); // 7: Dose
        raw.extend_from_slice(&(-4_i16).to_be_bytes()); // 5: GainAdj
        raw.push(23); // 13: ExternalInputs
        let hprds: [u8; 47] = raw.try_into().expect("47-byte HPRDS struct");

        let mut mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        mock.set_hprds_bytes(hprds);
        let client = DetectiveXUsb::from_transport(mock);

        // SHOW_HPRDS uses ASCII opcode 0x0193
        let text_resp = client.send_ascii("SHOW_HPRDS").await.unwrap();
        assert!(text_resp.is_ok());
        assert!(text_resp.data.as_deref().unwrap().starts_with("$F"));

        // SHOW_HPRDS_BINARY uses binary opcode 0x01CC and the 13-field comma format
        let bin_resp = client.send_ascii("SHOW_HPRDS_BINARY").await.unwrap();
        assert!(bin_resp.is_ok());
        assert_eq!(
            bin_resp.data.as_deref(),
            Some("$F 11,12,13,14,-4,16, 3.50,18,19,20,21,22,23")
        );

        let recorded_mock = client.into_inner();
        assert_eq!(
            fs_opcodes(&recorded_mock),
            vec![opcodes::SHOW_HPRDS, opcodes::SHOW_HPRDS_BINARY]
        );
    }

    #[tokio::test]
    async fn show_features_per_variant_pingpong_and_list_shaping_risetime() {
        // 1) Legacy PID 0x0010 version >= 305 sets MIOFEAT_PINGPONG; < 305 clears it
        let det_305 = DetectiveXUsb::connect_transport(RejectFeaturesTransport {
            inner: MockUsbTransport::new(DetectiveUsbVariant::Detective).with_version("DET0-305"),
        })
        .await
        .unwrap();
        let f305 = det_305.send_ascii("SHOW_FEATURES").await.unwrap();
        let w305 = parse_feature_words(f305.data.as_deref());
        assert_eq!(w305.len(), 4);
        assert!(matches!(
            w305.get(3),
            Some(word) if word & MIOFEAT_PINGPONG_W3_BIT != 0
        ));

        let det_304 = DetectiveXUsb::connect_transport(RejectFeaturesTransport {
            inner: MockUsbTransport::new(DetectiveUsbVariant::Detective).with_version("DET0-304"),
        })
        .await
        .unwrap();
        let f304 = det_304.send_ascii("SHOW_FEATURES").await.unwrap();
        let w304 = parse_feature_words(f304.data.as_deref());
        assert!(matches!(
            w304.get(3),
            Some(word) if word & MIOFEAT_PINGPONG_W3_BIT == 0
        ));

        // 2) All HS variants always include MIOFEAT_PINGPONG in W3
        for variant in [
            DetectiveUsbVariant::MicroDetective,
            DetectiveUsbVariant::Detective200,
            DetectiveUsbVariant::Ldm,
            DetectiveUsbVariant::Idm200,
            DetectiveUsbVariant::DetectiveXBoard,
            DetectiveUsbVariant::DetectiveX,
        ] {
            let client = DetectiveXUsb::connect_transport(RejectFeaturesTransport {
                inner: MockUsbTransport::new(variant),
            })
            .await
            .unwrap();
            let resp = client.send_ascii("SHOW_FEATURES").await.unwrap();
            let words = parse_feature_words(resp.data.as_deref());
            assert!(
                matches!(words.get(3), Some(word) if word & MIOFEAT_PINGPONG_W3_BIT != 0),
                "{variant:?} must include MIOFEAT_PINGPONG"
            );
        }

        // 3) LIST_SHAPING_RISETIME: IDM-200 ver[3] == 'M' vs standard
        let idm_m = DetectiveXUsb::connect_transport(
            MockUsbTransport::new(DetectiveUsbVariant::Idm200).with_version("DETM-350"),
        )
        .await
        .unwrap();
        assert_eq!(
            idm_m
                .send_ascii("LIST_SHAPING_RISETIME")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("SHAP_RISE 3.2 23.0 16 115")
        );

        let dx = DetectiveXUsb::connect_transport(MockUsbTransport::new(
            DetectiveUsbVariant::DetectiveX,
        ))
        .await
        .unwrap();
        assert_eq!(
            dx.send_ascii("LIST_SHAPING_RISETIME")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("SHAP_RISE 0.8 23.0 4 115")
        );
    }

    async fn verify_window(client: &DetectiveXUsb<MockUsbTransport>) {
        // SET_WINDOW survives lazy ensure_conversion_gain; 0-arg SET_WINDOW resets to (0, conv_gain)
        assert!(
            client
                .send_ascii("SET_WINDOW 128 64")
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
            Some(format_d(128, 64).as_str())
        );
        assert!(client.send_ascii("SHOW_INTEGRAL").await.unwrap().is_ok());
        client.amp().set_lld(12).await.unwrap();
        assert_eq!(
            client
                .send_ascii("SHOW_WINDOW")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(128, 64).as_str())
        );
        assert!(client.send_ascii("SET_WINDOW").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_WINDOW")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(0, 0x4000).as_str())
        );
    }

    async fn verify_gate(client: &DetectiveXUsb<MockUsbTransport>) {
        // SET_GATE sends single frame with zero fallthrough into SET_VOLTAGE_COOLER (0x01A7)
        assert!(client.send_ascii("SET_GATE 1").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_GATE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$F1COI")
        );
    }

    async fn verify_hv_bitmasks(client: &DetectiveXUsb<MockUsbTransport>) {
        // SHOW_HV / SHOW_HV_ACTUAL / SHOW_HV_TARGET exact $D bitmasks (0x01 neg, 0x02 ok, 0x04 en)
        assert!(client.send_ascii("SET_HV 3200").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_HV_ACTUAL")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(0, 0x02).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_HV_TARGET")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(3200, 0x02).as_str())
        );
        assert!(client.send_ascii("ENABLE_HV").await.unwrap().is_ok());
        assert!(client.send_ascii("SET_HV_NEGATIVE").await.unwrap().is_ok());
        assert_eq!(
            client.send_ascii("SHOW_HV").await.unwrap().data.as_deref(),
            Some(format_d(3200, 0x07).as_str())
        );
        assert!(client.send_ascii("DISABLE_HV").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_HV_ACTUAL")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(0, 0x03).as_str())
        );
    }

    async fn verify_cal_interval_thresholds_and_date(client: &DetectiveXUsb<MockUsbTransport>) {
        // SHOW_CALIBRATION_INTERVAL ($C) & SET_CALIBRATION_INTERVAL
        assert!(
            client
                .send_ascii("SET_CALIBRATION_INTERVAL 2")
                .await
                .unwrap()
                .is_ok()
        );
        let cal_int = client
            .send_ascii("SHOW_CALIBRATION_INTERVAL")
            .await
            .unwrap();
        assert_eq!(
            cal_int.data.as_deref(),
            Some(format!("$C00002{:03}", ortec_checksum("$C00002")).as_str())
        );

        // SHOW_THRESHOLD_NEGATIVE / POSITIVE -> THR_NEG / THR_POS (%011d)
        assert!(
            client
                .send_ascii("SET_THRESHOLD_NEGATIVE -2500")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_THRESHOLD_NEGATIVE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("THR_NEG -0000002500")
        );
        assert!(
            client
                .send_ascii("SET_THRESHOLD_POSITIVE 4096")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_THRESHOLD_POSITIVE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("THR_POS 00000004096")
        );

        // SET_DATE / SHOW_DATE -> $N%3.3u%3.3u%3.3uccc in (day, month, year_2digit) order
        assert!(
            client
                .send_ascii("SET_DATE 21, 12, 2026")
                .await
                .unwrap()
                .is_ok()
        );
        let date_resp = client.send_ascii("SHOW_DATE").await.unwrap();
        assert_eq!(date_resp.data.as_deref(), Some("$N021012026048"));
    }

    #[tokio::test]
    async fn set_gate_hv_bitmasks_cal_interval_thresholds_window_date_and_variant_rejections() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::from_transport(mock);

        verify_window(&client).await;
        verify_gate(&client).await;
        verify_hv_bitmasks(&client).await;
        verify_cal_interval_thresholds_and_date(&client).await;

        // Confirm zero SET_VOLTAGE_COOLER (0x01A7) frames were sent
        let inner = client.into_inner();
        let ops = fs_opcodes(&inner);
        assert!(ops.contains(&opcodes::SET_GATE_COINCIDENT));
        assert!(!ops.contains(&opcodes::SET_VOLTAGE_COOLER));

        // Variant rejections on legacy Detective (PID 0x0010): SHOW_CRM 3, SET_VIEW 1, SET_MODE_LIST
        let det =
            DetectiveXUsb::connect_transport(MockUsbTransport::new(DetectiveUsbVariant::Detective))
                .await
                .unwrap();
        for cmd in ["SHOW_CRM 3", "SET_VIEW 1", "SET_MODE_LIST"] {
            let resp = det.send_ascii(cmd).await.unwrap();
            assert!(!resp.is_ok(), "{cmd} must reject on legacy Detective");
            assert_eq!(resp.macro_code, 131);
            assert_eq!(resp.micro_code, 128);
            assert_eq!(resp.status, "%131128085");
            assert_valid_status_checksum(&resp.status);
        }
    }
}
