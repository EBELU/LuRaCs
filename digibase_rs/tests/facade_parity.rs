//! Polymorphic [`DigiBase`] facade parity tests across USB Standard (`PID 0x000F`),
//! USB Radiation-Hardened (`PID 0x001F`), and Ethernet `digiBASE-E` in a single `Vec<DigiBase>`,
//! plus `#[cfg(feature = "serde")]` JSON round-trip verification on public domain types.

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use digibase::{
        AcquisitionMode, DigiBase, DigiBaseE, DigiBaseUsb, DigiBaseUsbVariant,
        MockEthernetTransport, MockUsbTransport, Presets, StabilizerWindow,
    };

    #[cfg(feature = "serde")]
    fn round_trip<T>(val: &T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(val).unwrap();
        let back: T = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, val);
    }

    async fn verify_device_info_and_hv(dev: &DigiBase) {
        let info = dev.device_info().await.unwrap();
        assert_ne!(info.model, "");

        dev.set_hv_target(650.0).await.unwrap();
        dev.set_hv_enabled(true).await.unwrap();
        let hv = dev.hv_status().await.unwrap();
        assert!(hv.enabled);
        assert!((hv.target_volts - 650.0).abs() < 2.0_f64);
        dev.set_hv_enabled(false).await.unwrap();
        assert!(!dev.hv_status().await.unwrap().enabled);
    }

    async fn verify_amp_and_presets(dev: &DigiBase) {
        dev.set_fine_gain(0.75).await.unwrap();
        assert!((dev.fine_gain().await.unwrap() - 0.75).abs() < 1e-4_f64);
        dev.set_lld(48).await.unwrap();
        assert_eq!(dev.lld().await.unwrap(), 48);

        dev.set_live_preset(Duration::from_secs(15)).await.unwrap();
        dev.set_real_preset(Duration::from_secs(30)).await.unwrap();
        let pr = dev.presets().await.unwrap();
        assert_eq!(pr.live_time, Some(Duration::from_secs(15)));
        assert_eq!(pr.real_time, Some(Duration::from_secs(30)));
        dev.clear_presets().await.unwrap();
        assert_eq!(dev.presets().await.unwrap(), Presets::default());
    }

    async fn verify_stabilizers(dev: &DigiBase) {
        let gain_win = StabilizerWindow {
            enabled: true,
            center_channel: 300,
            width_channels: 15,
        };
        let zero_win = StabilizerWindow {
            enabled: false,
            center_channel: 60,
            width_channels: 9,
        };
        dev.set_gain_stabilizer(gain_win).await.unwrap();
        dev.set_zero_stabilizer(zero_win).await.unwrap();
        let stab = dev.stabilizer().await.unwrap();
        assert_eq!(stab.gain, gain_win);
        assert_eq!(stab.zero.center_channel, 60);
        assert!(!stab.zero.enabled);
    }

    async fn verify_rois(dev: &DigiBase) {
        dev.set_roi(16, 2).await.unwrap();
        let rois = dev.rois().await.unwrap();
        assert!(rois.is_roi(16));
        assert!(rois.is_roi(17));
        assert!(!rois.is_roi(18));
    }

    async fn verify_spectrum_and_clear_rois(dev: &DigiBase) {
        let range = dev.read_spectrum_range(16, 2).await.unwrap();
        assert_eq!(range.counts, vec![111, 222]);
        assert_eq!(range.roi_flags, vec![true, true]);

        let full = dev.read_spectrum().await.unwrap();
        assert!(full.len() >= 1024);

        dev.clear_roi(16, 1).await.unwrap();
        assert!(!dev.rois().await.unwrap().is_roi(16));
        assert!(dev.rois().await.unwrap().is_roi(17));
        dev.clear_all_rois().await.unwrap();
        assert_eq!(dev.rois().await.unwrap().count_marked(), 0);
    }

    async fn verify_insight_and_acquisition(dev: &DigiBase) {
        dev.set_mode(AcquisitionMode::Sample).await.unwrap();
        let wfm = dev.read_insight_waveform().await.unwrap();
        assert!(!wfm.is_empty());
        assert_eq!(wfm.samples.first().copied(), Some(55_i32));
        dev.set_mode(AcquisitionMode::Pha).await.unwrap();

        dev.start().await.unwrap();
        assert!(dev.status().await.unwrap().is_running());
        dev.stop().await.unwrap();
        assert!(!dev.status().await.unwrap().is_running());
        dev.clear_counters().await.unwrap();
        dev.clear().await.unwrap();
        dev.clear_all().await.unwrap();
    }

    async fn verify_list_and_ascii(dev: &DigiBase) {
        dev.set_mode(AcquisitionMode::List).await.unwrap();
        assert_eq!(dev.mode().await.unwrap(), AcquisitionMode::List);
        let batch = dev.read_list_events(16).await.unwrap();
        assert!(batch.is_empty());
        dev.set_mode(AcquisitionMode::Pha).await.unwrap();

        #[cfg(feature = "ascii")]
        {
            let feat = dev.send_ascii("SHOW_FEATURES").await.unwrap();
            assert!(feat.is_ok());
            assert!(feat.data.as_deref().unwrap().starts_with("FEATURES "));
            let err_resp = dev.send_ascii("UNKNOWN_CMD").await.unwrap();
            assert!(!err_resp.is_ok());
            assert_eq!(err_resp.status, "%129001082");
        }
    }

    async fn verify_device_parity(dev: &DigiBase) {
        verify_device_info_and_hv(dev).await;
        verify_amp_and_presets(dev).await;
        verify_stabilizers(dev).await;
        verify_rois(dev).await;
        verify_spectrum_and_clear_rois(dev).await;
        verify_insight_and_acquisition(dev).await;
        verify_list_and_ascii(dev).await;
    }

    #[tokio::test]
    async fn polymorphic_vec_combines_usb_standard_usb_rh_and_ethernet_identically() {
        // 1) USB Standard
        let mut std_mock =
            MockUsbTransport::new(DigiBaseUsbVariant::Standard).with_serial("PARITY-STD-1");
        std_mock.set_pha_channel(16, 111);
        std_mock.set_pha_channel(17, 222);
        let mut std_wfm = vec![0_u32; 256];
        *std_wfm.first_mut().unwrap() = 0x0000_0037; // +55
        std_mock.set_insight_samples(&std_wfm);
        let std_dev: DigiBase =
            DigiBaseUsb::from_transport(std_mock, DigiBaseUsbVariant::Standard).into();

        // 2) USB Radiation-Hardened
        let mut rh_mock =
            MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened).with_serial("PARITY-RH-1");
        rh_mock.set_firmware_version(15);
        rh_mock.set_pha_channel(16, 111);
        rh_mock.set_pha_channel(17, 222);
        let mut rh_wfm = vec![0_u32; 256];
        *rh_wfm.first_mut().unwrap() = 0x0000_0037; // +55
        rh_mock.set_insight_samples(&rh_wfm);
        let rh_dev: DigiBase =
            DigiBaseUsb::from_transport(rh_mock, DigiBaseUsbVariant::RadiationHardened).into();

        // 3) Ethernet digiBASE-E
        let mut eth_mock = MockEthernetTransport::new();
        eth_mock.set_pha_channel(16, 111);
        eth_mock.set_pha_channel(17, 222);
        let mut eth_wfm = vec![0_u32; 1024];
        *eth_wfm.first_mut().unwrap() = 55;
        eth_mock.set_insight_buffer(&eth_wfm);
        let eth_dev: DigiBase = DigiBaseE::from_transport(eth_mock).into();

        // Verify typed escape hatches before placing in heterogeneous collection.
        assert_eq!(
            std_dev.as_usb().unwrap().variant(),
            DigiBaseUsbVariant::Standard
        );
        assert!(std_dev.as_ethernet().is_none());
        assert_eq!(
            rh_dev.as_usb().unwrap().variant(),
            DigiBaseUsbVariant::RadiationHardened
        );
        assert!(rh_dev.as_ethernet().is_none());
        assert!(eth_dev.as_usb().is_none());
        assert!(eth_dev.as_ethernet().is_some());

        let devices: Vec<DigiBase> = vec![std_dev, rh_dev, eth_dev];
        assert_eq!(devices.len(), 3);

        for dev in &devices {
            verify_device_parity(dev).await;
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_json_round_trip_on_public_domain_and_telemetry_types() {
        use std::net::{IpAddr, Ipv4Addr};

        #[cfg(feature = "ascii")]
        use digibase::AsciiResponse;
        use digibase::{
            AcquisitionState, AcquisitionStatus, DEFAULT_TCP_PORT, DeviceInfo, DiscoveredDevice,
            EthernetAcquisitionMode, EthernetConfig, EthernetDeviceInfo, EthernetGateMode,
            EthernetInsightRoiSample, EthernetInsightTrigger, EthernetRawStatus, HardwareState,
            HighVoltageStatus, InsightWaveform, ListBatch, ListEvent, PID_DIGIBASE, Polarity,
            RetryPolicy, RoiMask, RoundedOutcome, SeuStatus, Spectrum, StabilizerStatus,
            UsbDeviceInfo, VID_ORTEC,
        };

        round_trip(&RoundedOutcome::rounded(500.4_f64, 500.0_f64));
        round_trip(&RetryPolicy::NonIdempotent);
        round_trip(&AcquisitionMode::List);
        round_trip(&EthernetAcquisitionMode::Test);
        round_trip(&AcquisitionStatus {
            insight_ready: true,
            live_preset_enabled: true,
            live_time: Duration::from_millis(1200),
            real_preset_enabled: false,
            real_time: Duration::from_millis(1260),
            state: AcquisitionState::Running,
        });
        round_trip(&HighVoltageStatus {
            enabled: true,
            target_volts: 750.0,
            actual_volts: 749.25,
            polarity: Some(Polarity::Positive),
        });
        round_trip(&Presets {
            live_time: Some(Duration::from_secs(60)),
            real_time: None,
        });
        round_trip(&StabilizerStatus {
            gain: StabilizerWindow {
                enabled: true,
                center_channel: 500,
                width_channels: 15,
            },
            zero: StabilizerWindow {
                enabled: false,
                center_channel: 50,
                width_channels: 7,
            },
        });

        let mut mask = RoiMask::new(8);
        mask.set_range(2, 3);
        round_trip(&mask);

        let spec = Spectrum::from_raw_words(10, &[10, 0x8000_0020, 30]);
        round_trip(&spec);

        let batch = ListBatch::from_raw_words(&[0x0000_0100, 0x8000_0001], 8);
        round_trip(&batch);
        round_trip(&ListEvent::from_raw(0x8000_0001));

        round_trip(&InsightWaveform {
            samples: vec![100_i32, -50_i32, 0_i32],
            markers: vec![false, true, false],
            raw_words: vec![100, 0x00FF_FFCE, 0],
        });
        round_trip(&DeviceInfo {
            model: "DIGIBASEE".to_owned(),
            serial: Some("SN-123".to_owned()),
            firmware_version: Some("DBAE-001".to_owned()),
            mac_address: Some([0x00, 0x0A, 0x2D, 0x01, 0x02, 0x03]),
        });
        #[cfg(feature = "ascii")]
        round_trip(&AsciiResponse::ok(Some("$C01024094".to_owned())));
        round_trip(&SeuStatus::new(0x02));
        round_trip(&EthernetGateMode::CoincGate);
        round_trip(&EthernetInsightTrigger::PeakDet);
        round_trip(&EthernetInsightRoiSample::Blr);
        round_trip(&EthernetConfig::default());
        round_trip(&UsbDeviceInfo {
            variant: DigiBaseUsbVariant::Standard,
            vendor_id: VID_ORTEC,
            product_id: PID_DIGIBASE,
            serial_number: Some("10001".to_owned()),
            product_string: Some("digiBASE".to_owned()),
        });
        round_trip(&DiscoveredDevice {
            addr: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
            tcp_port: DEFAULT_TCP_PORT,
            name: "DIGIBASEE".to_owned(),
            mac_address: [0x00, 0x0A, 0x2D, 0xAA, 0xBB, 0xCC],
            raw_response: vec![0; 104],
        });
        round_trip(&HardwareState::default_safe());
        round_trip(&EthernetDeviceInfo {
            mac_address: [0x00, 0x0A, 0x2D, 0x11, 0x22, 0x33],
            name: "DIGIBASEE".to_owned(),
            raw_response: vec![0x55; 104],
        });
        round_trip(&EthernetRawStatus {
            live_time_ticks_10ms: 1500,
            real_time_ticks_10ms: 1550,
            status_word: 0x0003_0000,
        });
    }
}
