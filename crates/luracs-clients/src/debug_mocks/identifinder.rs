//! Localhost HTTP + `SignalR` SSE mock server for `identiFINDER R400 (Debug)`.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::synth::{NuclidePreset, NuclideSampler, SamplerConfig};
use crate::device_wrapper_base::{ConnectionType, DeviceAddress};
use crate::devices::ConnectedDriver;
use crate::devices::identifinder::IdentifinderDriver;
use crate::link::MockLink;
use crate::mock_client::MockDevice;
use crate::runner::CancelToken;

/// Spawns a localhost HTTP + SSE mock server for `identiFINDER R400` and returns
/// a connected [`IdentifinderDriver`].
///
/// The background TCP accept loop exits automatically when the returned driver's
/// [`HttpLink`](crate::link::HttpLink) is closed.
pub(super) fn connect_identifinder_mock() -> ConnectedDriver {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|sock| {
            sock.set_nonblocking(true)?;
            Ok(sock)
        })
        .ok();
    let (base_url, std_listener) = match listener {
        Some(sock) => {
            let port = sock.local_addr().map_or(0, |addr| addr.port());
            (format!("http://127.0.0.1:{port}"), Some(sock))
        }
        None => ("http://127.0.0.1:1".to_owned(), None),
    };

    let Ok(driver) = IdentifinderDriver::new(base_url, "identiFINDER R400 (Debug)") else {
        return ConnectedDriver {
            driver: Box::new(MockDevice::new(
                DeviceAddress::Other("identiFINDER R400 (Debug)".to_owned()),
                ConnectionType::Network,
            )),
            link: Box::new(MockLink::ble_mock("DEBUG:identiFINDER-R400")),
        };
    };
    let link = Arc::clone(driver.link());
    let close_token = link.close_token().clone();

    if let Some(std_sock) = std_listener {
        let sampler = Arc::new(Mutex::new(NuclideSampler::new(SamplerConfig {
            calib: [0.0_f64, 3.0_f64, 0.0_f64],
            channels: 1024,
            fwhm_at_662_kev: 52.0_f64,
            mean_cps: 160.0_f64,
            nuclide: NuclidePreset::Cs137Co60,
            seed: 0x0400_1DE7,
        })));
        tokio::spawn(run_mock_server(std_sock, sampler, close_token));
    }

    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}

async fn handle_client(
    mut stream: TcpStream,
    sampler: Arc<Mutex<NuclideSampler>>,
    cancel: CancelToken,
) {
    let mut req_buf = [0_u8; 1024];
    let n_read = stream.read(&mut req_buf).await.unwrap_or(0);
    let req = String::from_utf8_lossy(req_buf.get(..n_read).unwrap_or(&[]));
    let first_line = req.lines().next().unwrap_or("");

    if first_line.contains("/virtualPha/signalR") {
        serve_sse_stream(&mut stream, &sampler, &cancel).await;
    } else {
        if first_line.contains("action=Clear") {
            sampler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
        let body = r#"{"success":true}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        drop(stream.write_all(resp.as_bytes()).await);
    }
}

async fn run_mock_server(
    std_sock: std::net::TcpListener,
    sampler: Arc<Mutex<NuclideSampler>>,
    cancel: CancelToken,
) {
    let Ok(listener) = TcpListener::from_std(std_sock) else {
        return;
    };
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    break;
                };
                let s_clone = Arc::clone(&sampler);
                let c_clone = cancel.clone();
                tokio::spawn(handle_client(stream, s_clone, c_clone));
            }
        }
    }
}

async fn serve_sse_stream(
    stream: &mut TcpStream,
    sampler: &Arc<Mutex<NuclideSampler>>,
    cancel: &CancelToken,
) {
    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n";
    if stream.write_all(headers.as_bytes()).await.is_err() {
        return;
    }
    let mut interval = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            _ = interval.tick() => {
                let (counts, live_s, cps) = {
                    let mut guard = sampler.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.sample_elapsed();
                    (guard.counts_f64(), guard.live_time_secs(), guard.latest_cps())
                };
                let dr = cps * 0.004_f64;
                let payload = serde_json::json!({
                    "M": [{
                        "success": true,
                        "running": true,
                        "Spectrum": counts,
                        "Misc": {
                            "GammaRate": format!("{cps:.1} cps"),
                            "DoseRate": format!("{dr:.3} uSv/h"),
                            "LiveTime": format!("{live_s:.1} s"),
                            "RealTime": format!("{:.1} s", live_s * 1.02_f64),
                            "Battery": "91%",
                            "Temp": "24.2 C"
                        }
                    }]
                });
                let line = format!("data: {payload}\n\n");
                if stream.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        }
    }
}
