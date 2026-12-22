mod prop_tests {
    use super::super::protocol::{parse_seconds, parse_stream_line};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn prop_identifinder_protocol_parsers_never_panic(line in ".*") {
            drop(parse_stream_line(&line));
            let _secs = parse_seconds(Some(&serde_json::Value::String(line)));
        }
    }
}

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::IdentifinderDriver;
use super::protocol::{parse_leading_number, parse_seconds, parse_stream_line};
use crate::driver::{DeviceDriver as _, DeviceError};

#[tokio::test]
async fn identifinder_connect_network_and_driver_methods() {
    use crate::devices::identifinder::connect_network;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0_u8; 4096];
                if let Ok(n_bytes) = socket.read(&mut buf).await
                    && n_bytes > 0
                {
                    let req = String::from_utf8_lossy(buf.get(..n_bytes).unwrap_or_default());
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.contains("/virtualPha/signalR") {
                        let sse_body = ": keepalive\n\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse_body}"
                        );
                        if socket.write_all(resp.as_bytes()).await.is_ok() {
                            let mut sink = [0_u8; 64];
                            drop(socket.read(&mut sink).await);
                        }
                    } else {
                        let json_body = r#"{"ok":true}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
                            json_body.len()
                        );
                        drop(socket.write_all(resp.as_bytes()).await);
                    }
                }
            });
        }
    });

    let drv = connect_network(&addr.to_string()).await.unwrap();
    assert_eq!(drv.base_url(), format!("http://{addr}"));
    assert_eq!(drv.info().model, "IdentiFINDER R400");
    let _status = drv.read_status().await.unwrap();
    let _spec = drv.read_spectrum().await.unwrap();
    drv.start_acquisition().await.unwrap();
    drv.on_reconnect().await.unwrap();
    let _ident = drv.identify_spectrum().await.unwrap();
    let _saved = drv.save_spectrum().await.unwrap();
    drop(drv.stop_acquisition().await);

    // Connect error -> map_reqwest_err
    let dead = IdentifinderDriver::new("http://127.0.0.1:1", "Dead").unwrap();
    let _err = dead.command("Start").await.unwrap_err();

    // Stream line edge cases (empty after data:, non-numeric, null/bool values)
    assert!(parse_stream_line("data:   ").is_empty());
    let edge = parse_stream_line(
        r#"{"M":[{"success":true,"Misc":{"GammaRate":"bad","DoseRate":null,"LiveTime":true}}]}"#,
    );
    assert_eq!(edge.len(), 1);
    let misc = edge.first().unwrap().misc.as_ref().unwrap();
    assert_eq!(parse_seconds(misc.live_time.as_ref()), 0.0_f64);
    assert_eq!(parse_leading_number(Some(&json!(true))), 0.0_f64);
    assert_eq!(parse_leading_number(None), 0.0_f64);

    // HTTP 500, invalid JSON, and {"success":false} -> map_reqwest_err / hardware rejection
    let err_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err_addr = err_listener.local_addr().unwrap();
    tokio::spawn(async move {
        for resp in [
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 8\r\nConnection: close\r\n\r\nnot json",
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"success\":false}",
        ] {
            if let Ok((mut stream, _)) = err_listener.accept().await {
                let mut buf = [0_u8; 512];
                drop(stream.read(&mut buf).await);
                drop(stream.write_all(resp.as_bytes()).await);
            }
        }
    });
    let err_drv = IdentifinderDriver::new(format!("http://{err_addr}"), "Err").unwrap();
    assert!(matches!(
        err_drv.command("Start").await,
        Err(DeviceError::Hardware(_))
    ));
    let _stop_err = err_drv.command("Stop").await.unwrap_err();
    assert!(matches!(
        err_drv.command("Clear").await,
        Err(DeviceError::Hardware(_))
    ));
}

#[test]
fn identifinder_parse_stream_line_batched_m_payloads() {
    let line = concat!(
        r#"data: {"M":["#,
        r#"{"success":true,"running":true,"Misc":{"GammaRate":"10 cps","DoseRate":"100 nSv/h"}},"#,
        r#"{"success":false,"running":false},"#,
        r#"{"success":true,"running":true,"Spectrum":[5,6,7]}"#,
        r#"]}"#
    );
    let payloads = parse_stream_line(line);
    assert_eq!(payloads.len(), 2);
    assert!(payloads.first().expect("first payload").misc.is_some());
    assert_eq!(
        payloads.get(1).expect("second payload").spectrum.as_deref(),
        Some(&[5.0_f64, 6.0_f64, 7.0_f64][..])
    );
}

