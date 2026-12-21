//! Async TCP `MMCmd` transport (port `41598`) and UDP broadcast discovery (port `25122`) for
//! ORTEC `digiBASE-E`.
//!
//! Implements the Ethernet `MMCmd` framing and reconnect rules:
//! - UDP discovery sends `"DIGIBASE\0"` (9 bytes including NUL) to port `25122` and parses
//!   104-byte (`0x68`) responses (`name[10..26]`, `mac[26..32]`).
//! - TCP `MMCmd` sends a 6-byte big-endian header `[cmd_id_be, payload_len_be, rx_len_be]`
//!   followed by `payload`, then reads **exactly** `expected_rx_len` bytes.
//! - Auto-reconnect & retry is strictly gated on [`RetryPolicy::Idempotent`];
//!   [`RetryPolicy::NonIdempotent`] commands never re-transmit after sending bytes.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::Instant;

pub use crate::ethernet::protocol::{MMCMD_HEADER_LEN, encode_mm_cmd_header};
pub use crate::transport::parse_discovery_reply;

use crate::error::{DigiBaseError, Result};
use crate::transport::{
    BoxFuture, DEFAULT_TCP_PORT, DEFAULT_UDP_DISCOVERY_PORT, DISCOVERY_PROBE, DISCOVERY_REPLY_LEN,
    DiscoveredDevice, EthernetConfig, EthernetTransport,
};
use crate::types::RetryPolicy;

/// Async TCP `MMCmd` transport for Ethernet `digiBASE-E` (default port `41598`).
#[derive(Debug)]
pub struct TcpEthernetTransport {
    addr: SocketAddr,
    config: EthernetConfig,
    stream: Option<TcpStream>,
}

impl TcpEthernetTransport {
    /// Returns the target socket address of this transport.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the active [`EthernetConfig`].
    #[must_use]
    pub const fn config(&self) -> &EthernetConfig {
        &self.config
    }

    /// Connects to a `digiBASE-E` TCP endpoint non-destructively (sends zero bytes on connect).
    ///
    /// Configures `TCP_NODELAY = true` and bounds the connection handshake with
    /// `config.connect_timeout`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Timeout`] if the connect timeout expires, or [`DigiBaseError::Io`] on socket
    /// failure.
    pub async fn connect(addr: SocketAddr, config: EthernetConfig) -> Result<Self> {
        let stream = Self::open_stream(addr, config.connect_timeout).await?;
        Ok(Self {
            addr,
            config,
            stream: Some(stream),
        })
    }

    /// Returns `true` if a live TCP stream is currently open.
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.stream.is_some()
    }

    async fn open_stream(addr: SocketAddr, connect_timeout: Duration) -> Result<TcpStream> {
        tracing::debug!(peer = %addr, timeout = ?connect_timeout, "connecting to digiBASE-E TCP");
        let stream = match tokio::time::timeout(connect_timeout, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(err)) => return Err(DigiBaseError::Io(err)),
            Err(_elapsed) => return Err(DigiBaseError::Timeout(connect_timeout)),
        };
        stream.set_nodelay(true)?;
        Ok(stream)
    }
}

