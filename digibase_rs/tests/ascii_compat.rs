//! Comprehensive public-API CONNECTIONS-32 ASCII parity tests covering both
//! `DigiBaseUsb::send_ascii` (Standard & Radiation-Hardened) and `DigiBaseE::send_ascii`.

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use digibase::{
        BoxFuture, DigiBaseE, DigiBaseError, DigiBaseUsb, DigiBaseUsbVariant, EthernetTransport,
        MockEthernetTransport, MockUsbTransport, ROI_BIT, Result, RetryPolicy, UsbFraming, UsbPipe,
        UsbTransport, ortec_checksum,
    };
    use tokio::sync::Mutex;

    #[derive(Clone)]
    struct SharedUsbMock {
        inner: Arc<Mutex<MockUsbTransport>>,
        serial: Option<String>,
        variant: DigiBaseUsbVariant,
    }

    impl SharedUsbMock {
        async fn lock(&self) -> tokio::sync::MutexGuard<'_, MockUsbTransport> {
            self.inner.lock().await
        }

        fn new(mock: MockUsbTransport) -> Self {
            let variant = mock.variant();
            let serial = mock.serial_number().map(ToOwned::to_owned);
            Self {
                inner: Arc::new(Mutex::new(mock)),
                serial,
                variant,
            }
        }
    }

    impl UsbTransport for SharedUsbMock {
        fn exchange<'transport>(
            &'transport mut self,
            pipe: UsbPipe,
            framing: UsbFraming,
            tx: &'transport [u8],
            max_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            let inner = Arc::clone(&self.inner);
            let tx_owned = tx.to_vec();
            Box::pin(async move {
                let mut guard = inner.lock().await;
                guard.exchange(pipe, framing, &tx_owned, max_rx_len).await
            })
        }

        fn serial_number(&self) -> Option<&str> {
            self.serial.as_deref()
        }

        fn variant(&self) -> DigiBaseUsbVariant {
            self.variant
        }
    }

    #[derive(Clone)]
    struct SharedEthMock {
        inner: Arc<Mutex<MockEthernetTransport>>,
        peer: String,
    }

    impl SharedEthMock {
        async fn lock(&self) -> tokio::sync::MutexGuard<'_, MockEthernetTransport> {
            self.inner.lock().await
        }

        fn new(mock: MockEthernetTransport) -> Self {
            let peer = mock.peer_description();
            Self {
                inner: Arc::new(Mutex::new(mock)),
                peer,
            }
        }
    }

    impl EthernetTransport for SharedEthMock {
        fn mm_cmd<'transport>(
            &'transport mut self,
            cmd_id: u16,
            payload: &'transport [u8],
            expected_rx_len: usize,
            retry: RetryPolicy,
            timeout_override: Option<std::time::Duration>,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            let inner = Arc::clone(&self.inner);
            let payload_owned = payload.to_vec();
            Box::pin(async move {
                let mut guard = inner.lock().await;
                guard
                    .mm_cmd(
                        cmd_id,
                        &payload_owned,
                        expected_rx_len,
                        retry,
                        timeout_override,
                    )
                    .await
            })
        }

        fn peer_description(&self) -> String {
            self.peer.clone()
        }
    }

    fn with_valid_checksum(cmd: &str) -> String {
        let prefix = format!("{cmd} ");
        let checksum = ortec_checksum(&prefix);
        format!("{prefix}{checksum}")
    }

    #[tokio::test]
    async fn show_features_version_and_status_logic_across_all_three_hardware_variants() {
        // 1) USB Standard (AllowPUR off vs on)
        let std_dev = DigiBaseUsb::from_transport(
            MockUsbTransport::new(DigiBaseUsbVariant::Standard),
            DigiBaseUsbVariant::Standard,
        );
        let feat_no_pur = std_dev.send_ascii("SHOW_FEATURES").await.unwrap();
        assert!(feat_no_pur.is_ok());
        assert_eq!(
            feat_no_pur.data.as_deref(),
            Some("FEATURES 02149587261 01619623948 02175271168 00000000040")
        );

        std_dev.pur().set_allow_pur(true).await;
        let feat_pur = std_dev.send_ascii("SHOW_FEATURES").await.unwrap();
        assert_eq!(
            feat_pur.data.as_deref(),
            Some("FEATURES 02149587261 01636401164 02175271168 00000000040")
        );

        let std_ver = std_dev.send_ascii("SHOW_VERSION").await.unwrap();
        assert!(std_ver.is_ok());
        assert!(std_ver.data.as_deref().unwrap().contains("DBAS-001"));
        let std_logic = std_dev.send_ascii("SHOW_STATUS_LOGIC").await.unwrap();
        assert!(std_logic.is_ok());
        assert!(std_logic.data.as_deref().unwrap().starts_with("$C00000"));

        // 2) USB Radiation-Hardened (version from 0x12, status logic from SEU 0x13)
        let mut rh_mock = MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened);
        rh_mock.set_firmware_version(7);
        rh_mock.set_seu_status(4);
        let rh_dev = DigiBaseUsb::from_transport(rh_mock, DigiBaseUsbVariant::RadiationHardened);

        let rh_ver = rh_dev.send_ascii("SHOW_VERSION").await.unwrap();
        assert!(rh_ver.is_ok());
        assert!(rh_ver.data.as_deref().unwrap().contains("DBAS-007"));
        let rh_logic = rh_dev.send_ascii("SHOW_STATUS_LOGIC").await.unwrap();
        assert!(rh_logic.is_ok());
        assert!(rh_logic.data.as_deref().unwrap().starts_with("$C00004"));

        // 3) Ethernet digiBASE-E
        let mut eth_mock = MockEthernetTransport::new();
        eth_mock.set_version_string("DBAE-012");
        let eth_dev = DigiBaseE::from_transport(eth_mock);

        let eth_feat = eth_dev.send_ascii("SHOW_FEATURES").await.unwrap();
        assert!(eth_feat.is_ok());
        assert_eq!(
            eth_feat.data.as_deref(),
            Some("FEATURES 02150635837 01636499468 02712145152 00000528392")
        );
        let eth_ver = eth_dev.send_ascii("SHOW_VERSION").await.unwrap();
        assert!(eth_ver.is_ok());
        assert!(eth_ver.data.as_deref().unwrap().contains("DBAE-012"));
        let eth_logic = eth_dev.send_ascii("SHOW_STATUS_LOGIC").await.unwrap();
        assert!(eth_logic.is_ok());
        assert!(eth_logic.data.as_deref().unwrap().starts_with("$C00001"));
    }

    #[tokio::test]
    async fn prefix_abbreviations_case_insensitivity_checksums_and_error_codes() {
        let usb = DigiBaseUsb::from_transport(
            MockUsbTransport::new(DigiBaseUsbVariant::Standard),
            DigiBaseUsbVariant::Standard,
        );
        let eth = DigiBaseE::from_transport(MockEthernetTransport::new());

        // Abbreviations & case-insensitivity + optional valid trailing checksums
        let cmd_hv = with_valid_checksum("se_hv 500");
        assert!(usb.send_ascii(&cmd_hv).await.unwrap().is_ok());
        assert!(eth.send_ascii(&cmd_hv).await.unwrap().is_ok());

        // Arity-gap checksum test on Ethernet SET_DATA (valid arities 1 and 3):
        // 1 arg + valid trailing checksum (2 tokens) MUST succeed; 1 arg + bad checksum -> %130128084!
        let set_data_1_cs = with_valid_checksum("SET_DATA 42");
        assert!(eth.send_ascii(&set_data_1_cs).await.unwrap().is_ok());
        let set_data_bad_cs = eth.send_ascii("SET_DATA 42 999").await.unwrap();
        assert_eq!(set_data_bad_cs.status, "%130128084");

        // %129001082 unrecognized command
        assert_eq!(
            usb.send_ascii("TOTALLY_BOGUS").await.unwrap().status,
            "%129001082"
        );
        assert_eq!(
            eth.send_ascii("TOTALLY_BOGUS").await.unwrap().status,
            "%129001082"
        );

        // %130128084 bad trailing checksum
        assert_eq!(
            usb.send_ascii("SHOW_FEATURES 999").await.unwrap().status,
            "%130128084"
        );
        assert_eq!(
            eth.send_ascii("SHOW_FEATURES 999").await.unwrap().status,
            "%130128084"
        );

        // %130129085 record > 512 bytes
        let long_cmd = "A".repeat(513);
        assert_eq!(
            usb.send_ascii(&long_cmd).await.unwrap().status,
            "%130129085"
        );
        assert_eq!(
            eth.send_ascii(&long_cmd).await.unwrap().status,
            "%130129085"
        );

        // %131129086 invalid arg (out of range / non-numeric)
        assert_eq!(
            usb.send_ascii("SET_HV 9999").await.unwrap().status,
            "%131129086"
        );
        assert_eq!(
            eth.send_ascii("SET_HV notanumber").await.unwrap().status,
            "%131129086"
        );

        // %131133081 wrong arg count
        assert_eq!(
            usb.send_ascii("SET_HV 100 200 300").await.unwrap().status,
            "%131133081"
        );
        assert_eq!(eth.send_ascii("SET_HV").await.unwrap().status, "%131133081");
    }

    #[tokio::test]
    async fn rounding_warning_busy_and_stabilizer_rejection_codes() {
        let usb = DigiBaseUsb::from_transport(
            MockUsbTransport::new(DigiBaseUsbVariant::Standard),
            DigiBaseUsbVariant::Standard,
        );
        let eth = DigiBaseE::from_transport(MockEthernetTransport::new());

        // %000064079 non-fatal rounding warning (macro = 0, micro = 64)
        let usb_round = usb.send_ascii("SET_GAIN_FINE 0.750005").await.unwrap();
        assert!(usb_round.is_ok());
        assert_eq!(usb_round.macro_code, 0);
        assert_eq!(usb_round.micro_code, 64);
        assert_eq!(usb_round.status, "%000064079");

        let eth_round = eth.send_ascii("SET_SHAPING_RISETIME 1.42").await.unwrap();
        assert!(eth_round.is_ok());
        assert_eq!(eth_round.status, "%000064079");

        // %131135083 device busy while acquiring
        assert!(usb.send_ascii("START").await.unwrap().is_ok());
        assert_eq!(
            usb.send_ascii("SET_MODE_LIST").await.unwrap().status,
            "%131135083"
        );
        assert!(usb.send_ascii("STOP").await.unwrap().is_ok());

        assert!(eth.send_ascii("START").await.unwrap().is_ok());
        assert_eq!(
            eth.send_ascii("SET_GAIN_CONVERSION 1024")
                .await
                .unwrap()
                .status,
            "%131135083"
        );
        assert!(eth.send_ascii("STOP").await.unwrap().is_ok());

        // %131136084 stabilizer active blocks gain stabilizer channel change
        assert!(
            usb.send_ascii("SET_GAIN_CHANNEL 200")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(usb.send_ascii("SET_GAIN_WIDTH 11").await.unwrap().is_ok());
        assert!(
            usb.send_ascii("ENABLE_GAIN_STABILIZATION")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            usb.send_ascii("SET_GAIN_CHANNEL 210").await.unwrap().status,
            "%131136084"
        );
        assert!(
            usb.send_ascii("DISABLE_GAIN_STABILIZATION")
                .await
                .unwrap()
                .is_ok()
        );

        assert!(
            eth.send_ascii("SET_GAIN_CHANNEL 200")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(eth.send_ascii("SET_GAIN_WIDTH 11").await.unwrap().is_ok());
        assert!(
            eth.send_ascii("ENABLE_GAIN_STABILIZATION")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            eth.send_ascii("SET_GAIN_CHANNEL 210").await.unwrap().status,
            "%131136084"
        );
        assert!(
            eth.send_ascii("DISABLE_GAIN_STABILIZATION")
                .await
                .unwrap()
                .is_ok()
        );
    }

    #[tokio::test]
    async fn full_workflows_set_data_preserves_roi_bit31_passthrough_ddcmd_and_initialize() {
        // 1) USB end-to-end ASCII workflow + INITIALIZE
        let usb = DigiBaseUsb::from_transport(
            MockUsbTransport::new(DigiBaseUsbVariant::Standard),
            DigiBaseUsbVariant::Standard,
        );
        assert!(usb.send_ascii("SET_HV 750").await.unwrap().is_ok());
        assert!(usb.send_ascii("ENABLE_HV").await.unwrap().is_ok());
        assert!(usb.send_ascii("SET_GAIN_FINE 0.75").await.unwrap().is_ok());
        assert!(
            usb.send_ascii("SET_LLDISCRIMINATOR 25")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            usb.send_ascii("SET_SHAPING_RISETIME 1.5")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(usb.send_ascii("SET_LIVE_PRESET 500").await.unwrap().is_ok());
        assert!(usb.send_ascii("SET_ROI 10 5").await.unwrap().is_ok());
        let roi_resp = usb.send_ascii("SHOW_ROI").await.unwrap();
        assert!(roi_resp.is_ok());
        assert!(roi_resp.data.as_deref().unwrap().contains("10"));

        assert!(usb.send_ascii("INITIALIZE").await.unwrap().is_ok());
        assert!(!usb.hv().status().await.unwrap().enabled);

        // 2) Ethernet end-to-end ASCII workflow + SET_DATA bit-31 preservation + DDCmd0/DDCmd1 + INITIALIZE
        let eth_shared = SharedEthMock::new(MockEthernetTransport::new());
        let eth = DigiBaseE::from_transport(eth_shared.clone());

        assert!(eth.send_ascii("SET_HV 600").await.unwrap().is_ok());
        assert!(eth.send_ascii("ENABLE_HV").await.unwrap().is_ok());
        assert!(eth.send_ascii("SET_GAIN_FINE 0.8").await.unwrap().is_ok());
        assert!(
            eth.send_ascii("SET_SHAPING_RISETIME 1.2")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            eth.send_ascii("SET_SHAPING_FLATTOP 0.6")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(eth.send_ascii("SET_LIVE_PRESET 200").await.unwrap().is_ok());
        assert!(eth.send_ascii("SET_ROI 20 3").await.unwrap().is_ok());

        // SET_DATA across channels 20..23 must preserve bit-31 ROI flags!
        assert!(eth.send_ascii("SET_DATA 20 3 777").await.unwrap().is_ok());
        let spec = eth.acquisition().read_spectrum_range(19, 5).await.unwrap();
        assert_eq!(spec.counts, vec![0, 777, 777, 777, 0]);
        assert_eq!(spec.roi_flags, vec![false, true, true, true, false]);
        assert_eq!(spec.with_roi_bits().get(1).copied(), Some(0x0309 | ROI_BIT));

        // Passthrough DDCmd0 & DDCmd1 commands
        assert!(
            eth.send_ascii("ENABLE_PZADJUST_AUTOMATIC")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(eth.send_ascii("SET_PZADJUST 500").await.unwrap().is_ok());
        assert!(
            eth.send_ascii("ENABLE_BLRESTORE_AUTOMATIC")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            eth.send_ascii("ENABLE_OVERFLOW_PRESET")
                .await
                .unwrap()
                .is_ok()
        );

        // INITIALIZE resets hardware and preserves SerialNum flash metadata
        eth_shared
            .lock()
            .await
            .set_flash_param("SerialNum", "KEEP-SN-999");
        assert!(eth.send_ascii("INITIALIZE").await.unwrap().is_ok());
        assert_eq!(
            eth.flash().query_param("SerialNum").await.unwrap(),
            "KEEP-SN-999"
        );
    }

    #[tokio::test]
    async fn transport_io_and_fpga_unconfigured_return_err_never_ok_ascii_response() {
        // 1) Unconfigured USB returns Err(DigiBaseError::FpgaNotConfigured), NOT Ok(AsciiResponse)
        let cold_usb = DigiBaseUsb::connect_transport(
            MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::Standard),
            None,
        )
        .await
        .unwrap();
        assert!(matches!(
            cold_usb.send_ascii("START").await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            cold_usb.send_ascii("SHOW_LIVE").await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));

        // 2) Transport I/O failure on USB returns Err(DigiBaseError::Io)
        let usb_shared = SharedUsbMock::new(MockUsbTransport::new(DigiBaseUsbVariant::Standard));
        let usb = DigiBaseUsb::connect_transport(usb_shared.clone(), None)
            .await
            .unwrap();
        usb_shared
            .lock()
            .await
            .inject_next_error(DigiBaseError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "usb disconnected",
            )));
        assert!(matches!(
            usb.send_ascii("SHOW_LIVE").await,
            Err(DigiBaseError::Io(_))
        ));

        // 3) Transport I/O failure on Ethernet returns Err(DigiBaseError::Io)
        let eth_shared = SharedEthMock::new(MockEthernetTransport::new());
        let eth = DigiBaseE::from_transport(eth_shared.clone());
        eth_shared
            .lock()
            .await
            .inject_next_error(DigiBaseError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "tcp reset",
            )));
        assert!(matches!(
            eth.send_ascii("SHOW_LIVE").await,
            Err(DigiBaseError::Io(_))
        ));
    }
}
