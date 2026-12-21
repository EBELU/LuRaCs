//! Public-boundary wire integration tests for the network HTTP/JSON `Detective-X`
//! `/remote/v1/...` REST API.
//!
//! Offline tests over [`MockHttpTransport`] run across all Cargo feature combinations
//! (`--no-default-features` through `--all-features`). Live loopback TCP server tests run
//! automatically whenever `feature = "http"` is enabled (default).

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use detective_x::http::{endpoints, parse_iso_duration, scale_dose_rate_to_micro_sv_per_hour};
    use detective_x::transport::{HttpResponse, MockHttpDoseChannel};
    use detective_x::{
        DetectiveXError, DetectiveXHttp, GpsFix, HttpMethod, MockHttpTransport, RetryPolicy,
    };

    fn build_configured_http_mock() -> MockHttpTransport {
        let mock = MockHttpTransport::new("192.168.1.77/");
        mock.set_battery_pct(87.6);
        mock.set_crystal_temp_k(85.15); // -188.0 C
        mock.set_gps(Some(GpsFix {
            latitude: 0.0,
            longitude: -0.1, // Valid equator fix!
        }));
        mock.set_spectrum(
            vec![0.0_f64, 5.0_f64, 10.0_f64, 20.0_f64],
            "PT12,5S",
            "PT13.0S",
        );
        mock.set_dose_count_rate(
            MockHttpDoseChannel {
                detector_type: "Gamma".to_owned(),
                remark: "Current".to_owned(),
                dose_unit: "ÂµSv/h".to_owned(), // UTF-8-as-Latin-1 mojibake
                dose_value: 0.42,
                count_unit: "cps".to_owned(),
                count_value: 95.0,
            },
            Some(MockHttpDoseChannel {
                detector_type: "Neutron".to_owned(),
                remark: "Current".to_owned(),
                dose_unit: "mRem/h".to_owned(),
                dose_value: 0.005, // 0.05 uSv/h
                count_unit: "CPS".to_owned(),
                count_value: 2.0,
            }),
        );
        mock.set_acquiring(false);
        mock
    }

    #[tokio::test]
    async fn mock_http_covers_all_7_endpoints_calibration_locking_and_409_423_semantics() {
        let mock = build_configured_http_mock();

        // 1) Non-destructive connect (GET instrumentStatus + GET calibration)
        let client = DetectiveXHttp::connect_transport(mock).await.unwrap();
        assert_eq!(client.base_url(), "http://192.168.1.77");

        let cal = client.cached_calibration().await.unwrap();
        assert_eq!(cal.model, "Polynomial");
        assert_eq!(cal.coefficients, vec![0.12_f64, 0.183_1_f64, 1.2e-7_f64]);
        assert_eq!(
            cal.coefficients_descending(),
            vec![1.2e-7_f64, 0.183_1_f64, 0.12_f64]
        );

        // 2) Instrument status: equator GPS + Kelvin -> Celsius + rounded battery %
        let status = client.instrument_status().await.unwrap();
        assert_eq!(status.battery_pct, Some(88));
        assert!((status.crystal_temp_c.unwrap() - (-188.0)).abs() < 1e-9_f64);
        assert_eq!(
            status.gps,
            Some(GpsFix {
                latitude: 0.0,
                longitude: -0.1,
            })
        );

        // 3) PUT start -> Ok(true), second start -> 409 AlreadyAcquiring & start_or_continue Ok(false)
        assert!(client.start_or_continue().await.unwrap());
        assert!(matches!(
            client.start().await,
            Err(DetectiveXError::AlreadyAcquiring)
        ));
        assert!(!client.start_or_continue().await.unwrap());

        // 4) GET spectrum: comma decimal ISO-8601 + channel auto-lock
        let spec = client.read_spectrum().await.unwrap();
        assert_eq!(spec.len(), 4);
        assert_eq!(spec.spectrum.counts, vec![0, 5, 10, 20]);
        assert_eq!(spec.live_time, Duration::from_millis(12_500));
        assert_eq!(spec.real_time, Duration::from_secs(13));
        assert_eq!(client.locked_channels().await, Some(4));
        assert!(spec.calibration.is_some());

        // 5) GET doseCountRate: mojibake Gamma + mRem/h Neutron
        let rates = client.read_dose_count_rate().await.unwrap();
        assert!((rates.gamma.dose_rate_usv_h - 0.42).abs() < 1e-12_f64);
        assert!((rates.gamma.count_rate_cps - 95.0).abs() < 1e-12_f64);
        let neutron = rates.neutron.expect("neutron channel present");
        assert!((neutron.dose_rate_usv_h - 0.05).abs() < 1e-12_f64);
        assert!((neutron.count_rate_cps - 2.0).abs() < 1e-12_f64);

        // 6) PUT stop & PUT clear (clear unlocks channel count)
        client.stop().await.unwrap();
        client.clear().await.unwrap();
        assert_eq!(client.locked_channels().await, None);
        assert_eq!(client.latest_dead_time_pct().await, None);

        // Verify all 7 endpoint paths and exact retry policies were recorded!
        let inner_mock = client.into_inner();
        let reqs = inner_mock.requests();
        let paths: Vec<(&str, HttpMethod, RetryPolicy)> = reqs
            .iter()
            .map(|req| (req.path.as_str(), req.method, req.retry))
            .collect();
        for expected in [
            (
                endpoints::INSTRUMENT_STATUS,
                HttpMethod::Get,
                RetryPolicy::Idempotent,
            ),
            (
                endpoints::CALIBRATION,
                HttpMethod::Get,
                RetryPolicy::Idempotent,
            ),
            (
                endpoints::SPECTRUM,
                HttpMethod::Get,
                RetryPolicy::Idempotent,
            ),
            (
                endpoints::DOSE_COUNT_RATE,
                HttpMethod::Get,
                RetryPolicy::Idempotent,
            ),
            (
                endpoints::ACQ_START,
                HttpMethod::Put,
                RetryPolicy::NonIdempotent,
            ),
            (
                endpoints::ACQ_STOP,
                HttpMethod::Put,
                RetryPolicy::NonIdempotent,
            ),
            (
                endpoints::ACQ_CLEAR,
                HttpMethod::Put,
                RetryPolicy::NonIdempotent,
            ),
        ] {
            assert!(paths.contains(&expected));
        }
    }

    #[tokio::test]
    async fn http_423_locked_gps_edge_cases_channel_drift_and_uncalibrated_connect() {
        // 1) Non-destructive connect tolerates 404 calibration and preserves active acquisition.
        let mock = MockHttpTransport::new("10.0.0.5");
        mock.set_acquiring(true);
        mock.set_already_acquiring_status(423);
        mock.set_calibration_coefficients(None); // 404
        let client = DetectiveXHttp::connect_transport(mock).await.unwrap();
        assert_eq!(client.cached_calibration().await, None);
        assert!(matches!(
            client.start().await,
            Err(DetectiveXError::AlreadyAcquiring)
        ));
        assert!(!client.start_or_continue().await.unwrap());

        // 2) Uncalibrated unit with empty coefficients (Protocol error) also succeeds on connect.
        let mock_uncal = MockHttpTransport::new("10.0.0.6");
        mock_uncal.set_calibration_coefficients(Some(Vec::new()));
        let uncal_client = DetectiveXHttp::connect_transport(mock_uncal).await.unwrap();
        assert_eq!(uncal_client.cached_calibration().await, None);

        // 3) GPS edge cases: prime meridian (51.5, 0.0) valid, Null Island (0.0, 0.0) -> None!
        let mock_gps = MockHttpTransport::new("10.0.0.7");
        mock_gps.set_gps(Some(GpsFix {
            latitude: 51.5,
            longitude: 0.0,
        }));
        let gps_client = DetectiveXHttp::from_transport(mock_gps);
        assert_eq!(
            gps_client.telemetry().gps().await.unwrap(),
            Some(GpsFix {
                latitude: 51.5,
                longitude: 0.0,
            })
        );

        let mock_null = MockHttpTransport::new("10.0.0.8");
        mock_null.set_gps(Some(GpsFix {
            latitude: 0.0,
            longitude: 0.0,
        }));
        let null_client = DetectiveXHttp::from_transport(mock_null);
        assert_eq!(null_client.telemetry().gps().await.unwrap(), None);

        // 4) Auto-locked channel count drift rejection + explicit unlock_channel_count()
        let mock_drift = MockHttpTransport::new("10.0.0.9");
        mock_drift.set_spectrum(vec![1.0_f64, 2.0_f64, 3.0_f64], "PT5S", "PT5S");
        mock_drift.inject_next_response(HttpResponse {
        status: 200,
        body: br#"{"Measurement":{"Spectrum":{"ChannelData":[1.0,2.0,3.0],"LiveTime":"PT5S","RealTime":"PT5S"}}}"#
            .to_vec(),
    });
        mock_drift.inject_next_response(HttpResponse {
        status: 200,
        body: br#"{"Measurement":{"Spectrum":{"ChannelData":[1.0,2.0,3.0,4.0,5.0],"LiveTime":"PT6S","RealTime":"PT6S"}}}"#
            .to_vec(),
    });
        mock_drift.inject_next_response(HttpResponse {
        status: 200,
        body: br#"{"Measurement":{"Spectrum":{"ChannelData":[1.0,2.0,3.0,4.0,5.0],"LiveTime":"PT7S","RealTime":"PT7S"}}}"#
            .to_vec(),
    });

        let drift_client = DetectiveXHttp::from_transport(mock_drift);
        assert_eq!(drift_client.read_spectrum().await.unwrap().len(), 3);
        assert_eq!(drift_client.locked_channels().await, Some(3));
        assert!(matches!(
            drift_client.read_spectrum().await,
            Err(DetectiveXError::Protocol(_))
        ));
        assert_eq!(drift_client.locked_channels().await, Some(3));

        drift_client.unlock_channel_count().await;
        assert_eq!(drift_client.locked_channels().await, None);
        assert_eq!(drift_client.read_spectrum().await.unwrap().len(), 5);
        assert_eq!(drift_client.locked_channels().await, Some(5));
    }

    #[test]
    fn iso_8601_duration_and_all_8_dose_rate_units_plus_mojibake_variants() {
        // Valid ISO-8601 durations: comma decimal, weeks, days, zero Y/M
        assert_eq!(
            parse_iso_duration("PT12,5S").unwrap(),
            Duration::from_millis(12_500)
        );
        assert_eq!(
            parse_iso_duration("P1W").unwrap(),
            Duration::from_secs(604_800)
        );
        assert_eq!(
            parse_iso_duration("P1DT2H3M4.25S").unwrap(),
            Duration::new(86_400 + 7_200 + 180 + 4, 250_000_000)
        );
        assert_eq!(
            parse_iso_duration("P0Y0M2D").unwrap(),
            Duration::from_secs(172_800)
        );
        assert_eq!(parse_iso_duration("+PT0S").unwrap(), Duration::ZERO);

        // Invalid ISO-8601 durations: non-zero Y/M, negative, overflow, empty T, out-of-order
        for invalid in [
            "",
            "P",
            "PT",
            "-PT1S",
            "P1Y",
            "P2M",
            "PT1S2M",
            "PT1S2S",
            "P999999999999999999999999999999999999999D",
        ] {
            assert!(
                matches!(
                    parse_iso_duration(invalid),
                    Err(DetectiveXError::Protocol(_))
                ),
                "expected Protocol error for `{invalid}`"
            );
        }

        // All 8 dose-rate units + UTF-8 mojibake 'ÂµSv/h' + Greek mu 'μSv/h'
        let cases = [
            (500.0_f64, "nSv/h", 0.5_f64),
            (1.25_f64, "uSv/h", 1.25_f64),
            (1.25_f64, "µSv/h", 1.25_f64),
            (1.25_f64, "μSv/h", 1.25_f64),
            (1.25_f64, "ÂµSv/h", 1.25_f64),
            (0.002_f64, "mSv/h", 2.0_f64),
            (0.001_f64, "cSv/h", 10.0_f64),
            (0.000_001_f64, "Sv/h", 1.0_f64),
            (100.0_f64, "uRem/h", 1.0_f64),
            (100.0_f64, "ÂµRem/h", 1.0_f64),
            (0.5_f64, "mRem/h", 5.0_f64),
            (0.001_f64, "rem/h", 10.0_f64),
        ];
        for (val, unit, expected_usv_h) in cases {
            let got = scale_dose_rate_to_micro_sv_per_hour(val, unit).unwrap();
            assert!(
                (got - expected_usv_h).abs() < 1e-12_f64,
                "unit `{unit}`: expected {expected_usv_h}, got {got}"
            );
        }
        let _neg_err = scale_dose_rate_to_micro_sv_per_hour(-1.0, "uSv/h").unwrap_err();
        let _unit_err = scale_dose_rate_to_micro_sv_per_hour(1.0, "R/h").unwrap_err();
    }

    #[cfg(feature = "http")]
    fn loopback_retry_route(
        method: &str,
        path: &str,
        acquiring: &std::sync::atomic::AtomicBool,
        spectrum_hits: &std::sync::atomic::AtomicUsize,
        clear_hits: &std::sync::atomic::AtomicUsize,
    ) -> (&'static str, &'static str) {
        use std::sync::atomic::Ordering;

        match (method, path) {
            ("GET", endpoints::INSTRUMENT_STATUS) => (
                "200 OK",
                r#"{"InstrumentStatus":{"Battery":91.4,"CrystalTemperature":85.15,"Coordinates":[0.0,-0.25]}}"#,
            ),
            ("GET", endpoints::CALIBRATION) => (
                "200 OK",
                r#"{"CalibrationType":{"EquationModel":{"Model":"Polynomial","Coefficients":[0.25,0.5]}}}"#,
            ),
            ("PUT", endpoints::ACQ_START) => {
                if acquiring.swap(true, Ordering::SeqCst) {
                    ("423 Locked", "Already acquiring")
                } else {
                    ("200 OK", "")
                }
            }
            ("GET", endpoints::SPECTRUM) => {
                let hit = spectrum_hits.fetch_add(1, Ordering::SeqCst);
                if hit == 0 {
                    ("503 Service Unavailable", "temporary overload")
                } else {
                    (
                        "200 OK",
                        r#"{"Measurement":{"Spectrum":{"ChannelData":[2.0,8.0,16.0,4.0],"LiveTime":"PT9,0S","RealTime":"PT10.0S"}}}"#,
                    )
                }
            }
            ("GET", endpoints::DOSE_COUNT_RATE) => (
                "200 OK",
                "{\"Measurement\":{\"CountDoseData\":[{\"DetectorType\":\"Gamma\",\"Remark\":\"Current\",\"DoseRate\":[{\"unit\":\"\u{00c2}\u{00b5}Sv/h\",\"value\":0.25}],\"CountRate\":{\"unit\":\"cps\",\"value\":60.0}},{\"DetectorType\":\"Neutron\",\"Remark\":\"Current\",\"DoseRate\":[{\"unit\":\"\u{03bc}Sv/h\",\"value\":0.03}],\"CountRate\":{\"unit\":\"cps\",\"value\":1.2}}]}}",
            ),
            ("PUT", endpoints::ACQ_STOP) => {
                acquiring.store(false, Ordering::SeqCst);
                ("200 OK", "")
            }
            ("PUT", endpoints::ACQ_CLEAR) => {
                let hit = clear_hits.fetch_add(1, Ordering::SeqCst);
                if hit == 0 {
                    ("503 Service Unavailable", "busy clearing")
                } else {
                    ("200 OK", "")
                }
            }
            _ => ("404 Not Found", "not found"),
        }
    }

    #[cfg(feature = "http")]
    async fn serve_loopback_retry_requests(
        listener: tokio::net::TcpListener,
        spectrum_hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        clear_hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let acquiring = Arc::new(AtomicBool::new(false));
        for _ in 0_usize..10_usize {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0_u8; 1024];
            loop {
                let read_bytes = sock.read(&mut chunk).await.unwrap();
                if read_bytes == 0 {
                    break;
                }
                if let Some(slice) = chunk.get(..read_bytes) {
                    buf.extend_from_slice(slice);
                }
                if buf.windows(4).any(|win| win == b"\r\n\r\n") {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&buf);
            let first = req.lines().next().unwrap_or("");
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");

            let (status_line, body) =
                loopback_retry_route(method, path, &acquiring, &spectrum_hits, &clear_hits);

            let raw = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(raw.as_bytes()).await.unwrap();
            let _shutdown = sock.shutdown().await;
        }
    }

    #[cfg(feature = "http")]
    #[tokio::test]
    async fn live_loopback_http_server_verifies_all_endpoints_503_get_retry_and_zero_put_retry() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use detective_x::{HttpConfig, ReqwestHttpTransport};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let spectrum_hits = Arc::new(AtomicUsize::new(0));
        let clear_hits = Arc::new(AtomicUsize::new(0));
        let server = tokio::spawn(serve_loopback_retry_requests(
            listener,
            Arc::clone(&spectrum_hits),
            Arc::clone(&clear_hits),
        ));

        let cfg = HttpConfig {
            max_retries: 2,
            ..HttpConfig::default()
        };
        let client: DetectiveXHttp<ReqwestHttpTransport> =
            DetectiveXHttp::connect(addr.to_string(), cfg)
                .await
                .unwrap();
        assert_eq!(client.base_url(), format!("http://{addr}"));
        assert_eq!(
            client.cached_calibration().await.unwrap().coefficients,
            vec![0.25_f64, 0.5_f64]
        );

        // PUT start -> 200 (Ok(true)), then 423 -> start_or_continue Ok(false)
        assert!(client.start_or_continue().await.unwrap());
        assert!(!client.start_or_continue().await.unwrap());

        // Idempotent GET spectrum hits 503 once, retries automatically, and succeeds!
        let spec = client.read_spectrum().await.unwrap();
        assert_eq!(spectrum_hits.load(Ordering::SeqCst), 2);
        assert_eq!(spec.spectrum.counts, vec![2, 8, 16, 4]);
        assert!((spec.dead_time_pct.unwrap() - 10.0).abs() < 1e-9_f64);
        assert_eq!(client.locked_channels().await, Some(4));

        // GET doseCountRate with mojibake ÂµSv/h + Greek μSv/h
        let rates = client.read_dose_count_rate().await.unwrap();
        assert!((rates.gamma.dose_rate_usv_h - 0.25).abs() < 1e-12_f64);
        assert!((rates.neutron.unwrap().dose_rate_usv_h - 0.03).abs() < 1e-12_f64);

        // PUT stop succeeds
        client.stop().await.unwrap();

        // Non-idempotent PUT clear hits 503 -> MUST NOT RETRY (exactly 1 hit!)
        let err = client.clear().await.unwrap_err();
        assert!(matches!(
            err,
            DetectiveXError::Http {
                status: Some(503),
                retryable: true,
                ..
            }
        ));
        assert_eq!(clear_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            client.locked_channels().await,
            Some(4),
            "failed clear must not unlock channel count"
        );

        // Explicit second clear succeeds and unlocks channel count
        client.clear().await.unwrap();
        assert_eq!(clear_hits.load(Ordering::SeqCst), 2);
        assert_eq!(client.locked_channels().await, None);

        server.await.unwrap();
    }
}
