//! End-to-end public-API wire verification tests for Ethernet `digiBASE-E`.
//!
//! - Unconditional tests exercise every typed `DigiBaseE` control, readout, flash, telemetry,
//!   and raw register path over [`MockEthernetTransport`] (works under `--no-default-features`).
//! - `#[cfg(feature = "ethernet")]` tests exercise real loopback UDP broadcast discovery
//!   (`discover_udp_on`) and real loopback TCP `DigiBaseE::connect` against a live async
//!   mock `digiBASE-E` TCP server, verifying 6-byte BE `MMCmd` framing, mixed register
//!   endianness, `RetryPolicy::Idempotent` reconnect-retry, and `RetryPolicy::NonIdempotent`
//!   zero-retry guarantees.

#[cfg(test)]
#[cfg(feature = "ethernet")]
mod live_loopback_tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use digibase::{
        DEFAULT_TCP_PORT, DISCOVERY_PROBE, DISCOVERY_REPLY_LEN, DigiBaseE, DigiBaseError,
        EthernetAcquisitionMode, EthernetConfig, EthernetTransport as _, MockEthernetTransport,
        Result, RetryPolicy, decode_mm_cmd_header, discover_udp_on,
    };
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, UdpSocket};

    fn futures_block_mm_cmd(
        mock: &mut MockEthernetTransport,
        cmd_id: u16,
        payload: &[u8],
        rx_len: usize,
    ) -> Result<Vec<u8>> {
        let mut fut = mock.mm_cmd(cmd_id, payload, rx_len, RetryPolicy::Idempotent, None);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(res) => res,
            std::task::Poll::Pending => Err(DigiBaseError::Protocol(
                "mock unexpectedly pending".to_owned(),
            )),
        }
    }

    #[tokio::test]
    async fn loopback_udp_discovery_sends_probe_parses_104b_reply_and_deduplicates() {
        let responder = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let responder_addr = responder.local_addr().unwrap();

        let mac = [0x00, 0x0A, 0x2D, 0x11, 0x22, 0x33];
        let mut reply = [0_u8; DISCOVERY_REPLY_LEN];
        if let Some(name_dst) = reply.get_mut(10..19) {
            name_dst.copy_from_slice(b"DIGIBASEE");
        }
        if let Some(mac_dst) = reply.get_mut(26..32) {
            mac_dst.copy_from_slice(&mac);
        }

        let server = tokio::spawn(async move {
            let mut buf = [0_u8; 64];
            let (received, peer) = responder.recv_from(&mut buf).await.unwrap();
            assert_eq!(buf.get(..received), Some(DISCOVERY_PROBE));
            // Send stray short datagram, then duplicate 104-byte replies.
            responder.send_to(b"noise", peer).await.unwrap();
            responder.send_to(&reply, peer).await.unwrap();
            responder.send_to(&reply, peer).await.unwrap();
        });

        let found = discover_udp_on(
            Duration::from_millis(120),
            "127.0.0.1:0".parse().unwrap(),
            responder_addr,
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert_eq!(found.len(), 1);
        let first = found.first().unwrap();
        assert_eq!(first.addr, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(first.tcp_port, DEFAULT_TCP_PORT);
        assert_eq!(first.name, "DIGIBASEE");
        assert_eq!(first.mac_address, mac);
    }

    #[tokio::test]
    async fn loopback_tcp_connect_mmcmd_framing_mixed_endianness_and_retry_policies() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let sim = Arc::new(Mutex::new(MockEthernetTransport::new()));
        let sim_srv = Arc::clone(&sim);

        let connections = Arc::new(AtomicUsize::new(0));
        let conns_srv = Arc::clone(&connections);
        let stalled_idempotent_once = Arc::new(AtomicUsize::new(0));
        let stalled_srv = Arc::clone(&stalled_idempotent_once);

        // Live async mock digiBASE-E TCP server enforcing exact 6-byte BE MMCmd framing.
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                conns_srv.fetch_add(1, Ordering::SeqCst);
                let sim_conn = Arc::clone(&sim_srv);
                let stall_flag = Arc::clone(&stalled_srv);
                tokio::spawn(async move {
                    let mut hdr = [0_u8; 6];
                    while sock.read_exact(&mut hdr).await.is_ok() {
                        let (cmd_id, tx_len, rx_len) = decode_mm_cmd_header(&hdr).unwrap();
                        let mut payload = vec![0_u8; usize::from(tx_len)];
                        if !payload.is_empty() && sock.read_exact(&mut payload).await.is_err() {
                            break;
                        }

                        // 1) Stall the very first ReadReg(0x3100) until the client times out and
                        //    closes its socket so Idempotent reconnect-retry runs deterministically.
                        if cmd_id == 600
                            && payload == 0x3100_u16.to_be_bytes()
                            && stall_flag.fetch_add(1, Ordering::SeqCst) == 0
                        {
                            let mut eof = [0_u8; 1];
                            drop(sock.read(&mut eof).await);
                            break;
                        }

                        // 2) Stall SetHV (0x003B), Flash Commit (0x2AFB), and List MMGetData (0x00BB)
                        //    until the client times out and closes its socket to prove NonIdempotent
                        //    commands NEVER retry!
                        if matches!(cmd_id, 0x003B | 0x2AFB | 0x00BB) {
                            let mut eof = [0_u8; 1];
                            drop(sock.read(&mut eof).await);
                            break;
                        }

                        let Ok(reply) = ({
                            let mut guard = sim_conn.lock().unwrap();
                            futures_block_mm_cmd(&mut guard, cmd_id, &payload, usize::from(rx_len))
                        }) else {
                            break;
                        };
                        if !reply.is_empty() && sock.write_all(&reply).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });

        let cfg = EthernetConfig {
            connect_timeout: Duration::from_secs(1),
            io_timeout: Duration::from_millis(60),
            max_retries: 2,
            port: addr.port(),
        };
        let dev = DigiBaseE::connect(addr, cfg).await.unwrap();

        // Mixed-endianness ReadReg(600)/SetReg(601)/ReadRegL(602)/SetRegL(603) over real TCP:
        // First ReadReg(0x3100) stalls -> reconnects -> retries -> returns 2048!
        let conv = dev.amp().conversion_gain().await.unwrap();
        assert_eq!(conv, 2048);
        assert_eq!(connections.load(Ordering::SeqCst), 2);

        dev.registers().write_u16(0x3114, 0x002A).await.unwrap();
        assert_eq!(dev.registers().read_u16(0x3114).await.unwrap(), 0x002A);
        dev.registers()
            .write_u32(0x3202, 0x0102_0304)
            .await
            .unwrap();
        assert_eq!(dev.registers().read_u32(0x3202).await.unwrap(), 0x0102_0304);

        // NonIdempotent #1: flash().commit() (0x2AFB) times out with ZERO retries.
        let conns_before_commit = connections.load(Ordering::SeqCst);
        assert!(matches!(
            dev.flash().commit().await,
            Err(DigiBaseError::Timeout(_))
        ));
        assert_eq!(connections.load(Ordering::SeqCst), conns_before_commit);

        // Next command reconnects cleanly (+1 connection).
        assert_eq!(dev.telemetry().fpga_status().await.unwrap(), 0);
        assert_eq!(connections.load(Ordering::SeqCst), conns_before_commit + 1);

        // NonIdempotent #2: SetHV (0x003B via hv().set_enabled(true)) times out with ZERO retries.
        let conns_before_hv = connections.load(Ordering::SeqCst);
        assert!(matches!(
            dev.hv().set_enabled(true).await,
            Err(DigiBaseError::Timeout(_))
        ));
        assert_eq!(connections.load(Ordering::SeqCst), conns_before_hv);

        // NonIdempotent #3: List Mode MMGetData (0x00BB) times out with ZERO retries.
        dev.acquisition()
            .set_mode(EthernetAcquisitionMode::List)
            .await
            .unwrap();
        sim.lock()
            .unwrap()
            .push_list_words(&[0x0000_1111, 0x8000_0002]);
        let conns_before_list = connections.load(Ordering::SeqCst);
        assert!(matches!(
            dev.list_mode().read_batch(16).await,
            Err(DigiBaseError::Timeout(_))
        ));
        assert_eq!(connections.load(Ordering::SeqCst), conns_before_list);

        server.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use digibase::ethernet::protocol::{
        CMD_FPGA_RECOVERY, CMD_MM_GET_DATA, CMD_SET_HV, FPGA_RECOVERY_TIMEOUT,
    };
    use digibase::ethernet::registers::{
        CTRL_0000_SHAPER_RESET, REG_CTRL_0000, REG_DSP_STROBE, REG_GAIN_OFFSET_STROBE,
        REG_INSIGHT_CTRL, REG_LIST_FIFO_HALFWORDS, REG_SHAPING_RISE_PLUS_FLAT,
        REG_SHAPING_RISETIME, REG_STATUS, STATUS_ACTIVE, STATUS_DIGITAL_INPUT,
        detector_temp_raw_to_celsius, pcb_temp_raw_to_celsius,
    };
    use digibase::{
        BoxFuture, DigiBaseE, DigiBaseError, EthernetAcquisitionMode, EthernetGateMode,
        EthernetInsightRoiSample, EthernetInsightTrigger, EthernetTransport, MockEthernetTransport,
        Polarity, ROI_BIT, Result, RetryPolicy, RoiMask, StabilizerWindow,
    };
    use tokio::sync::Mutex;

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
            timeout_override: Option<Duration>,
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

    fn payload_be_u16_le_u16(payload: &[u8]) -> Option<(u16, u16)> {
        let [b0, b1, b2, b3] = *payload else {
            return None;
        };
        Some((u16::from_be_bytes([b0, b1]), u16::from_le_bytes([b2, b3])))
    }

    #[tokio::test]
    async fn non_destructive_attach_and_safe_hv_target_disabled_vs_enabled() {
        let mut mock = MockEthernetTransport::new();
        // Pre-existing active acquisition and enabled HV must not be disturbed on attach.
        mock.set_reg_u16(REG_STATUS, STATUS_ACTIVE);
        mock.set_reg_u16(0x3002, 0x1001);
        mock.set_hv_enabled(true);
        mock.set_hv_actual_raw(400);

        let shared = SharedEthMock::new(mock);
        let dev = DigiBaseE::from_transport(shared.clone());
        assert_eq!(shared.lock().await.exchanges().len(), 0);

        assert!(dev.acquisition().status().await.unwrap().is_running());
        assert!(dev.hv().status().await.unwrap().enabled);

        // Disable HV, then call set_target(700.0): must stage "HV_TARG" without sending SetHV (0x003B).
        dev.hv().set_enabled(false).await.unwrap();
        shared.lock().await.clear_exchanges();

        let target_off = dev.hv().set_target(700.0).await.unwrap();
        assert!((target_off.applied - 700.0).abs() < 2.0_f64);
        {
            let mock_guard = shared.lock().await;
            let has_set_hv = mock_guard
                .exchanges()
                .iter()
                .any(|ex| ex.cmd_id == CMD_SET_HV);
            let dac = mock_guard.hv_dac();
            drop(mock_guard);
            assert!(!has_set_hv);
            assert_eq!(dac, 0);
        }
        assert!(!dev.hv().status().await.unwrap().enabled);

        // Enable HV -> energizes with staged target DAC; subsequent set_target updates DAC immediately.
        dev.hv().set_enabled(true).await.unwrap();
        assert!(shared.lock().await.hv_dac() > 0);
        shared.lock().await.clear_exchanges();

        let target_on = dev.hv().set_target(900.0).await.unwrap();
        assert!((target_on.applied - 900.0).abs() < 2.0_f64);
        {
            let exchanges = shared.lock().await.exchanges().to_vec();
            let set_hv = exchanges
                .iter()
                .find(|ex| ex.cmd_id == CMD_SET_HV)
                .expect("expected SetHV (0x003B) when HV is enabled");
            assert_eq!(set_hv.retry, RetryPolicy::NonIdempotent);
        }

        let hv = dev.hv().status().await.unwrap();
        assert!(hv.enabled);
        assert_eq!(hv.polarity, Some(Polarity::Positive));
        assert!((hv.target_volts - target_on.applied).abs() < 1e-6_f64);
    }

    #[tokio::test]
    async fn trapezoidal_shaping_preserves_flattop_and_pulses_strobes() {
        let shared = SharedEthMock::new(MockEthernetTransport::new());
        let dev = DigiBaseE::from_transport(shared.clone());

        // Default: rise = 1.00 us (25 ticks), flat = 0.60 us (15 ticks, rise+flat = 40 ticks).
        assert!((dev.shaping().rise_time_us().await.unwrap() - 1.00).abs() < 1e-6_f64);
        assert!((dev.shaping().flat_top_us().await.unwrap() - 0.60).abs() < 1e-6_f64);

        shared.lock().await.clear_exchanges();
        let rise_out = dev.shaping().set_rise_time_us(1.42).await.unwrap();
        assert!(rise_out.is_rounded());
        assert!((rise_out.applied - 1.44).abs() < 1e-6_f64); // 36 * 0.04 = 1.44 us
        // Flat top remains 0.60 us (15 ticks), so 0x0208 = 36 + 15 = 51 ticks.
        assert!((dev.shaping().flat_top_us().await.unwrap() - 0.60).abs() < 1e-6_f64);
        {
            let mock_guard = shared.lock().await;
            let rise_reg = mock_guard.reg_u16(REG_SHAPING_RISETIME);
            let total_reg = mock_guard.reg_u16(REG_SHAPING_RISE_PLUS_FLAT);
            let exchanges = mock_guard.exchanges().to_vec();
            drop(mock_guard);

            assert_eq!(rise_reg, 36);
            assert_eq!(total_reg, 51);
            // Verify 0x0000 shaper reset (0x03) and 0x2300 DSP strobe writes occurred.
            let wrote_0000_set = exchanges.iter().any(|ex| {
                ex.cmd_id == 601
                    && payload_be_u16_le_u16(&ex.payload).is_some_and(|(addr, val)| {
                        addr == REG_CTRL_0000
                            && (val & CTRL_0000_SHAPER_RESET) == CTRL_0000_SHAPER_RESET
                    })
            });
            let wrote_2300_set = exchanges.iter().any(|ex| {
                ex.cmd_id == 601
                    && payload_be_u16_le_u16(&ex.payload)
                        .is_some_and(|(addr, val)| addr == REG_DSP_STROBE && val == 1)
            });
            assert!(wrote_0000_set);
            assert!(wrote_2300_set);
        }

        let flat_out = dev.shaping().set_flat_top_us(0.80).await.unwrap();
        assert!(!flat_out.is_rounded());
        assert!((dev.shaping().flat_top_us().await.unwrap() - 0.80).abs() < 1e-6_f64);
        assert!((dev.shaping().verify_rise_time_us(1.00, 1).unwrap() - 1.04).abs() < 1e-6_f64);
        assert!((dev.shaping().verify_flat_top_us(0.80, -1).unwrap() - 0.76).abs() < 1e-6_f64);

        dev.shaping().set_pur_enabled(true).await.unwrap();
        assert!(dev.shaping().pur_enabled().await.unwrap());
        dev.shaping().set_auto_pz(true).await.unwrap();
        dev.shaping().set_pz(1234).await.unwrap();
        dev.shaping().set_auto_blr(true).await.unwrap();
    }

    #[tokio::test]
    async fn conversion_gain_256_to_4096_lld_uld_rescaling_and_fine_gain_offset_latches() {
        let shared = SharedEthMock::new(MockEthernetTransport::new());
        let dev = DigiBaseE::from_transport(shared.clone());

        assert_eq!(dev.amp().conversion_gain().await.unwrap(), 2048);
        dev.amp().set_lld(40).await.unwrap();
        dev.amp().set_uld(2000).await.unwrap();

        // Halve conversion gain 2048 -> 1024: LLD halves (40 -> 20), ULD halves (2000 -> 1000).
        dev.amp().set_conversion_gain(1024).await.unwrap();
        assert_eq!(dev.amp().conversion_gain().await.unwrap(), 1024);
        assert_eq!(dev.amp().lld().await.unwrap(), 20);
        assert_eq!(dev.amp().uld().await.unwrap(), 1000);

        // Test full range 256..4096.
        dev.amp().set_conversion_gain(256).await.unwrap();
        assert_eq!(dev.amp().conversion_gain().await.unwrap(), 256);
        dev.amp().set_conversion_gain(4096).await.unwrap();
        assert_eq!(dev.amp().conversion_gain().await.unwrap(), 4096);
        assert!(matches!(
            dev.amp().set_conversion_gain(128).await,
            Err(DigiBaseError::InvalidParameter { .. })
        ));

        // Fine gain and zero offset must strobe 0x310A to latch into actual registers.
        shared.lock().await.clear_exchanges();
        dev.amp().set_fine_gain(0.75).await.unwrap();
        assert!((dev.amp().fine_gain().await.unwrap() - 0.75).abs() < 1e-4_f64);
        assert!((dev.amp().fine_gain_actual().await.unwrap() - 0.75).abs() < 1e-4_f64);

        dev.amp().set_zero_offset(-1234).await.unwrap();
        assert_eq!(dev.amp().zero_offset().await.unwrap(), -1234);

        let exchanges = shared.lock().await.exchanges().to_vec();
        let strobe_count = exchanges
            .iter()
            .filter(|ex| {
                ex.cmd_id == 601
                    && payload_be_u16_le_u16(&ex.payload)
                        .is_some_and(|(addr, _)| addr == REG_GAIN_OFFSET_STROBE)
            })
            .count();
        assert!(strobe_count >= 2);
    }

    #[tokio::test]
    async fn presets_stabilizers_and_hardware_rois_across_view0_and_view1() {
        let shared = SharedEthMock::new(MockEthernetTransport::new());
        let dev = DigiBaseE::from_transport(shared.clone());

        // Presets: LT, RT, 48-bit ROI integral (> u32::MAX), ROI peak, overflow.
        dev.presets()
            .set_live_time(Duration::from_millis(2500))
            .await
            .unwrap();
        dev.presets()
            .set_real_time(Duration::from_millis(5000))
            .await
            .unwrap();
        let pr = dev.presets().get().await.unwrap();
        assert_eq!(pr.live_time, Some(Duration::from_millis(2500)));
        assert_eq!(pr.real_time, Some(Duration::from_millis(5000)));

        let big_integral: u64 = 0x0001_2345_6789;
        dev.presets()
            .set_roi_integral_preset(big_integral)
            .await
            .unwrap();
        assert_eq!(
            dev.presets().roi_integral_preset().await.unwrap(),
            Some(big_integral)
        );

        dev.presets().set_roi_peak_preset(12_345).await.unwrap();
        assert_eq!(dev.presets().roi_peak_preset().await.unwrap(), Some(12_345));
        dev.presets()
            .set_overflow_preset_enabled(true)
            .await
            .unwrap();
        dev.presets().clear_all().await.unwrap();
        assert_eq!(dev.presets().get().await.unwrap().live_time, None);

        // Stabilizers
        let gwin = StabilizerWindow {
            enabled: true,
            center_channel: 500,
            width_channels: 21,
        };
        let zwin = StabilizerWindow {
            enabled: true,
            center_channel: 100,
            width_channels: 9,
        };
        dev.stabilizer().set_gain_window(gwin).await.unwrap();
        dev.stabilizer().set_zero_window(zwin).await.unwrap();
        let st = dev.stabilizer().status().await.unwrap();
        assert_eq!(st.gain, gwin);
        assert_eq!(st.zero, zwin);
        dev.stabilizer().initialize_gain().await.unwrap();
        dev.stabilizer().initialize_zero().await.unwrap();

        // Hardware ROIs across View 0 & View 1 preserving underlying channel counts
        {
            let mut mock_guard = shared.lock().await;
            mock_guard.set_pha_channel(10, 555);
            mock_guard.set_pha_channel(0x1000 + 10, 888);
        }

        dev.acquisition().set_view(0).await.unwrap();
        dev.rois().set_range(10, 5).await.unwrap();
        let v0_spec = dev.acquisition().read_spectrum_range(10, 2).await.unwrap();
        assert_eq!(v0_spec.counts, vec![555, 0]);
        assert_eq!(v0_spec.roi_flags, vec![true, true]);
        assert_eq!(
            v0_spec.with_roi_bits().first().copied(),
            Some(0x022B | ROI_BIT)
        );

        // Switch to View 1 (+0x1000): channel 10 must NOT be marked ROI yet!
        dev.acquisition().set_view(1).await.unwrap();
        assert!(!dev.rois().read_all().await.unwrap().is_roi(10));
        let mut v1_mask = RoiMask::new(2048);
        v1_mask.set_range(10, 1);
        dev.rois().save_mask(&v1_mask).await.unwrap();
        let v1_spec = dev.acquisition().read_spectrum_range(10, 2).await.unwrap();
        assert_eq!(v1_spec.counts, vec![888, 0]);
        assert_eq!(v1_spec.roi_flags, vec![true, false]);

        // Verify View 0 ROI bit on ch 11 is still intact and View 1 is untouched.
        dev.acquisition().set_view(0).await.unwrap();
        let v0_rois = dev.rois().read_all().await.unwrap();
        assert!(v0_rois.is_roi(10));
        assert!(v0_rois.is_roi(11));
    }

    #[tokio::test]
    async fn list_mode_multichunk_stream_and_insight_wire_vectors() {
        let shared = SharedEthMock::new(MockEthernetTransport::new());
        let dev = DigiBaseE::from_transport(shared.clone());

        // 1) List Mode multi-chunk (> 2048 words) via stream() + 0x351A + NonIdempotent
        dev.acquisition()
            .set_mode(EthernetAcquisitionMode::List)
            .await
            .unwrap();
        let list_words: Vec<u32> = (0..4500_u32)
            .map(|idx| {
                if idx % 100 == 0 {
                    0x8000_0000 | idx
                } else {
                    idx
                }
            })
            .collect();
        shared.lock().await.push_list_words(&list_words);
        assert_eq!(dev.list_mode().available_words().await.unwrap(), 4500);

        shared.lock().await.clear_exchanges();
        let mut stream = dev.list_mode().stream(2500);
        let b1 = stream.next_batch().await.unwrap();
        let b2 = stream.next_batch().await.unwrap();
        let b3 = stream.next_batch().await.unwrap();
        assert_eq!(b1.len(), 2500);
        assert_eq!(b2.len(), 2000);
        assert_eq!(b3.len(), 0);
        assert_eq!(b1.events.first().map(|ev| ev.raw()), Some(0x8000_0000));
        assert_eq!(b2.events.last().map(|ev| ev.raw()), Some(4499));
        {
            let exchanges = shared.lock().await.exchanges().to_vec();
            // Verify 0x351A FIFO halfwords queried with Idempotent and all MMGetData chunks NonIdempotent.
            assert!(exchanges.iter().any(|ex| {
                ex.cmd_id == 602
                    && ex.payload == REG_LIST_FIFO_HALFWORDS.to_be_bytes()
                    && ex.retry == RetryPolicy::Idempotent
            }));
            let mm_chunks: Vec<_> = exchanges
                .iter()
                .filter(|ex| ex.cmd_id == CMD_MM_GET_DATA)
                .collect();
            // 2500 -> 2048 + 452, then 2000 -> 2000 => 3 MMGetData transfers
            assert_eq!(mm_chunks.len(), 3);
            for chunk in mm_chunks {
                assert_eq!(chunk.retry, RetryPolicy::NonIdempotent);
            }
        }

        // 2) InSight: trigger/ROI sample config, arm 1 -> 0, and 1024-sample read
        dev.acquisition()
            .set_mode(EthernetAcquisitionMode::Sample)
            .await
            .unwrap();
        dev.insight()
            .set_trigger(EthernetInsightTrigger::PeakDet)
            .await
            .unwrap();
        assert_eq!(
            dev.insight().trigger().await.unwrap(),
            EthernetInsightTrigger::PeakDet
        );
        dev.insight()
            .set_roi_sample(EthernetInsightRoiSample::Blr)
            .await
            .unwrap();
        assert_eq!(
            dev.insight().roi_sample().await.unwrap(),
            EthernetInsightRoiSample::Blr
        );

        let mut wfm_raw = vec![0_u32; 1024];
        if let Some(dst) = wfm_raw.get_mut(..2) {
            dst.copy_from_slice(&[1234, u32::from_le_bytes((-42_i32).to_le_bytes())]);
        }
        *wfm_raw.last_mut().unwrap() = 0x00FF_00FF;
        {
            let mut mock_guard = shared.lock().await;
            mock_guard.set_insight_buffer(&wfm_raw);
            mock_guard.clear_exchanges();
        }

        let wfm = dev.insight().read_waveform().await.unwrap();
        assert_eq!(wfm.len(), 1024);
        assert_eq!(wfm.samples.first().copied(), Some(1_234_i32));
        assert_eq!(wfm.samples.get(1).copied(), Some(-42_i32));
        assert_eq!(wfm.raw_words.last().copied(), Some(0x00FF_00FF));
        {
            let exchanges = shared.lock().await.exchanges().to_vec();
            let arm_writes: Vec<u16> = exchanges
                .iter()
                .filter(|ex| ex.cmd_id == 601)
                .filter_map(|ex| {
                    payload_be_u16_le_u16(&ex.payload)
                        .filter(|(addr, _)| *addr == REG_INSIGHT_CTRL)
                        .map(|(_, val)| val)
                })
                .collect();
            assert_eq!(arm_writes.len(), 2);
            assert_ne!(arm_writes.first().copied().unwrap() & 0x0080, 0);
            assert_eq!(arm_writes.get(1).copied().unwrap() & 0x0080, 0);
        }
    }

    #[tokio::test]
    async fn dio_gate_telemetry_flash_and_registers_wire_vectors() {
        let shared = SharedEthMock::new(MockEthernetTransport::new());
        {
            let mut mock_guard = shared.lock().await;
            mock_guard.set_mac_address([0x00, 0x0A, 0x2D, 0xCA, 0xFE, 0x01]);
            mock_guard.set_device_name("DIGIBASEE");
            mock_guard.set_version_string("DBAE-007");
            mock_guard.set_det_temp_raw(450);
            mock_guard.set_pcb_temp_raw(0x0C80); // 0x0C80 -> 100 * 0.25 = 25.0 C
            mock_guard.set_reg_u16(REG_STATUS, STATUS_DIGITAL_INPUT);
        }
        let dev = DigiBaseE::from_transport(shared.clone());

        // 1) DIO & Gate
        assert_eq!(dev.dio().read_input().await.unwrap(), 1);
        dev.dio().set_output(1).await.unwrap();
        assert_eq!(dev.dio().read_output().await.unwrap(), 1);
        dev.gate()
            .set_mode(EthernetGateMode::CoincGate)
            .await
            .unwrap();
        assert_eq!(
            dev.gate().mode().await.unwrap(),
            EthernetGateMode::CoincGate
        );

        // 2) Telemetry (detector cubic polynomial temp + PCB temp + MAC/version)
        let det_c = dev.telemetry().detector_temperature_c().await.unwrap();
        assert!((det_c - detector_temp_raw_to_celsius(450)).abs() < 1e-9_f64);
        let pcb_c = dev.telemetry().pcb_temperature_c().await.unwrap();
        assert!((pcb_c - pcb_temp_raw_to_celsius(0x0C80)).abs() < 1e-9_f64);
        assert!((pcb_c - 25.0).abs() < 1e-9_f64);

        let info = dev.telemetry().device_info().await.unwrap();
        assert_eq!(info.model, "DIGIBASEE");
        assert_eq!(info.firmware_version.as_deref(), Some("DBAE-007"));
        assert_eq!(info.mac_address, Some([0x00, 0x0A, 0x2D, 0xCA, 0xFE, 0x01]));
        assert_eq!(dev.telemetry().fpga_status().await.unwrap(), 0);
        assert_eq!(dev.telemetry().fpga_version().await.unwrap(), 1);

        // 3) Flash staging, query, commit, save_params_to_flash, recover_fpga (20 s timeout)
        dev.flash()
            .stage_param("TEST_KEY", "TEST_VAL")
            .await
            .unwrap();
        assert_eq!(
            dev.flash().query_param("TEST_KEY").await.unwrap(),
            "TEST_VAL"
        );
        dev.flash().commit().await.unwrap();
        dev.flash().save_params_to_flash().await.unwrap();
        assert!(shared.lock().await.flash_commit_count() >= 2);

        shared.lock().await.clear_exchanges();
        dev.flash().recover_fpga().await.unwrap();
        {
            let mock_guard = shared.lock().await;
            let recovery_count = mock_guard.fpga_recovery_count();
            let exchanges = mock_guard.exchanges().to_vec();
            drop(mock_guard);

            assert_eq!(recovery_count, 1);
            let rec = exchanges
                .iter()
                .find(|ex| ex.cmd_id == CMD_FPGA_RECOVERY)
                .expect("expected 0x2713 FPGA recovery");
            assert_eq!(rec.retry, RetryPolicy::NonIdempotent);
            assert_eq!(rec.timeout_override, Some(FPGA_RECOVERY_TIMEOUT));
            assert_eq!(rec.timeout_override, Some(Duration::from_secs(20)));
        }

        // 4) Raw .registers() escape hatch
        dev.registers().write_u16(0x3114, 77).await.unwrap();
        assert_eq!(dev.registers().read_u16(0x3114).await.unwrap(), 77);
        dev.registers().write_u32(0x3202, 123_456).await.unwrap();
        assert_eq!(dev.registers().read_u32(0x3202).await.unwrap(), 123_456);
        let raw_fpga = dev
            .registers()
            .raw_mmcmd(0x2AFA, &[], 1, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        assert_eq!(raw_fpga, vec![0x00]);
    }
}