impl EthernetTransport for TcpEthernetTransport {
    fn mm_cmd<'fut>(
        &'fut mut self,
        cmd_id: u16,
        payload: &'fut [u8],
        expected_rx_len: usize,
        retry: RetryPolicy,
        timeout_override: Option<Duration>,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        Box::pin(async move {
            let header = encode_mm_cmd_header(cmd_id, payload.len(), expected_rx_len)?;
            let mut frame = Vec::with_capacity(MMCMD_HEADER_LEN.saturating_add(payload.len()));
            frame.extend_from_slice(&header);
            frame.extend_from_slice(payload);

            let peer = self.addr;
            let io_timeout = timeout_override.unwrap_or(self.config.io_timeout);
            let mut attempt = 0_usize;

            loop {
                // Take ownership of the stream before awaiting any I/O so an error, timeout, or
                // external future cancellation drops the tainted socket automatically.
                let mut stream = match self.stream.take() {
                    Some(stream) => stream,
                    None => Self::open_stream(peer, self.config.connect_timeout).await?,
                };
                tracing::trace!(
                    %peer,
                    cmd_id = format_args!("0x{cmd_id:04X}"),
                    tx_payload_len = payload.len(),
                    expected_rx_len,
                    retry = ?retry,
                    attempt,
                    timeout = ?io_timeout,
                    "sending MMCmd frame"
                );

                let mut rx = vec![0_u8; expected_rx_len];
                let exchange_res = tokio::time::timeout(io_timeout, async {
                    stream.write_all(&frame).await?;
                    if expected_rx_len > 0 {
                        stream.read_exact(&mut rx).await?;
                    }
                    Ok::<(), std::io::Error>(())
                })
                .await;

                match exchange_res {
                    Ok(Ok(())) => {
                        self.stream = Some(stream);
                        tracing::trace!(
                            %peer,
                            cmd_id = format_args!("0x{cmd_id:04X}"),
                            rx_len = rx.len(),
                            "MMCmd exchange completed"
                        );
                        return Ok(rx);
                    }
                    Ok(Err(io_err)) => {
                        drop(stream);
                        let err = DigiBaseError::Io(io_err);
                        if retry == RetryPolicy::Idempotent && attempt < self.config.max_retries {
                            tracing::warn!(
                                %peer,
                                cmd_id = format_args!("0x{cmd_id:04X}"),
                                attempt,
                                max_retries = self.config.max_retries,
                                error = %err,
                                "idempotent MMCmd I/O failed; reconnecting and retrying"
                            );
                            attempt = attempt.saturating_add(1);
                            continue;
                        }
                        return Err(err);
                    }
                    Err(_elapsed) => {
                        drop(stream);
                        let err = DigiBaseError::Timeout(io_timeout);
                        if retry == RetryPolicy::Idempotent && attempt < self.config.max_retries {
                            tracing::warn!(
                                %peer,
                                cmd_id = format_args!("0x{cmd_id:04X}"),
                                attempt,
                                max_retries = self.config.max_retries,
                                timeout = ?io_timeout,
                                "idempotent MMCmd timed out; reconnecting and retrying"
                            );
                            attempt = attempt.saturating_add(1);
                            continue;
                        }
                        return Err(err);
                    }
                }
            }
        })
    }

    fn peer_description(&self) -> String {
        self.addr.to_string()
    }
}

/// Broadcasts a `digiBASE-E` UDP discovery probe (`"DIGIBASE\0"`) on port `25122`
/// (`255.255.255.255:25122`) and collects unique 104-byte responses until `timeout` expires.
///
/// # Errors
/// Returns [`DigiBaseError::Io`] if binding the UDP socket, enabling broadcast, or transmitting the
/// discovery probe fails.
pub async fn discover_udp(timeout: Duration) -> Result<Vec<DiscoveredDevice>> {
    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    let broadcast_addr =
        SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), DEFAULT_UDP_DISCOVERY_PORT);
    discover_udp_on(timeout, bind_addr, broadcast_addr).await
}

/// Sends a `digiBASE-E` UDP discovery probe (`"DIGIBASE\0"`) from `bind_addr` to
/// `broadcast_addr` and collects unique 104-byte responses until `timeout` expires.
///
/// Responses are deduplicated by `(addr, mac_address)`. Datagrams whose length is not `104`
/// bytes (such as echoed probes or unrelated local traffic) are ignored.
///
/// # Errors
/// Returns [`DigiBaseError::Io`] if binding, setting `SO_BROADCAST`, or sending the probe fails.
pub async fn discover_udp_on(
    timeout: Duration,
    bind_addr: SocketAddr,
    broadcast_addr: SocketAddr,
) -> Result<Vec<DiscoveredDevice>> {
    let socket = UdpSocket::bind(bind_addr).await?;
    socket.set_broadcast(true)?;

    tracing::debug!(
        bind = %socket.local_addr()?,
        target = %broadcast_addr,
        timeout = ?timeout,
        "sending digiBASE-E UDP discovery probe"
    );
    socket.send_to(DISCOVERY_PROBE, broadcast_addr).await?;

    let started = Instant::now();
    let mut buf = [0_u8; 2048];
    let mut seen: HashSet<(IpAddr, [u8; 6])> = HashSet::new();
    let mut devices = Vec::new();

    loop {
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        let Ok(recv_res) = tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await else {
            break;
        };
        let (rx_len, peer) = recv_res?;
        if let Some(packet) = buf.get(..rx_len) {
            record_discovery_packet(packet, peer, &mut seen, &mut devices);
        }
    }

    Ok(devices)
}

