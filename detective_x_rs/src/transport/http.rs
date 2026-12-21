//! Async HTTP/HTTPS transport built on [`reqwest`] and [`rustls`] for network-connected
//! ORTEC `Detective-X` instruments (`/remote/v1/...`).
//!
//! Configures `no_proxy` (bypassing environment proxies for local LAN instruments),
//! installs the `aws_lc_rs` [`rustls`] crypto provider idempotently, supports optional
//! `Authorization: Bearer <token>` and opt-in TLS certificate relaxation, and enforces
//! strict idempotency-gated retries:
//! - Transient failures (`429`, `502..=504`, TCP connect/request resets, and timeouts) are
//!   retried up to [`HttpConfig::max_retries`] times ONLY when `retry == RetryPolicy::Idempotent`.
//! - [`RetryPolicy::NonIdempotent`] requests (such as `PUT /remote/v1/remote/acq/{start,stop,clear}`)
//!   are NEVER retried.
//! - Non-transient HTTP responses (including `200`, `404`, `409`, `423`, `500`) are returned
//!   directly as `Ok(HttpResponse { status, body })` for protocol-layer mapping.

use std::time::Duration;

use crate::error::{DetectiveXError, Result};
use crate::transport::{
    BoxFuture, HttpConfig, HttpMethod, HttpResponse, HttpTransport, normalize_base_url,
};
use crate::types::RetryPolicy;

const MAX_RETRY_BACKOFF: Duration = Duration::from_millis(200);
const BASE_RETRY_BACKOFF_MS: u64 = 25;

/// Async HTTP/HTTPS transport for network-connected `Detective-X` instruments, backed by
/// [`reqwest`] and [`rustls`].
#[derive(Clone, Debug)]
pub struct ReqwestHttpTransport {
    base_url: String,
    client: reqwest::Client,
    config: HttpConfig,
}

impl ReqwestHttpTransport {
    fn build_url(&self, path: &str) -> String {
        if path.starts_with('/') {
            format!("{}{path}", self.base_url)
        } else {
            format!("{}/{path}", self.base_url)
        }
    }

    /// Returns the active [`HttpConfig`] used by this transport.
    #[must_use]
    pub const fn config(&self) -> &HttpConfig {
        &self.config
    }

    fn map_reqwest_error(&self, err: &reqwest::Error) -> DetectiveXError {
        if err.is_timeout() {
            return DetectiveXError::Timeout(self.config.timeout);
        }
        let retryable =
            !err.is_builder() && (err.is_connect() || err.is_request() || err.is_body());
        DetectiveXError::Http {
            status: err.status().map(|status| status.as_u16()),
            message: err.to_string(),
            retryable,
        }
    }

    /// Creates a new [`ReqwestHttpTransport`] targeting `address` (normalized via
    /// [`normalize_base_url`]) with the supplied [`HttpConfig`].
    ///
    /// Installs `rustls::crypto::aws_lc_rs::default_provider()` idempotently before building
    /// the underlying [`reqwest::Client`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `address` is empty after trimming, or
    /// [`DetectiveXError::Http`] if [`reqwest::ClientBuilder::build`] fails.
    pub fn new(address: &str, config: HttpConfig) -> Result<Self> {
        let base_url = normalize_base_url(address);
        if base_url.is_empty() {
            return Err(DetectiveXError::invalid_parameter(
                "address",
                "HTTP address must not be empty",
            ));
        }

        // Idempotent process-wide default CryptoProvider installation for rustls 0.23.
        drop(rustls::crypto::aws_lc_rs::default_provider().install_default());

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(config.timeout)
            .danger_accept_invalid_certs(config.accept_invalid_certs)
            .build()
            .map_err(|err| DetectiveXError::Http {
                status: None,
                message: format!("failed to build reqwest HTTP client: {err}"),
                retryable: false,
            })?;

        Ok(Self {
            base_url,
            client,
            config,
        })
    }

    async fn send_once(&self, method: HttpMethod, url: &str) -> Result<HttpResponse> {
        let mut req = match method {
            HttpMethod::Get => self.client.get(url),
            HttpMethod::Put => self.client.put(url),
        };
        if let Some(token) = &self.config.bearer_token {
            req = req.bearer_auth(token);
        }

        let resp = req
            .send()
            .await
            .map_err(|err| self.map_reqwest_error(&err))?;
        let status = resp.status().as_u16();

        if is_transient_http_status(status) {
            let reason = resp
                .status()
                .canonical_reason()
                .unwrap_or("transient HTTP error");
            let body_snippet = resp
                .text()
                .await
                .ok()
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty());
            let message = match body_snippet {
                Some(detail) => format!("{reason}: {detail}"),
                None => reason.to_owned(),
            };
            return Err(DetectiveXError::Http {
                status: Some(status),
                message,
                retryable: true,
            });
        }

