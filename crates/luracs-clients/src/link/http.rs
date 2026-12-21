//! Shared `reqwest`-backed HTTP transport link and base-URL normalization helper.
//!
//! Used by HTTP-based instruments (such as FLIR `identiFINDER` R400 and ORTEC Detective X)
//! to integrate with [`DeviceRunner`](crate::runner::DeviceRunner) reconnection and teardown.

use std::fmt;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use super::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::driver::DeviceError;
use crate::runner::CancelToken;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// [`DeviceLink`] adapter for `reqwest`-backed network instruments supervised by [`DeviceRunner`](crate::runner::DeviceRunner).
pub struct HttpLink {
    name: String,
    base_url: String,
    probe_url: String,
    client: reqwest::Client,
    status: RwLock<LinkStatus>,
    closed: AtomicBool,
    close_token: CancelToken,
    policy: ReconnectPolicy,
}

impl fmt::Debug for HttpLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpLink")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("probe_url", &self.probe_url)
            .field("status", &self.status())
            .field("closed", &self.closed.load(Ordering::Acquire))
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

/// Normalizes a user-supplied address (e.g. `"192.168.1.10"`, `"localhost:8000"`,
/// or `"http://192.168.1.10:8080"`) into an `http(s)://...` base URL without a trailing slash.
#[must_use]
pub fn normalize_base_url(address: &str) -> String {
    let trimmed = address.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

impl HttpLink {
    /// Returns the base URL configured on this HTTP link.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Returns the underlying `reqwest::Client` shared by HTTP drivers.
    #[must_use]
    pub const fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Cancellation token tripped when [`DeviceLink::close`] is called.
    #[must_use]
    pub(crate) const fn close_token(&self) -> &CancelToken {
        &self.close_token
    }

    fn map_probe_error(url: &str, err: &reqwest::Error) -> LinkError {
        if err.is_timeout() {
            LinkError::Timeout(DEFAULT_TIMEOUT)
        } else if err.is_connect() {
            LinkError::Disconnected(format!("HTTP probe to {url} failed: {err}"))
        } else if let Some(status) = err.status() {
            if matches!(status.as_u16(), 429 | 500..=504) {
                LinkError::Transient(format!("HTTP probe to {url} returned {status}"))
            } else {
                LinkError::Fatal(format!("HTTP probe to {url} returned {status}"))
            }
        } else {
            LinkError::Transient(format!("HTTP probe to {url} failed: {err}"))
        }
    }

    /// Constructs an [`HttpLink`] with [`ReconnectPolicy::network_default`] and the root probe path.
    ///
    /// # Panics
    ///
    /// Panics if building the default `reqwest::Client` fails.
    #[must_use]
    pub fn new(base_url: &str) -> Self {
        Self::new_with_probe(base_url, "", ReconnectPolicy::network_default())
            .expect("failed to build default reqwest HTTP client")
    }

    /// Constructs an [`HttpLink`] with an explicit health probe path and [`ReconnectPolicy`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if building the `reqwest::Client` fails.
    pub fn new_with_probe(
        base_url: &str,
        probe_path: &str,
        policy: ReconnectPolicy,
    ) -> Result<Self, DeviceError> {
        drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
        let trimmed = base_url.trim_end_matches('/').to_string();
        let normalized_probe = if probe_path.is_empty() || probe_path.starts_with('/') {
            probe_path.to_string()
        } else {
            format!("/{probe_path}")
        };
        let probe_url = format!("{trimmed}{normalized_probe}");
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(DEFAULT_TIMEOUT)
            .build()
            .map_err(|e| {
                DeviceError::Link(LinkError::Fatal(format!(
                    "failed to build HTTP client: {e}"
                )))
            })?;
        Ok(Self {
            name: format!("NET:{trimmed}"),
            base_url: trimmed,
            probe_url,
            client,
            status: RwLock::new(LinkStatus::Connected),
            closed: AtomicBool::new(false),
            close_token: CancelToken::new(),
            policy,
        })
    }

    /// Returns the full health probe URL used during [`DeviceLink::reconnect`].
    #[must_use]
    pub fn probe_url(&self) -> &str {
        &self.probe_url
    }

    fn set_status(&self, new_status: LinkStatus) {
        let mut guard = self.status.write().unwrap_or_else(|e| {
            tracing::error!(name = %self.name, "HTTP link status lock poisoned, recovering");
            e.into_inner()
        });
        *guard = new_status;
    }
}

#[async_trait]
impl DeviceLink for HttpLink {
    fn address_name(&self) -> &str {
        &self.name
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.closed.store(true, Ordering::Release);
        self.close_token.cancel();
        self.set_status(LinkStatus::Disconnected);
        tracing::debug!(name = %self.name, "Closed HTTP link");
        Ok(())
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        let start_time = Instant::now();
        let mut attempt = 0;

        loop {
            if self.closed.load(Ordering::Acquire) || self.close_token.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("HTTP link closed".into()));
            }
            if cancel.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("HTTP reconnect cancelled".into()));
            }

            let elapsed = start_time.elapsed();
            let Some(delay) = self.policy.next_attempt(attempt, elapsed) else {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected(format!(
                    "HTTP reconnect exhausted policy limits after {attempt} attempts ({elapsed:?})"
                )));
            };

            self.set_status(LinkStatus::Reconnecting {
                attempt,
                next_retry: delay,
            });
            tracing::debug!(
                url = %self.probe_url,
                attempt,
                delay_ms = delay.as_millis() as u64,
                "Waiting before HTTP reconnect probe"
            );

            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("HTTP reconnect cancelled".into()));
                }
                () = self.close_token.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("HTTP link closed".into()));
                }
                () = tokio::time::sleep(delay) => {}
            }

            let probe_res = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("HTTP reconnect cancelled".into()));
                }
                () = self.close_token.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("HTTP link closed".into()));
                }
                res = self.client.get(&self.probe_url).send() => res,
            };

            match probe_res.and_then(reqwest::Response::error_for_status) {
                Ok(_) => {
                    if self.closed.load(Ordering::Acquire) || self.close_token.is_cancelled() {
                        self.set_status(LinkStatus::Disconnected);
                        return Err(LinkError::Disconnected("HTTP link closed".into()));
                    }
                    self.set_status(LinkStatus::Connected);
                    tracing::info!(url = %self.probe_url, attempt, "Reconnected HTTP link");
                    return Ok(());
                }
                Err(e) => {
                    let link_err = Self::map_probe_error(&self.probe_url, &e);
                    if link_err.is_recoverable() {
                        tracing::debug!(
                            url = %self.probe_url,
                            attempt,
                            error = %link_err,
                            "HTTP reconnect probe failed with recoverable error"
                        );
                        attempt += 1;
                        continue;
                    }
                    self.set_status(LinkStatus::Failed(link_err.to_string()));
                    return Err(link_err);
                }
            }
        }
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
        if !self.closed.load(Ordering::Acquire) && self.status() == LinkStatus::Connected {
            Ok(Vec::new())
        } else {
            Err(LinkError::Disconnected("HTTP link closed".into()))
        }
    }

    async fn send(&self, _data: &[u8]) -> Result<(), LinkError> {
        if !self.closed.load(Ordering::Acquire) && self.status() == LinkStatus::Connected {
            Ok(())
        } else {
            Err(LinkError::Disconnected("HTTP link closed".into()))
        }
    }

    fn status(&self) -> LinkStatus {
        self.status
            .read()
            .unwrap_or_else(|e| {
                tracing::error!(name = %self.name, "HTTP link status lock poisoned, recovering");
                e.into_inner()
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn spawn_mock_http_server(responses: Vec<(&'static str, String)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let queue = Arc::new(Mutex::new(VecDeque::from(responses)));

        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let queue = Arc::clone(&queue);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    if let Ok(n) = socket.read(&mut buf).await
                        && n > 0
                    {
                        let (status, body) = queue
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or(("404 Not Found", String::new()));

                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        drop(socket.write_all(resp.as_bytes()).await);
                    }
                });
            }
        });

        format!("http://{addr}")
    }

    #[test]
    fn test_normalize_base_url() {
        assert_eq!(normalize_base_url("192.168.1.50"), "http://192.168.1.50");
        assert_eq!(
            normalize_base_url("localhost:8000/"),
            "http://localhost:8000"
        );
        assert_eq!(
            normalize_base_url("http://10.0.0.42:8080/"),
            "http://10.0.0.42:8080"
        );
        assert_eq!(
            normalize_base_url("  https://example.org/api///  "),
            "https://example.org/api"
        );
    }

    #[tokio::test]
    async fn test_http_link_basic_lifecycle_and_probe_path() {
        let base_url = spawn_mock_http_server(vec![("200 OK", "ok".to_string())]).await;

        let link = HttpLink::new(&base_url);
        assert_eq!(link.address_name(), format!("NET:{base_url}"));
        assert_eq!(link.base_url(), base_url);
        assert_eq!(link.probe_url(), base_url);
        assert_eq!(link.status(), LinkStatus::Connected);
        assert!(link.reconnect_policy().is_reconnectable());
        assert!(link.send(b"x").await.is_ok());
        assert!(link.recv(Duration::from_millis(10)).await.is_ok());

        let probe_link = HttpLink::new_with_probe(
            &base_url,
            "health",
            ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(3),
        )
        .unwrap();
        assert_eq!(probe_link.probe_url(), format!("{base_url}/health"));
        assert!(probe_link.reconnect(&CancelToken::new()).await.is_ok());

        assert!(link.close().await.is_ok());
        assert_eq!(link.status(), LinkStatus::Disconnected);
        assert!(matches!(link.send(b"x").await, Err(LinkError::Disconnected(_))));
        assert!(matches!(
            link.recv(Duration::from_millis(10)).await,
            Err(LinkError::Disconnected(_))
        ));
    }

    #[tokio::test]
    async fn test_http_link_probe_retries_503_and_respects_cancel() {
        let base_url = spawn_mock_http_server(vec![
            ("503 Service Unavailable", String::new()),
            ("502 Bad Gateway", String::new()),
            ("200 OK", "ok".to_string()),
        ])
        .await;

        let link = HttpLink::new_with_probe(
            &base_url,
            "/remote/v1/instrumentStatus",
            ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(5),
        )
        .unwrap();
        link.reconnect(&CancelToken::new())
            .await
            .expect("502/503 should be retried as transient");
        assert_eq!(link.status(), LinkStatus::Connected);

        // 404 is treated as Fatal and not retried.
        let srv_404 = spawn_mock_http_server(vec![("404 Not Found", String::new())]).await;
        let link_404 = HttpLink::new_with_probe(
            &srv_404,
            "/missing",
            ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(5),
        )
        .unwrap();
        let err = link_404.reconnect(&CancelToken::new()).await.unwrap_err();
        assert!(matches!(err, LinkError::Fatal(_)));
        assert!(matches!(link_404.status(), LinkStatus::Failed(_)));

        // Cancel aborts long backoff promptly.
        let cancel_link = HttpLink::new_with_probe(
            &srv_404,
            "/health",
            ReconnectPolicy::constant(Duration::from_secs(30)).with_max_attempts(3),
        )
        .unwrap();
        let cancel = CancelToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel_clone.cancel();
        });
        let res = tokio::time::timeout(Duration::from_millis(250), cancel_link.reconnect(&cancel))
            .await
            .expect("HTTP reconnect should abort promptly on cancel");
        assert!(matches!(res, Err(LinkError::Disconnected(_))));
    }

    mod prop_tests {
        use super::normalize_base_url;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_normalize_base_url_never_panics(s in ".*") {
                let normalized = normalize_base_url(&s);
                prop_assert!(
                    normalized.starts_with("http://") || normalized.starts_with("https://")
                );
            }
        }
    }
}