fn log_malformed_discovery_reply(peer: SocketAddr, err: &DigiBaseError) {
    tracing::debug!(
        peer = %peer,
        error = %err,
        "ignoring malformed discovery reply"
    );
}

fn parse_discovery_packet(packet: &[u8], peer: SocketAddr) -> Option<DiscoveredDevice> {
    if packet.len() != DISCOVERY_REPLY_LEN {
        tracing::trace!(
            peer = %peer,
            len = packet.len(),
            "ignoring non-104-byte UDP packet during discovery"
        );
        return None;
    }
    match parse_discovery_reply(peer.ip(), DEFAULT_TCP_PORT, packet) {
        Ok(dev) => Some(dev),
        Err(err) => {
            log_malformed_discovery_reply(peer, &err);
            None
        }
    }
}

fn record_discovery_packet(
    packet: &[u8],
    peer: SocketAddr,
    seen: &mut HashSet<(IpAddr, [u8; 6])>,
    devices: &mut Vec<DiscoveredDevice>,
) {
    let Some(dev) = parse_discovery_packet(packet, peer) else {
        return;
    };
    if seen.insert((dev.addr, dev.mac_address)) {
        tracing::debug!(
            peer = %dev.addr,
            name = %dev.name,
            mac = %dev.mac_string(),
            "discovered digiBASE-E unit"
        );
        devices.push(dev);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::net::TcpListener;

    use super::*;

    fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
        let end = offset.checked_add(2)?;
        let arr: [u8; 2] = buf.get(offset..end)?.try_into().ok()?;
        Some(u16::from_le_bytes(arr))
    }

    fn build_discovery_packet(name: &str, mac: [u8; 6]) -> [u8; DISCOVERY_REPLY_LEN] {
        let mut pkt = [0_u8; DISCOVERY_REPLY_LEN];
        let name_bytes = name.as_bytes();
        let copy_len = name_bytes.len().min(15);
        if let (Some(dst), Some(src)) = (
            pkt.get_mut(10..10_usize.saturating_add(copy_len)),
            name_bytes.get(..copy_len),
        ) {
            dst.copy_from_slice(src);
        }
        if let Some(nul_slot) = pkt.get_mut(10_usize.saturating_add(copy_len)) {
            *nul_slot = 0;
        }
        if let Some(mac_dst) = pkt.get_mut(26..32) {
            mac_dst.copy_from_slice(&mac);
        }
        pkt
    }

    #[test]
    fn encode_mm_cmd_header_is_big_endian_and_validates_u16_bounds() {
        let hdr = encode_mm_cmd_header(0x0258, 2, 26).unwrap();
        assert_eq!(hdr, [0x02, 0x58, 0x00, 0x02, 0x00, 0x1A]);

        assert!(matches!(
            encode_mm_cmd_header(0x0258, usize::from(u16::MAX) + 1, 2),
            Err(DigiBaseError::InvalidParameter {
                name: "payload",
                ..
            })
        ));
        assert!(matches!(
            encode_mm_cmd_header(0x0258, 0, usize::from(u16::MAX) + 1),
            Err(DigiBaseError::InvalidParameter {
                name: "expected_rx_len",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn discover_udp_on_loopback_parses_and_deduplicates_replies() {
        let responder = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let responder_addr = responder.local_addr().unwrap();

        let mac = [0x00, 0x0A, 0x2D, 0xAA, 0xBB, 0xCC];
        let packet = build_discovery_packet("DIGIBASEE", mac);

        let server = tokio::spawn(async move {
            let mut buf = [0_u8; 64];
            let (n, peer) = responder.recv_from(&mut buf).await.unwrap();
            assert_eq!(buf.get(..n), Some(b"DIGIBASE\0".as_slice()));
            // Send a stray short packet, then two identical 104-byte replies to test dedup.
            responder.send_to(b"short", peer).await.unwrap();
            responder.send_to(&packet, peer).await.unwrap();
            responder.send_to(&packet, peer).await.unwrap();
        });

        let found = discover_udp_on(
            Duration::from_millis(120),
            "127.0.0.1:0".parse().unwrap(),
            responder_addr,
        )
        .await
        .unwrap();
        server.await.unwrap();

        let first = found.first().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(first.addr, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(first.tcp_port, DEFAULT_TCP_PORT);
        assert_eq!(first.name, "DIGIBASEE");
        assert_eq!(first.mac_address, mac);
        assert_eq!(first.raw_response.len(), DISCOVERY_REPLY_LEN);
    }

    #[tokio::test]
    async fn tcp_transport_frames_mmcmd_header_and_reassembles_fragmented_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut hdr = [0_u8; 6];
            sock.read_exact(&mut hdr).await.unwrap();
            // ReadReg (0x0258), payload len 2, expected rx len 26 (0x001A)
            assert_eq!(hdr, [0x02, 0x58, 0x00, 0x02, 0x00, 0x1A]);

            let mut payload = [0_u8; 2];
            sock.read_exact(&mut payload).await.unwrap();
            assert_eq!(payload, [0x31, 0x00]); // addr 0x3100 BE

            let mut reply = [0_u8; 26];
            reply[2..4].copy_from_slice(&0x0004_u16.to_le_bytes());
            // Send fragmented across two TCP writes.
            sock.write_all(&reply[..5]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(15)).await;
            sock.write_all(&reply[5..]).await.unwrap();
        });

        let mut transport = TcpEthernetTransport::connect(addr, EthernetConfig::default())
            .await
            .unwrap();
        assert_eq!(transport.peer_description(), addr.to_string());
        assert!(transport.is_connected());

        let rx = transport
            .mm_cmd(0x0258, &[0x31, 0x00], 26, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        server.await.unwrap();

        assert_eq!(rx.len(), 26);
        assert_eq!(read_u16_le(&rx, 2), Some(0x0004));
    }

    #[tokio::test]
    async fn tcp_idempotent_timeout_drops_reconnects_and_retries_successfully() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let server_conns = Arc::clone(&connections);

        let server = tokio::spawn(async move {
            // Connection 1: read request and hold socket open without replying so client times out.
            let (mut sock1, _) = listener.accept().await.unwrap();
            server_conns.fetch_add(1, Ordering::SeqCst);
            let mut req1 = [0_u8; 8];
            sock1.read_exact(&mut req1).await.unwrap();

            // Connection 2: accept immediately once client reconnects and reply promptly.
            let (mut sock2, _) = listener.accept().await.unwrap();
            server_conns.fetch_add(1, Ordering::SeqCst);
            let mut req2 = [0_u8; 8];
            sock2.read_exact(&mut req2).await.unwrap();
            assert_eq!(req1, req2);
            let mut reply = [0_u8; 26];
            reply[2..4].copy_from_slice(&0x1234_u16.to_le_bytes());
            sock2.write_all(&reply).await.unwrap();
            drop(sock1);
        });

        let cfg = EthernetConfig {
            connect_timeout: Duration::from_secs(1),
            io_timeout: Duration::from_millis(60),
            max_retries: 1,
            port: addr.port(),
        };
        let mut transport = TcpEthernetTransport::connect(addr, cfg).await.unwrap();

        let rx = transport
            .mm_cmd(0x0258, &[0x02, 0x06], 26, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        server.await.unwrap();

        assert_eq!(connections.load(Ordering::SeqCst), 2);
        assert_eq!(read_u16_le(&rx, 2), Some(0x1234));
    }

    #[tokio::test]
    async fn tcp_non_idempotent_timeout_never_retries_and_subsequent_call_reconnects() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let server_conns = Arc::clone(&connections);

        let server = tokio::spawn(async move {
            // Connection 1: stall on non-idempotent write (flash commit 0x2AFB).
            let (mut sock1, _) = listener.accept().await.unwrap();
            server_conns.fetch_add(1, Ordering::SeqCst);
            let mut hdr1 = [0_u8; 6];
            sock1.read_exact(&mut hdr1).await.unwrap();
            assert_eq!(hdr1, [0x2A, 0xFB, 0x00, 0x00, 0x00, 0x01]);

            // Wait for Connection 2 (which must only arrive on the NEXT caller invocation).
            let (mut sock2, _) = listener.accept().await.unwrap();
            server_conns.fetch_add(1, Ordering::SeqCst);
            let mut hdr2 = [0_u8; 6];
            sock2.read_exact(&mut hdr2).await.unwrap();
            assert_eq!(hdr2, [0x2A, 0xFA, 0x00, 0x00, 0x00, 0x01]);
            sock2.write_all(&[0x00]).await.unwrap();
            drop(sock1);
        });

        let cfg = EthernetConfig {
            connect_timeout: Duration::from_secs(1),
            io_timeout: Duration::from_millis(50),
            max_retries: 3,
            port: addr.port(),
        };
        let mut transport = TcpEthernetTransport::connect(addr, cfg).await.unwrap();

        let err = transport
            .mm_cmd(0x2AFB, &[], 1, RetryPolicy::NonIdempotent, None)
            .await
            .unwrap_err();
        assert!(matches!(err, DigiBaseError::Timeout(_)));
        assert!(!transport.is_connected());
        assert_eq!(connections.load(Ordering::SeqCst), 1);

        // Subsequent command reconnects cleanly on a fresh TCP stream.
        let status = transport
            .mm_cmd(0x2AFA, &[], 1, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        server.await.unwrap();

        assert_eq!(status, vec![0x00]);
        assert!(transport.is_connected());
        assert_eq!(connections.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn tcp_timeout_override_is_respected_for_long_running_commands() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut hdr = [0_u8; 6];
            sock.read_exact(&mut hdr).await.unwrap();
            assert_eq!(hdr, [0x27, 0x13, 0x00, 0x00, 0x00, 0x01]);
            tokio::time::sleep(Duration::from_millis(90)).await;
            sock.write_all(&[0x00]).await.unwrap();
        });

        // Default io_timeout (30 ms) is shorter than server delay (90 ms), but timeout_override
        // (500 ms) allows FPGA recovery (0x2713) to complete cleanly.
        let cfg = EthernetConfig {
            connect_timeout: Duration::from_secs(1),
            io_timeout: Duration::from_millis(30),
            max_retries: 0,
            port: addr.port(),
        };
        let mut transport = TcpEthernetTransport::connect(addr, cfg).await.unwrap();
        let rx = transport
            .mm_cmd(
                0x2713,
                &[],
                1,
                RetryPolicy::NonIdempotent,
                Some(Duration::from_millis(500)),
            )
            .await
            .unwrap();
        server.await.unwrap();

        assert_eq!(rx, vec![0x00]);
    }

    #[tokio::test]
    async fn tcp_expected_rx_len_zero_sends_frame_and_keeps_connection_open() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req1 = [0_u8; 8];
            sock.read_exact(&mut req1).await.unwrap();
            assert_eq!(req1, [0x00, 0x22, 0x00, 0x02, 0x00, 0x00, 0xDE, 0xAD]);

            // Second command arrives on the exact same TCP connection.
            let mut req2 = [0_u8; 6];
            sock.read_exact(&mut req2).await.unwrap();
            assert_eq!(req2, [0x2A, 0xFA, 0x00, 0x00, 0x00, 0x01]);
            sock.write_all(&[0x00]).await.unwrap();
        });

        let mut transport = TcpEthernetTransport::connect(addr, EthernetConfig::default())
            .await
            .unwrap();
        let empty = transport
            .mm_cmd(0x0022, &[0xDE, 0xAD], 0, RetryPolicy::NonIdempotent, None)
            .await
            .unwrap();
        assert_eq!(empty.len(), 0);
        assert!(transport.is_connected());

        let reply = transport
            .mm_cmd(0x2AFA, &[], 1, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(reply, vec![0x00]);
    }

    #[tokio::test]
    async fn tcp_mid_stream_eof_retries_idempotent_and_never_retries_non_idempotent() {
        // Case 1: Idempotent mid-stream UnexpectedEof -> drops, reconnects, retries, succeeds.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let conns = Arc::new(AtomicUsize::new(0));
        let server_conns = Arc::clone(&conns);

        let server = tokio::spawn(async move {
            let (mut sock1, _) = listener.accept().await.unwrap();
            server_conns.fetch_add(1, Ordering::SeqCst);
            let mut req = [0_u8; 8];
            sock1.read_exact(&mut req).await.unwrap();
            // Write partial reply (4 of 26 bytes) and close abruptly.
            sock1.write_all(&[0, 0, 0xAA, 0xBB]).await.unwrap();
            drop(sock1);

            let (mut sock2, _) = listener.accept().await.unwrap();
            server_conns.fetch_add(1, Ordering::SeqCst);
            sock2.read_exact(&mut req).await.unwrap();
            let mut full = [0_u8; 26];
            full[2..4].copy_from_slice(&0x5678_u16.to_le_bytes());
            sock2.write_all(&full).await.unwrap();
        });

        let mut transport = TcpEthernetTransport::connect(addr, EthernetConfig::default())
            .await
            .unwrap();
        let rx = transport
            .mm_cmd(600, &[0x31, 0x00], 26, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(conns.load(Ordering::SeqCst), 2);
        assert_eq!(read_u16_le(&rx, 2), Some(0x5678));

        // Case 2: NonIdempotent mid-stream UnexpectedEof -> drops socket, NO retry, next call reconnects.
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let conns2 = Arc::new(AtomicUsize::new(0));
        let server_conns2 = Arc::clone(&conns2);

        let server2 = tokio::spawn(async move {
            let (mut sock1, _) = listener2.accept().await.unwrap();
            server_conns2.fetch_add(1, Ordering::SeqCst);
            let mut hdr = [0_u8; 6];
            sock1.read_exact(&mut hdr).await.unwrap();
            // Close before sending the 1-byte reply.
            drop(sock1);

            let (mut sock2, _) = listener2.accept().await.unwrap();
            server_conns2.fetch_add(1, Ordering::SeqCst);
            let mut hdr2 = [0_u8; 6];
            sock2.read_exact(&mut hdr2).await.unwrap();
            sock2.write_all(&[0x00]).await.unwrap();
        });

        let mut transport2 = TcpEthernetTransport::connect(addr2, EthernetConfig::default())
            .await
            .unwrap();
        let err = transport2
            .mm_cmd(0x2AFB, &[], 1, RetryPolicy::NonIdempotent, None)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            DigiBaseError::Io(io_err) if io_err.kind() == std::io::ErrorKind::UnexpectedEof
        ));
        assert!(!transport2.is_connected());
        assert_eq!(conns2.load(Ordering::SeqCst), 1);

        let ok = transport2
            .mm_cmd(0x2AFA, &[], 1, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        server2.await.unwrap();
        assert_eq!(ok, vec![0x00]);
        assert_eq!(conns2.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn tcp_external_future_cancellation_drops_tainted_socket_and_reconnects_cleanly() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let conns = Arc::new(AtomicUsize::new(0));
        let server_conns = Arc::clone(&conns);

        let server = tokio::spawn(async move {
            // Connection 1: read request, send 1 stray byte of a 26-byte reply, then hold open.
            let (mut sock1, _) = listener.accept().await.unwrap();
            server_conns.fetch_add(1, Ordering::SeqCst);
            let mut req1 = [0_u8; 8];
            sock1.read_exact(&mut req1).await.unwrap();
            sock1.write_all(&[0xFF]).await.unwrap();

            // Connection 2: must open freshly after caller cancels future #1.
            let (mut sock2, _) = listener.accept().await.unwrap();
            server_conns.fetch_add(1, Ordering::SeqCst);
            let mut req2 = [0_u8; 8];
            sock2.read_exact(&mut req2).await.unwrap();
            let mut reply = [0_u8; 26];
            reply[2..4].copy_from_slice(&0x4242_u16.to_le_bytes());
            sock2.write_all(&reply).await.unwrap();
            drop(sock1);
        });

        let mut transport = TcpEthernetTransport::connect(addr, EthernetConfig::default())
            .await
            .unwrap();

        // Externally cancel the in-flight mm_cmd future via tokio::time::timeout.
        let cancelled = tokio::time::timeout(
            Duration::from_millis(40),
            transport.mm_cmd(600, &[0x31, 0x00], 26, RetryPolicy::Idempotent, None),
        )
        .await;
        let _elapsed = cancelled.unwrap_err();
        assert!(!transport.is_connected());

        // Subsequent call reconnects on a fresh TCP stream instead of reading stale bytes.
        let rx = transport
            .mm_cmd(600, &[0x31, 0x00], 26, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        server.await.unwrap();

        assert_eq!(conns.load(Ordering::SeqCst), 2);
        assert!(transport.is_connected());
        assert_eq!(read_u16_le(&rx, 2), Some(0x4242));
    }
}
