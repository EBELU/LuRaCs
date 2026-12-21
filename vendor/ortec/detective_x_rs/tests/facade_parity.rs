//! Polymorphic [`DetectiveX`] facade parity tests across [`DetectiveX::Usb`] and
//! [`DetectiveX::Http`] in a single heterogeneous `Vec<DetectiveX>`, plus
//! `#[cfg(feature = "serde")]` JSON round-trip verification across all major public domain
//! and telemetry types.

#[cfg(test)]
mod tests {
    #[cfg(feature = "ascii")]
    use detective_x::DetectiveXError;
    use detective_x::{
        DetectiveUsbVariant, DetectiveX, DetectiveXHttp, DetectiveXUsb, MockHttpTransport,
        MockUsbTransport, ROI_BIT,
    };

    #[cfg(feature = "serde")]
    fn serde_round_trip<T>(val: &T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(val).unwrap();
        let back: T = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, val);
    }

    #[tokio::test]
    async fn heterogeneous_vec_runs_unified_workflow_across_usb_and_http() {
        // 1) USB Detective-X
        let mut usb_mock =
            MockUsbTransport::new(DetectiveUsbVariant::DetectiveX).with_serial("PARITY-DX-USB");
        usb_mock.set_pha_view0(&[12, 0x22_u32 | ROI_BIT, 56, 78]);
        usb_mock.set_timers_ticks(400, 500); // 8.0 s live, 10.0 s real
        usb_mock.set_detector_temp_k(85.15); // -188.0 C
        let usb_dev: DetectiveX = DetectiveXUsb::connect_transport(usb_mock)
            .await
            .unwrap()
            .into();

        // 2) HTTP Detective-X
        let http_mock = MockHttpTransport::new("192.168.1.99");
        http_mock.set_spectrum(
            vec![12.0_f64, 34.0_f64, 56.0_f64, 78.0_f64],
            "PT8S",
            "PT10S",
        );
        http_mock.set_crystal_temp_k(85.15); // -188.0 C
        let http_dev: DetectiveX = DetectiveXHttp::connect_transport(http_mock)
            .await
            .unwrap()
            .into();

        // Escape hatches & variant checks
        assert!(usb_dev.is_usb());
        assert!(!usb_dev.is_http());
        assert_eq!(
            usb_dev.as_usb().unwrap().variant(),
            DetectiveUsbVariant::DetectiveX
        );
        assert!(usb_dev.as_http().is_none());

        assert!(!http_dev.is_usb());
        assert!(http_dev.is_http());
        assert!(http_dev.as_usb().is_none());
        assert_eq!(
            http_dev.as_http().unwrap().base_url(),
            "http://192.168.1.99"
        );

        let devices: Vec<DetectiveX> = vec![usb_dev, http_dev];
        assert_eq!(devices.len(), 2);

        for dev in &devices {
            let info = dev.device_info().await.unwrap();
            assert_eq!(info.model, "Detective-X");
            assert!(info.endpoint.is_some());

            dev.start().await.unwrap();

            let spectrum = dev.read_spectrum().await.unwrap();
            assert!(spectrum.len() >= 4);
            assert_eq!(spectrum.counts.get(..4), Some(&[12, 34, 56, 78][..]));
            assert!(spectrum.live_time.is_some());
            assert!(spectrum.real_time.is_some());

            let temp_c = dev.crystal_temperature_c().await.unwrap().unwrap();
            assert!((temp_c - (-188.0)).abs() < 1e-2_f64);

            let telemetry = dev.crystal_telemetry().await.unwrap();
            assert!((telemetry.crystal_temp_c.unwrap() - (-188.0)).abs() < 1e-2_f64);

            dev.stop().await.unwrap();
            dev.clear().await.unwrap();
        }

        // send_ascii: Ok(AsciiResponse) on USB vs Err(UnsupportedFeature) on HTTP
        #[cfg(feature = "ascii")]
        {
            let mut dev_iter = devices.iter();
            let usb_client = dev_iter.next().unwrap();
            let http_client = dev_iter.next().unwrap();
            assert!(dev_iter.next().is_none());

            let usb_ascii = usb_client.send_ascii("SHOW_VERSION").await.unwrap();
            assert!(usb_ascii.is_ok());
            assert_eq!(usb_ascii.data.as_deref(), Some("$FDETX-410"));

            let http_ascii = http_client.send_ascii("SHOW_VERSION").await;
            assert!(matches!(
                http_ascii,
                Err(DetectiveXError::UnsupportedFeature {
                    model: "Detective-X (HTTP)",
                    feature: "CONNECTIONS-32 ASCII",
                })
            ));
        }
    }

    #[tokio::test]
    async fn non_positive_kelvin_returns_ok_none_identically_on_usb_and_http() {
        for bad_k in [0.0_f32, -10.0_f32] {
            let mut usb_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
            usb_mock.set_detector_temp_k(bad_k);
            let usb_dev: DetectiveX = DetectiveXUsb::from_transport(usb_mock).into();

            let http_mock = MockHttpTransport::new("192.168.1.101");
            http_mock.set_crystal_temp_k(f64::from(bad_k));
            let http_dev: DetectiveX = DetectiveXHttp::from_transport(http_mock).into();

            for dev in [usb_dev, http_dev] {
                assert_eq!(dev.crystal_temperature_c().await.unwrap(), None);
                assert_eq!(dev.crystal_telemetry().await.unwrap().crystal_temp_c, None);
            }
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_json_round_trip_across_major_public_domain_and_telemetry_types() {
        use std::time::Duration;

        use detective_x::transport::{
            default_cooler_status_bytes, default_hprds_bytes, default_vmon3_bytes,
        };
        use detective_x::{
            Calibration, ChannelRate, CoolerStatus, CrystalTelemetry, DeviceInfo, DoseCountRate,
            GpsFix, HprdsStatus, HttpInstrumentStatus, HttpSpectrum, InsightWaveform, ListBatch,
            Spectrum, Vmon3Status,
        };

        let mut spectrum = Spectrum::from_raw_words(0, &[10, 0x14_u32 | ROI_BIT, 30]);
        spectrum.live_time = Some(Duration::from_secs(9));
        spectrum.real_time = Some(Duration::from_secs(10));
        serde_round_trip(&spectrum);

        let calibration = Calibration {
            model: "Polynomial".to_owned(),
            coefficients: vec![0.12_f64, 0.183_1_f64, 1.2e-7_f64],
        };
        serde_round_trip(&calibration);

        let gps = GpsFix {
            latitude: 52.52_f64,
            longitude: 13.405_f64,
        };
        serde_round_trip(&gps);

        let crystal = CrystalTelemetry {
            crystal_temp_c: Some(-188.0_f64),
            battery_pct: Some(92),
            gps: Some(gps),
        };
        serde_round_trip(&crystal);

        let dose = DoseCountRate {
            gamma: ChannelRate {
                count_rate_cps: 88.0_f64,
                dose_rate_usv_h: 0.15_f64,
            },
            neutron: Some(ChannelRate {
                count_rate_cps: 1.5_f64,
                dose_rate_usv_h: 0.02_f64,
            }),
        };
        serde_round_trip(&dose);

        let device_info = DeviceInfo {
            model: "Detective-X".to_owned(),
            serial: Some("DX-0001".to_owned()),
            firmware_version: Some("DETX-410".to_owned()),
            endpoint: Some("usb:0A2D:003F".to_owned()),
        };
        serde_round_trip(&device_info);

        let cooler = CoolerStatus::from_bytes(&default_cooler_status_bytes()).unwrap();
        serde_round_trip(&cooler);

        let vmon3 = Vmon3Status::from_bytes(&default_vmon3_bytes()).unwrap();
        serde_round_trip(&vmon3);

        let hprds = HprdsStatus::from_bytes(&default_hprds_bytes()).unwrap();
        serde_round_trip(&hprds);

        let http_status = HttpInstrumentStatus {
            battery_pct: Some(88),
            crystal_temp_c: Some(-188.0_f64),
            crystal_temp_k: Some(85.15_f64),
            gps: Some(gps),
        };
        serde_round_trip(&http_status);

        let http_spectrum = HttpSpectrum {
            spectrum,
            raw_channel_data: vec![10.0_f64, 20.0_f64, 30.0_f64],
            live_time: Duration::from_secs(9),
            real_time: Duration::from_secs(10),
            dead_time_pct: Some(10.0_f64),
            calibration: Some(calibration),
        };
        serde_round_trip(&http_spectrum);

        let list_batch = ListBatch::from_raw_words(&[0x0000_1234, 0x8000_5678], 8)
            .with_host_filetime(Some(0x01DB_0000_1234_5678));
        serde_round_trip(&list_batch);

        let waveform = InsightWaveform {
            samples: vec![-250_i32, 0_i32, 512_i32],
            raw_words: vec![0xFFFF_FF06, 0, 512],
        };
        serde_round_trip(&waveform);
    }
}
