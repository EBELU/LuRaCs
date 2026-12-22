//! Async TCP transport link for network-connected spectrometers (e.g. `identiFINDER`, Detective X).

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::Mutex;

use super::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Asynchronous TCP [`DeviceLink`] with split read/write halves and configurable reconnection.
pub struct TcpLink {
    close_token: CancelToken,
    closed: AtomicBool,
    generation: AtomicU64,
    host: String,
    name: String,
    policy: ReconnectPolicy,
    port: u16,
    reader: Arc<Mutex<Option<OwnedReadHalf>>>,
    status: RwLock<LinkStatus>,
    write_timeout: Duration,
    writer: Arc<Mutex<Option<OwnedWriteHalf>>>,
}

impl TcpLink {
    async fn close_halves_for_reconnect(&self) -> Result<u64, LinkError> {
        let mut reader_guard = self.reader.lock().await;
        let mut writer_guard = self.writer.lock().await;
        if self.closed.load(Ordering::Acquire) || self.close_token.is_cancelled() {
            drop(writer_guard);
            drop(reader_guard);
            self.set_status(LinkStatus::Disconnected);
            return Err(LinkError::Disconnected("TCP link closed".into()));
        }
        *reader_guard = None;
        *writer_guard = None;
        let cur_gen = self.generation.load(Ordering::Acquire);
        drop(writer_guard);
        drop(reader_guard);
        Ok(cur_gen)
    }

    /// Connects to a spectrometer over TCP using [`ReconnectPolicy::never`].
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Timeout`] if the 3-second connect deadline expires, or
    /// [`LinkError::Disconnected`] if the TCP connection is refused or unreachable.
    pub async fn connect<S: Into<String>>(host: S, port: u16) -> Result<Self, LinkError> {
        Self::connect_with_policy(host, port, ReconnectPolicy::never()).await
    }

    /// Connects to a spectrometer over TCP with an explicit [`ReconnectPolicy`].
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Timeout`] if the 3-second connect deadline expires, or
    /// [`LinkError::Disconnected`] if the TCP connection fails.
    pub async fn connect_with_policy<S: Into<String>>(
        host: S,
        port: u16,
        policy: ReconnectPolicy,
    ) -> Result<Self, LinkError> {
        let host_str = host.into();
        let addr = format_socket_addr(&host_str, port);
        let name = format!("NET:{addr}");

        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
            .await
            .map_err(|_elapsed| LinkError::Timeout(CONNECT_TIMEOUT))?
            .map_err(|err| {
                LinkError::Disconnected(format!("TCP connect to {addr} failed: {err}"))
            })?;
        let (rx, tx) = stream.into_split();
        tracing::info!(addr = %addr, "Connected TCP link");

        Ok(Self {
            close_token: CancelToken::new(),
            closed: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            host: host_str,
            name,
            policy,
            port,
            reader: Arc::new(Mutex::new(Some(rx))),
            status: RwLock::new(LinkStatus::Connected),
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            writer: Arc::new(Mutex::new(Some(tx))),
        })
    }

    async fn install_reconnected_stream(
        &self,
        stream: TcpStream,
        start_gen: u64,
        addr: &str,
        attempt: u32,
    ) -> Result<(), LinkError> {
        let (rx, tx) = stream.into_split();
        // INVARIANT: Lock `reader` before `writer` (matching `close()`) so
        // halves are swapped atomically and never split across sockets.
        let mut reader_guard = self.reader.lock().await;
        let mut writer_guard = self.writer.lock().await;
        if self.closed.load(Ordering::Acquire) || self.close_token.is_cancelled() {
            drop(writer_guard);
            drop(reader_guard);
            self.set_status(LinkStatus::Disconnected);
            return Err(LinkError::Disconnected("TCP link closed".into()));
        }
        if self.generation.load(Ordering::Acquire) != start_gen {
            drop(writer_guard);
            drop(reader_guard);
            return Err(LinkError::Disconnected(
                "TCP reconnect superseded by concurrent state change".into(),
            ));
        }
        *reader_guard = Some(rx);
        *writer_guard = Some(tx);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.set_status(LinkStatus::Connected);
        drop(writer_guard);
        drop(reader_guard);
        tracing::info!(addr = %addr, attempt, "Reconnected TCP link");
        Ok(())
    }

    fn set_status(&self, new_status: LinkStatus) {
        let mut guard = self.status.write().unwrap_or_else(|err| {
            tracing::error!(name = %self.name, "TCP status lock poisoned, recovering");
            err.into_inner()
        });
        *guard = new_status;
    }

    /// Overrides the per-[`DeviceLink::send`] write timeout (default `5 s`).
    #[must_use]
    pub const fn with_write_timeout(mut self, timeout: Duration) -> Self {
        self.write_timeout = timeout;
        self
    }
}