        let body = resp
            .bytes()
            .await
            .map_err(|err| self.map_reqwest_error(&err))?
            .to_vec();

        Ok(HttpResponse { body, status })
    }
}

impl HttpTransport for ReqwestHttpTransport {
    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn request<'fut>(
        &'fut self,
        method: HttpMethod,
        path: &'fut str,
        retry: RetryPolicy,
    ) -> BoxFuture<'fut, Result<HttpResponse>> {
        Box::pin(async move {
            let url = self.build_url(path);
            let max_attempts = match retry {
                RetryPolicy::Idempotent => self.config.max_retries.saturating_add(1),
                RetryPolicy::NonIdempotent => 1,
            };

            let mut attempt = 0_usize;
            loop {
                tracing::trace!(
                    method = method.as_str(),
                    url = %url,
                    attempt = attempt.saturating_add(1),
                    max_attempts,
                    retry = ?retry,
                    "sending HTTP request"
                );
                match self.send_once(method, &url).await {
                    Ok(resp) => {
                        tracing::trace!(
                            method = method.as_str(),
                            url = %url,
                            status = resp.status,
                            body_len = resp.body.len(),
                            "received HTTP response"
                        );
                        return Ok(resp);
                    }
                    Err(err) => {
                        let can_retry = retry == RetryPolicy::Idempotent
                            && err.is_retryable()
                            && attempt.saturating_add(1) < max_attempts;
                        if !can_retry {
                            return Err(err);
                        }
                        attempt = attempt.saturating_add(1);
                        let backoff = Duration::from_millis(
                            BASE_RETRY_BACKOFF_MS
                                .saturating_mul(u64::try_from(attempt).unwrap_or(u64::MAX)),
                        )
                        .min(MAX_RETRY_BACKOFF);
                        tracing::debug!(
                            method = method.as_str(),
                            url = %url,
                            next_attempt = attempt.saturating_add(1),
                            max_attempts,
                            backoff_ms = u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
                            error = %err,
                            "retrying transient idempotent HTTP request"
                        );
                        tokio::time::sleep(backoff).await;
                    }
                }
            }
        })
    }
}