#[tokio::test]
async fn identifinder_restart_reset_and_misc_only_frames() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let sse_connections = Arc::new(AtomicUsize::new(0));
    let sse_conns_clone = Arc::clone(&sse_connections);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let sse_conns = Arc::clone(&sse_conns_clone);
            tokio::spawn(async move {
                let mut buf = [0_u8; 4096];
                if let Ok(n_bytes) = socket.read(&mut buf).await
                    && n_bytes > 0
                {
                    let req = String::from_utf8_lossy(buf.get(..n_bytes).unwrap_or_default());
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.contains("/virtualPha/signalR") {
                        let conn_idx = sse_conns.fetch_add(1, Ordering::SeqCst);
                        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
                        if socket.write_all(header.as_bytes()).await.is_ok() {
                            let event = if conn_idx == 0 {
                                // First connection: spectrum frame, then Misc-only frame
                                concat!(
                                    "data: {\"M\":[{\"success\":true,\"running\":true,",
                                    "\"Misc\":{\"LiveTime\":\"10.0 s\",\"RealTime\":\"10.0 s\",",
                                    "\"DoseRate\":\"500 nSv/h\",\"GammaRate\":\"20 cps\"},",
                                    "\"Spectrum\":[1,2,3,4]}]}\n\n",
                                    "data: {\"M\":[{\"success\":true,\"running\":true,",
                                    "\"Misc\":{\"DoseRate\":\"2.0 mSv/h\",\"GammaRate\":\"99.5 cps\"}}]}\n\n"
                                )
                            } else {
                                // Second connection (after stop -> start): new reading
                                concat!(
                                    "data: {\"M\":[{\"success\":true,\"running\":true,",
                                    "\"Misc\":{\"DoseRate\":\"0.75 uSv/h\",\"GammaRate\":\"123.0 cps\"}}]}\n\n"
                                )
                            };
                            drop(socket.write_all(event.as_bytes()).await);
                            // Keep stream open until client disconnects
                            let mut sink = [0_u8; 64];
                            drop(socket.read(&mut sink).await);
                        }
                    } else {
                        let json_body = r#"{"success":true}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
                            json_body.len()
                        );
                        drop(socket.write_all(resp.as_bytes()).await);
                    }
                }
            });
        }
    });

    let drv = IdentifinderDriver::new(format!("http://{addr}"), "R400_lifecycle").unwrap();
    assert!(
        drv.link()
            .probe_url()
            .ends_with(super::protocol::endpoints::API)
    );
    drv.on_reconnect().await.unwrap();

    // Wait for Misc-only frame to update realtime cache (99.5 cps, 2000.0 uSv/h)
    let mut saw_misc = false;
    for _ in 0_i32..30_i32 {
        let rt = drv.read_realtime().await.unwrap();
        if (rt.cps - 99.5).abs() < 1e-6_f64 {
            assert!((rt.dr - 2000.0).abs() < 1e-4_f64);
            saw_misc = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_misc,
        "expected Misc-only frame to update realtime cache"
    );

    // Spectrum from first frame is still present
    let spec = drv.read_spectrum().await.unwrap();
    assert_eq!(
        spec.y_axis.as_slice().unwrap(),
        &[1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64]
    );

    // reset_spectrum clears cached spectrum
    drv.reset_spectrum().await.unwrap();
    let cleared = drv.read_spectrum().await.unwrap();
    assert_eq!(cleared.y_axis.sum(), 0.0_f64);

    // stop_acquisition -> start_acquisition restarts SSE stream
    drv.stop_acquisition().await.unwrap();
    drv.start_acquisition().await.unwrap();

    let mut saw_restarted = false;
    for _ in 0_i32..30_i32 {
        if let Ok(rt) = drv.read_realtime().await
            && (rt.cps - 123.0).abs() < 1e-6_f64
        {
            assert!((rt.dr - 0.75).abs() < 1e-6_f64);
            saw_restarted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_restarted,
        "expected start_acquisition after stop_acquisition to restart SSE stream"
    );
    assert!(sse_connections.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn identifinder_sse_disconnect_and_idle_timeout_report_link_error() {
    // 1. Immediate SSE EOF -> read_realtime / read_spectrum return Err(DeviceError::Link(_))
    let eof_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eof_addr = eof_listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = eof_listener.accept().await {
            let mut buf = [0_u8; 4096];
            drop(socket.read(&mut buf).await);
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            drop(socket.write_all(resp.as_bytes()).await);
        }
    });

    let drv_eof = IdentifinderDriver::new(format!("http://{eof_addr}"), "R400_eof").unwrap();
    drv_eof.start_stream();
    let mut saw_err = false;
    for _ in 0_i32..30_i32 {
        if matches!(drv_eof.read_realtime().await, Err(DeviceError::Link(_))) {
            assert!(matches!(
                drv_eof.read_spectrum().await,
                Err(DeviceError::Link(_))
            ));
            saw_err = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_err,
        "expected SSE EOF to cause Err(DeviceError::Link(_))"
    );

    // 2. Stalled SSE stream -> idle timeout causes Err(DeviceError::Link(_))
    let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_addr = stall_listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = stall_listener.accept().await {
            let mut buf = [0_u8; 4096];
            drop(socket.read(&mut buf).await);
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
            drop(socket.write_all(resp.as_bytes()).await);
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    let drv_stall = IdentifinderDriver::new(format!("http://{stall_addr}"), "R400_stall")
        .unwrap()
        .with_sse_idle_timeout(Duration::from_millis(80));
    drv_stall.start_stream();
    let mut saw_timeout = false;
    for _ in 0_i32..30_i32 {
        if matches!(drv_stall.read_realtime().await, Err(DeviceError::Link(_))) {
            assert!(matches!(
                drv_stall.read_spectrum().await,
                Err(DeviceError::Link(_))
            ));
            saw_timeout = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_timeout,
        "expected SSE idle timeout to cause Err(DeviceError::Link(_))"
    );
}

#[tokio::test]
async fn identifinder_sse_line_buffer_overflow_aborts_with_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0_u8; 4096];
            drop(socket.read(&mut buf).await);
            let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
            if socket.write_all(header.as_bytes()).await.is_ok() {
                let chunk = vec![b'A'; 64 * 1024];
                for _ in 0_i32..20_i32 {
                    if socket.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    let drv = IdentifinderDriver::new(format!("http://{addr}"), "R400_oom").unwrap();
    drv.start_stream();
    let mut saw_err = false;
    for _ in 0_i32..40_i32 {
        if matches!(drv.read_realtime().await, Err(DeviceError::Link(_))) {
            saw_err = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_err,
        "expected >1 MiB newline-less SSE stream to abort with DeviceError::Link"
    );
}

#[tokio::test]
async fn identifinder_stream_and_commands() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_clone = Arc::clone(&recorded);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let recorded_inner = Arc::clone(&recorded_clone);
            tokio::spawn(async move {
                let mut buf = [0_u8; 4096];
                if let Ok(n_bytes) = socket.read(&mut buf).await
                    && n_bytes > 0
                {
                    let req = String::from_utf8_lossy(buf.get(..n_bytes).unwrap_or_default());
                    let first_line = req.lines().next().unwrap_or("").to_owned();
                    recorded_inner.lock().unwrap().push(first_line.clone());

                    if first_line.contains("/virtualPha/signalR") {
                        let sse_body = concat!(
                            "data: {\"M\":[{\"success\":true,\"running\":true,",
                            "\"Misc\":{\"LiveTime\":\"25.0 s\",\"RealTime\":\"26.0 s\",",
                            "\"DoseRate\":\"0.25 uSv/h\",\"GammaRate\":\"75.5 cps\"},",
                            "\"Spectrum\":[10,20,30,40]}]}\n\n"
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse_body}"
                        );
                        if socket.write_all(resp.as_bytes()).await.is_ok() {
                            let mut sink = [0_u8; 64];
                            drop(socket.read(&mut sink).await);
                        }
                    } else {
                        let json_body = r#"{"ok":true}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
                            json_body.len()
                        );
                        drop(socket.write_all(resp.as_bytes()).await);
                    }
                }
            });
        }
    });

    let base_url = format!("http://{addr}");
    let driver = IdentifinderDriver::new(&base_url, "R400_test").unwrap();

    driver.on_reconnect().await.unwrap();

    // Give the SSE task a moment to process the streamed event
    let mut got_spec = false;
    for _ in 0_i32..20_i32 {
        let rt = driver.read_realtime().await.unwrap();
        if (rt.cps - 75.5).abs() < 1e-6_f64 {
            assert!((rt.dr - 0.25).abs() < 1e-6_f64);
            got_spec = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(got_spec, "expected streamed telemetry from SignalR SSE");

    let spec = driver.read_spectrum().await.unwrap();
    assert_eq!(
        spec.y_axis.as_slice().unwrap(),
        &[10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64]
    );
    assert!((spec.live_time - 25.0).abs() < 1e-6_f64);
    assert_eq!(spec.real_time, Some(26.0_f64));

    driver.reset_spectrum().await.unwrap();
    driver.stop_acquisition().await.unwrap();

    let reqs = recorded.lock().unwrap();
    assert!(
        reqs.iter()
            .any(|req| req.contains("/virtualPha/api/?action=Start"))
    );
    assert!(
        reqs.iter()
            .any(|req| req.contains("/virtualPha/api/?action=Clear"))
    );
    assert!(
        reqs.iter()
            .any(|req| req.contains("/virtualPha/api/?action=Stop"))
    );
    drop(reqs);
}

#[test]
fn identifinder_unit_normalization_and_parse_seconds_extended() {
    assert!((parse_leading_number(Some(&json!("450 nSv/h"))) - 0.45).abs() < 1e-6_f64);
    assert!((parse_leading_number(Some(&json!("1.2 mSv/h"))) - 1200.0).abs() < 1e-4_f64);
    assert!((parse_leading_number(Some(&json!("1.2e-3 uSv/h"))) - 0.0012).abs() < 1e-9_f64);
    assert!((parse_leading_number(Some(&json!("2.5E+2 cps"))) - 250.0).abs() < 1e-6_f64);

    assert!((parse_seconds(Some(&json!("54.0 S"))) - 54.0).abs() < 1e-6_f64);
    assert!((parse_seconds(Some(&json!("1.5 min"))) - 90.0).abs() < 1e-6_f64);
    assert!((parse_seconds(Some(&json!("500 ms"))) - 0.5).abs() < 1e-6_f64);
    assert!((parse_seconds(Some(&json!("0.5 h"))) - 1800.0).abs() < 1e-6_f64);
}

#[test]
fn parse_seconds_and_leading_number() {
    assert!((parse_seconds(Some(&json!("54.0 s"))) - 54.0).abs() < 1e-6_f64);
    assert!((parse_seconds(Some(&json!(12.5_f64))) - 12.5).abs() < 1e-6_f64);
    assert!((parse_seconds(None) - 0.0).abs() < 1e-6_f64);

    assert!((parse_leading_number(Some(&json!("0.45 µSv/h"))) - 0.45).abs() < 1e-6_f64);
    assert!((parse_leading_number(Some(&json!("128.2 cps"))) - 128.2).abs() < 1e-6_f64);
    assert!((parse_leading_number(Some(&json!(42_i32))) - 42.0).abs() < 1e-6_f64);
}

#[test]
fn parse_stream_line_parses_sse_and_raw_json() {
    let sse_line = r#"data: {"M":[{"success":true,"running":true,"Misc":{"LiveTime":"10.0 s","RealTime":"10.5 s","DoseRate":"0.12 uSv/h","GammaRate":"33.3 cps"},"Spectrum":[1,2,3]}]}"#;
    let payloads = parse_stream_line(sse_line);
    assert_eq!(payloads.len(), 1);
    let first = payloads.first().unwrap();
    assert!(first.running);
    assert_eq!(
        first.spectrum.as_deref(),
        Some(&[1.0_f64, 2.0_f64, 3.0_f64][..])
    );

    // Raw JSON without `data:` prefix
    let raw_json = r#"{"M":[{"success":true,"running":false}]}"#;
    let payloads2 = parse_stream_line(raw_json);
    assert_eq!(payloads2.len(), 1);
    assert!(!payloads2.first().unwrap().running);

    // Unsuccessful payload is ignored
    let fail_line = r#"data: {"M":[{"success":false}]}"#;
    assert!(parse_stream_line(fail_line).is_empty());

    // Keepalive / non-JSON ignored
    assert!(parse_stream_line(": keepalive").is_empty());
}

#[tokio::test]
async fn identifinder_unit_safety_latin1_micro_and_partial_misc_preservation() {
    use super::protocol::{parse_count_rate_cps, parse_dose_rate_usv_h};

    // 1. Dose-rate vs count-rate disambiguation and unknown-unit rejection
    assert_eq!(
        parse_dose_rate_usv_h(Some(&json!("1.5 mrem/h"))),
        Some(15.0_f64)
    );
    assert_eq!(
        parse_dose_rate_usv_h(Some(&json!("2.0 uGy/h"))),
        Some(2.0_f64)
    );
    let unknown = parse_dose_rate_usv_h(Some(&json!("500 bogus_unit"))).unwrap();
    assert!(
        unknown.is_nan(),
        "unknown dose-rate unit must yield NaN instead of 1.0x multiplier"
    );

    assert_eq!(
        parse_count_rate_cps(Some(&json!("2.0 Mcps"))),
        Some(2_000_000.0_f64)
    );
    assert_eq!(
        parse_count_rate_cps(Some(&json!("500 mcps"))),
        Some(0.5_f64)
    );
    assert_eq!(parse_count_rate_cps(Some(&json!("120 cpm"))), Some(2.0_f64));

    // 2. Raw Latin-1 0xB5 ('µ') SSE line + partial Misc update preserving existing fields + empty spectrum ignored
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0_u8; 4096];
                if let Ok(n_bytes) = socket.read(&mut buf).await
                    && n_bytes > 0
                {
                    let req = String::from_utf8_lossy(buf.get(..n_bytes).unwrap_or_default());
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.contains("/virtualPha/signalR") {
                        let mut sse_bytes =
                            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n".to_vec();
                        // Frame 1: contains raw Latin-1 0xB5 ('µ') in "0.85 \xB5Sv/h" + 4-bin spectrum
                        sse_bytes.extend_from_slice(
                            b"data: {\"M\":[{\"success\":true,\"running\":true,\"Misc\":{\"LiveTime\":\"9.0 s\",\"RealTime\":\"10.0 s\",\"DoseRate\":\"0.85 \xB5Sv/h\",\"GammaRate\":\"40 cps\"},\"Spectrum\":[1,2,3,4]}]}\n\n",
                        );
                        // Frame 2: partial Misc (only GammaRate updated, DoseRate/LiveTime omitted) + empty Spectrum []
                        sse_bytes.extend_from_slice(
                            b"data: {\"M\":[{\"success\":true,\"running\":true,\"Misc\":{\"GammaRate\":\"55 cps\"},\"Spectrum\":[]}]}\n\n",
                        );
                        if socket.write_all(&sse_bytes).await.is_ok() {
                            let mut sink = [0_u8; 64];
                            drop(socket.read(&mut sink).await);
                        }
                    } else {
                        let body = r#"{"success":true}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        drop(socket.write_all(resp.as_bytes()).await);
                    }
                }
            });
        }
    });

    let drv = IdentifinderDriver::new(format!("http://{addr}"), "R400_latin1").unwrap();
    drv.on_reconnect().await.unwrap();

    let mut saw_updated = false;
    for _ in 0_i32..30_i32 {
        let rt = drv.read_realtime().await.unwrap();
        if (rt.cps - 55.0).abs() < 1e-6_f64 {
            assert!(
                (rt.dr - 0.85).abs() < 1e-6_f64,
                "partial Misc frame must preserve previous 0.85 uSv/h parsed from Latin-1 0xB5, got {}",
                rt.dr
            );
            assert!(
                (rt.dead_time - 10.0).abs() < 1e-4_f64,
                "partial Misc frame must preserve dead_time 10%, got {}",
                rt.dead_time
            );
            saw_updated = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_updated,
        "expected Latin-1 and partial Misc SSE frames to be applied"
    );

    let spec = drv.read_spectrum().await.unwrap();
    assert_eq!(
        spec.y_axis.as_slice().unwrap(),
        &[1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64],
        "empty Spectrum: [] must be ignored rather than overwriting valid 4-bin spectrum"
    );
}