impl fmt::Debug for TcpLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpLink")
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("status", &self.status())
            .field("closed", &self.closed.load(Ordering::Acquire))
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DeviceLink for TcpLink {
    fn address_name(&self) -> &str {
        &self.name
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.closed.store(true, Ordering::Release);
        self.close_token.cancel();
        // INVARIANT: Always lock `reader` before `writer` (matching `reconnect()`) to prevent
        // AB-BA deadlocks and keep both socket halves atomically paired.
        let mut reader_guard = self.reader.lock().await;
        let mut writer_guard = self.writer.lock().await;
        *reader_guard = None;
        *writer_guard = None;
        self.generation.fetch_add(1, Ordering::AcqRel);
        drop(writer_guard);
        drop(reader_guard);
        self.set_status(LinkStatus::Disconnected);
        tracing::debug!(name = %self.name, "Closed TCP link");
        Ok(())
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        let addr = format_socket_addr(&self.host, self.port);
        let start_time = Instant::now();
        // Close any previous socket halves up front (in canonical `reader` -> `writer` lock order)
        // so single-client embedded TCP servers receive FIN before we dial a replacement socket.
        let start_gen = self.close_halves_for_reconnect().await?;
        let mut attempt = 0;

        loop {
            if self.closed.load(Ordering::Acquire) || self.close_token.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("TCP link closed".into()));
            }
            if self.generation.load(Ordering::Acquire) != start_gen {
                return Err(LinkError::Disconnected(
                    "TCP reconnect superseded by concurrent state change".into(),
                ));
            }
            if cancel.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("TCP reconnect cancelled".into()));
            }

            let elapsed = start_time.elapsed();
            let Some(delay) = self.policy.next_attempt(attempt, elapsed) else {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected(format!(
                    "TCP reconnect exhausted policy limits after {attempt} attempts ({elapsed:?})"
                )));
            };

            self.set_status(LinkStatus::Reconnecting {
                attempt,
                next_retry: delay,
            });
            tracing::debug!(
                addr = %addr,
                attempt,
                delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                "Waiting before TCP reconnect attempt"
            );

            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("TCP reconnect cancelled".into()));
                }
                () = self.close_token.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("TCP link closed".into()));
                }
                () = tokio::time::sleep(delay) => {}
            }

            let connect_res = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("TCP reconnect cancelled".into()));
                }
                () = self.close_token.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("TCP link closed".into()));
                }
                res = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr)) => res,
            };

            match connect_res {
                Ok(Ok(stream)) => {
                    return self
                        .install_reconnected_stream(stream, start_gen, &addr, attempt)
                        .await;
                }
                Ok(Err(err)) => {
                    tracing::debug!(addr = %addr, attempt, error = %err, "TCP reconnect attempt failed");
                    attempt = attempt.saturating_add(1);
                }
                Err(_) => {
                    tracing::debug!(addr = %addr, attempt, "TCP reconnect attempt timed out");
                    attempt = attempt.saturating_add(1);
                }
            }
        }
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError> {
        let mut guard = self.reader.lock().await;
        let stream = guard
            .as_mut()
            .ok_or_else(|| LinkError::Disconnected("TCP socket not open".into()))?;

        let mut buf = vec![0_u8; 4096];
        let read_res = tokio::time::timeout(timeout, stream.read(&mut buf)).await;
        drop(guard);

        let n = match read_res {
            Ok(Ok(n)) => n,
            Ok(Err(err)) => {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected(format!("TCP read failed: {err}")));
            }
            Err(_) => return Err(LinkError::Timeout(timeout)),
        };

        if n == 0 {
            self.set_status(LinkStatus::Disconnected);
            return Err(LinkError::Disconnected(
                "TCP connection closed by peer".into(),
            ));
        }

        buf.truncate(n);
        Ok(buf)
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        let gen_before = self.generation.load(Ordering::Acquire);
        let mut guard = self.writer.lock().await;
        let stream = guard
            .as_mut()
            .ok_or_else(|| LinkError::Disconnected("TCP socket not open".into()))?;

        let mut timed_out = false;
        let res = match tokio::time::timeout(self.write_timeout, stream.write_all(data)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => {
                self.set_status(LinkStatus::Disconnected);
                Err(LinkError::Disconnected(format!("TCP write failed: {err}")))
            }
            Err(_) => {
                // INVARIANT: Drop both socket halves on write timeout because `write_all` may have
                // transmitted a partial frame; keeping the reader open would hold the underlying
                // OS socket open and allow reads from a half-torn connection.
                *guard = None;
                timed_out = true;
                self.set_status(LinkStatus::Disconnected);
                Err(LinkError::Timeout(self.write_timeout))
            }
        };
        drop(guard);
        if timed_out {
            // Lock in canonical `reader` -> `writer` order to close the paired reader half safely.
            let mut reader_guard = self.reader.lock().await;
            let mut writer_guard = self.writer.lock().await;
            if self.generation.load(Ordering::Acquire) == gen_before {
                *reader_guard = None;
                *writer_guard = None;
            }
            drop(writer_guard);
            drop(reader_guard);
        }
        res
    }

    fn status(&self) -> LinkStatus {
        self.status
            .read()
            .unwrap_or_else(|err| {
                tracing::error!(name = %self.name, "TCP status lock poisoned, recovering");
                err.into_inner()
            })
            .clone()
    }
}