/// Returns `true` for HTTP status codes representing transient server/rate-limit errors
/// (`429`, `502`, `503`, `504`).
#[must_use]
const fn is_transient_http_status(status: u16) -> bool {
    matches!(status, 429 | 502..=504)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            let bytes_read = stream.read(&mut chunk).await.expect("read request");
            if bytes_read == 0 {
                break;
            }
            buf.extend_from_slice(chunk.get(..bytes_read).unwrap_or(&chunk));
            if buf.windows(4).any(|win| win == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn write_http_response(
        stream: &mut tokio::net::TcpStream,
        status_line: &str,
        content_type: &str,
        body: &str,
    ) {
        let raw = format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(raw.as_bytes()).await.expect("write reply");
        drop(stream.shutdown().await);
    }

    #[test]
    fn new_rejects_empty_address_and_normalizes_valid_address() {
        assert!(matches!(
            ReqwestHttpTransport::new("   ", HttpConfig::default()),
            Err(DetectiveXError::InvalidParameter {
                name: "address",
                ..
            })
        ));
        let transport =
            ReqwestHttpTransport::new("192.168.1.50:8080/", HttpConfig::default()).unwrap();
        assert_eq!(transport.base_url(), "http://192.168.1.50:8080");
        assert_eq!(transport.config().timeout, Duration::from_secs(5));
    }

    #[tokio::test]
    async fn loopback_get_sends_bearer_header_and_returns_json() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            assert!(req.starts_with("GET /remote/v1/instrumentStatus HTTP/1.1\r\n"));
            assert!(
                req.to_ascii_lowercase()
                    .contains("authorization: bearer dx-secret-42\r\n"),
                "missing Authorization header in request:\n{req}"
            );
            write_http_response(
                &mut sock,
                "200 OK",
                "application/json",
                r#"{"InstrumentStatus":{"Battery":91.0,"CrystalTemperature":85.15}}"#,
            )
            .await;
        });

        let cfg = HttpConfig {
            bearer_token: Some("dx-secret-42".to_owned()),
            ..HttpConfig::default()
        };
        let transport = ReqwestHttpTransport::new(&addr.to_string(), cfg).unwrap();
        let resp = transport
            .request(
                HttpMethod::Get,
                "/remote/v1/instrumentStatus",
                RetryPolicy::Idempotent,
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        assert!(String::from_utf8_lossy(&resp.body).contains("CrystalTemperature"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn loopback_put_passes_through_409_conflict_with_empty_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            assert!(req.starts_with("PUT /remote/v1/remote/acq/start HTTP/1.1\r\n"));
            assert!(
                req.to_ascii_lowercase().contains("content-length: 0\r\n")
                    || !req.to_ascii_lowercase().contains("content-length:"),
                "expected empty PUT body:\n{req}"
            );
            write_http_response(&mut sock, "409 Conflict", "text/plain", "Already acquiring").await;
        });

        let transport =
            ReqwestHttpTransport::new(&addr.to_string(), HttpConfig::default()).unwrap();
        let resp = transport
            .request(
                HttpMethod::Put,
                "/remote/v1/remote/acq/start",
                RetryPolicy::NonIdempotent,
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 409);
        assert_eq!(resp.body, b"Already acquiring");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn loopback_idempotent_get_retries_503_and_succeeds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);

        let server = tokio::spawn(async move {
            for idx in 0_i32..2_i32 {
                let (mut sock, _) = listener.accept().await.unwrap();
                drop(read_http_request(&mut sock).await);
                server_hits.fetch_add(1, Ordering::SeqCst);
                if idx == 0_i32 {
                    write_http_response(&mut sock, "503 Service Unavailable", "text/plain", "busy")
                        .await;
                } else {
                    write_http_response(&mut sock, "200 OK", "application/json", r#"{"ok":true}"#)
                        .await;
                }
            }
        });

        let cfg = HttpConfig {
            max_retries: 2,
            ..HttpConfig::default()
        };
        let transport = ReqwestHttpTransport::new(&addr.to_string(), cfg).unwrap();
        let resp = transport
            .request(
                HttpMethod::Get,
                "/remote/v1/calibration",
                RetryPolicy::Idempotent,
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, br#"{"ok":true}"#);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn loopback_non_idempotent_put_never_retries_503() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            drop(read_http_request(&mut sock).await);
            server_hits.fetch_add(1, Ordering::SeqCst);
            write_http_response(&mut sock, "503 Service Unavailable", "text/plain", "busy").await;
        });

        let cfg = HttpConfig {
            max_retries: 3,
            ..HttpConfig::default()
        };
        let transport = ReqwestHttpTransport::new(&addr.to_string(), cfg).unwrap();
        let err = transport
            .request(
                HttpMethod::Put,
                "/remote/v1/remote/acq/clear",
                RetryPolicy::NonIdempotent,
            )
            .await
            .unwrap_err();

        assert!(
            matches!(
                err,
                DetectiveXError::Http {
                    status: Some(503),
                    retryable: true,
                    ..
                }
            ),
            "expected retryable HTTP 503 error, got {err:?}"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn loopback_timeout_maps_to_error_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (_sock, _) = listener.accept().await.unwrap();
            // Hold the TCP connection open indefinitely until aborted by the test.
            std::future::pending::<()>().await;
        });

        let cfg = HttpConfig {
            timeout: Duration::from_millis(100),
            max_retries: 0,
            ..HttpConfig::default()
        };
        let transport = ReqwestHttpTransport::new(&addr.to_string(), cfg).unwrap();
        let err = transport
            .request(
                HttpMethod::Get,
                "/remote/v1/instrumentStatus",
                RetryPolicy::Idempotent,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DetectiveXError::Timeout(dur) if dur == Duration::from_millis(100)));
        server.abort();
    }

    #[tokio::test]
    async fn loopback_get_429_exhausts_retries_and_404_passes_through_without_retry() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);

        let server = tokio::spawn(async move {
            // 2 requests for 429 (1 initial + 1 retry), then 1 request for 404.
            for idx in 0_i32..3_i32 {
                let (mut sock, _) = listener.accept().await.unwrap();
                drop(read_http_request(&mut sock).await);
                server_hits.fetch_add(1, Ordering::SeqCst);
                if idx < 2_i32 {
                    write_http_response(
                        &mut sock,
                        "429 Too Many Requests",
                        "text/plain",
                        "slow down",
                    )
                    .await;
                } else {
                    write_http_response(&mut sock, "404 Not Found", "text/plain", "missing").await;
                }
            }
        });

        let cfg = HttpConfig {
            max_retries: 1,
            ..HttpConfig::default()
        };
        let transport = ReqwestHttpTransport::new(&addr.to_string(), cfg).unwrap();

        let err = transport
            .request(
                HttpMethod::Get,
                "/remote/v1/measurement/spectrum",
                RetryPolicy::Idempotent,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            DetectiveXError::Http {
                status: Some(429),
                retryable: true,
                ..
            }
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        let not_found = transport
            .request(
                HttpMethod::Get,
                "/remote/v1/calibration",
                RetryPolicy::Idempotent,
            )
            .await
            .unwrap();
        assert_eq!(not_found.status, 404);
        assert_eq!(not_found.body, b"missing");
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        server.await.unwrap();
    }
}