fn format_socket_addr(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn tcp_link_reconnect_respects_policy_and_cancel_and_send_has_timeout() {
        // 1. Reconnect observes CancelToken during a long backoff delay.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accept_task = tokio::spawn(async move {
            let (_s, _) = listener.accept().await.unwrap();
            drop(listener);
        });

        let link = TcpLink::connect_with_policy(
            "127.0.0.1",
            port,
            ReconnectPolicy::constant(Duration::from_secs(30)).with_max_attempts(3),
        )
        .await
        .unwrap();
        accept_task.await.unwrap();

        let cancel = CancelToken::new();
        let cancel_clone = cancel.clone();
        let started = Instant::now();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            cancel_clone.cancel();
        });
        let res = tokio::time::timeout(Duration::from_millis(300), link.reconnect(&cancel))
            .await
            .expect("TCP reconnect should abort promptly on cancel");
        assert!(matches!(res, Err(LinkError::Disconnected(_))));
        assert!(
            started.elapsed() >= Duration::from_millis(20),
            "reconnect should have waited on policy backoff until cancelled"
        );

        // 2. Policy limits are enforced when retries fail.
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let accept_task2 = tokio::spawn(async move {
            let (_s, _) = listener2.accept().await.unwrap();
            drop(listener2);
        });
        let retry_link = TcpLink::connect_with_policy(
            "127.0.0.1",
            port2,
            ReconnectPolicy::constant(Duration::from_millis(5)).with_max_attempts(2),
        )
        .await
        .unwrap();
        accept_task2.await.unwrap();
        let exhausted = retry_link.reconnect(&CancelToken::new()).await.unwrap_err();
        assert!(matches!(exhausted, LinkError::Disconnected(_)));

        // 3. send() enforces write_timeout when the peer stops reading and buffers fill.
        let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stall_port = stall_listener.local_addr().unwrap().port();
        let stall_server = tokio::spawn(async move {
            // Accept and intentionally never read so the kernel send buffer fills up.
            let (_sock, _) = stall_listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_millis(400)).await;
        });

        let timeout_link = TcpLink::connect("127.0.0.1", stall_port)
            .await
            .unwrap()
            .with_write_timeout(Duration::from_millis(40));

        // 16 MiB exceeds loopback TCP send+recv buffers, triggering write timeout.
        let big_payload = vec![0xAB_u8; 16 * 1024 * 1024];
        let write_err = timeout_link.send(&big_payload).await.unwrap_err();
        assert!(
            matches!(write_err, LinkError::Timeout(_)),
            "expected Timeout on stalled TCP write, got {write_err:?}"
        );
        assert_eq!(timeout_link.status(), LinkStatus::Disconnected);
        assert!(
            matches!(
                timeout_link.recv(Duration::from_millis(20)).await,
                Err(LinkError::Disconnected(_))
            ),
            "recv() after write_timeout must immediately report Disconnected instead of reading from half-closed socket"
        );

        stall_server.await.unwrap();
    }

    #[tokio::test]
    async fn tcp_link_reconnect_closes_previous_socket_before_dialing() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let first_closed_before_second = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&first_closed_before_second);

        let server = tokio::spawn(async move {
            let (mut sock1, _) = listener.accept().await.unwrap();
            let mut buf = [0_u8; 8];
            // Single-client embedded server: refuses to accept sock2 until sock1 closes (EOF).
            let n = tokio::time::timeout(Duration::from_millis(300), sock1.read(&mut buf))
                .await
                .expect("old TCP socket was kept open during reconnect()")
                .unwrap();
            assert_eq!(n, 0);
            flag.store(true, Ordering::SeqCst);
            let (_sock2, _) = listener.accept().await.unwrap();
        });

        let link = TcpLink::connect_with_policy(
            "127.0.0.1",
            port,
            ReconnectPolicy::constant(Duration::from_millis(20)).with_max_attempts(3),
        )
        .await
        .unwrap();

        link.reconnect(&CancelToken::new()).await.unwrap();
        assert!(first_closed_before_second.load(Ordering::SeqCst));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn tcp_link_connect_and_reconnect_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let err = TcpLink::connect("127.0.0.1", port).await.err().unwrap();
        assert!(matches!(err, LinkError::Disconnected(_)));

        // Also exercise reconnect failure when server is gone
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let accept_task = tokio::spawn(async move {
            let (_s, _) = listener2.accept().await.unwrap();
            drop(listener2);
        });
        let link = TcpLink::connect("127.0.0.1", port2).await.unwrap();
        assert!(!link.reconnect_policy().is_reconnectable());
        accept_task.await.unwrap();
        let reconn_err = link.reconnect(&CancelToken::new()).await.unwrap_err();
        assert!(matches!(reconn_err, LinkError::Disconnected(_)));
    }

    #[tokio::test]
    async fn tcp_link_connect_send_recv_reconnect_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock1, _) = listener.accept().await.unwrap();
            let mut buf = [0_u8; 16];
            let n = sock1.read(&mut buf).await.unwrap();
            assert_eq!(buf.get(..n), Some(b"ping".as_slice()));
            sock1.write_all(b"pong").await.unwrap();
            drop(sock1);

            // Second connection for reconnect()
            let (mut sock2, _) = listener.accept().await.unwrap();
            sock2.write_all(b"again").await.unwrap();
            // Keep open briefly so timeout can be tested, then drop for EOF
            tokio::time::sleep(Duration::from_millis(80)).await;
            drop(sock2);
        });

        let link = TcpLink::connect_with_policy(
            "127.0.0.1",
            port,
            ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(2),
        )
        .await
        .unwrap();
        assert_eq!(link.address_name(), format!("NET:127.0.0.1:{port}"));
        assert_eq!(link.status(), LinkStatus::Connected);
        assert!(link.reconnect_policy().is_reconnectable());

        link.send(b"ping").await.unwrap();
        let reply = link.recv(Duration::from_secs(1)).await.unwrap();
        assert_eq!(reply, b"pong");

        // Reconnect and read from second socket
        link.reconnect(&CancelToken::new()).await.unwrap();
        let reply2 = link.recv(Duration::from_secs(1)).await.unwrap();
        assert_eq!(reply2, b"again");

        // Timeout before peer closes
        let err_to = link.recv(Duration::from_millis(10)).await.unwrap_err();
        assert!(matches!(err_to, LinkError::Timeout(_)));

        // Wait for peer drop -> EOF -> Disconnected
        tokio::time::sleep(Duration::from_millis(90)).await;
        let err_eof = link.recv(Duration::from_secs(1)).await.unwrap_err();
        assert!(matches!(err_eof, LinkError::Disconnected(_)));

        // Close clears stream; subsequent send/recv/reconnect return Disconnected
        link.close().await.unwrap();
        assert!(matches!(
            link.send(b"x").await.unwrap_err(),
            LinkError::Disconnected(_)
        ));
        assert!(matches!(
            link.recv(Duration::from_millis(50)).await.unwrap_err(),
            LinkError::Disconnected(_)
        ));
        assert!(matches!(
            link.reconnect(&CancelToken::new()).await.unwrap_err(),
            LinkError::Disconnected(_)
        ));

        server.await.unwrap();
    }
}
