//! End-to-end public-API wire verification tests for USB `digiBASE` (`PID 0x000F`)
//! and `digiBASE-RH` (`PID 0x001F`).
//!
//! Runs cleanly under every Cargo feature combination (`--no-default-features` through
//! `--all-features`) using stateful in-memory transports implementing [`UsbTransport`].

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use digibase::usb::fpga::{FPGA_CHUNK_MAX, OPCODE_LOAD_FPGA};
    use digibase::usb::state::{
        CTRL_HV_EN, CTRL_START, CTRL2_HV_READ_LATCH, INSIGHT_ARM_WFM, STATUS_RUNNING,
    };
    use digibase::{
        AcquisitionMode, BoxFuture, DigiBaseError, DigiBaseUsb, DigiBaseUsbVariant, FpgaBitstream,
        FpgaSource, MockUsbTransport, Polarity, ROI_BIT, Result, SeuStatus, UsbFraming, UsbPipe,
        UsbTransport,
    };
    use tokio::sync::Mutex;

    /// Shared wrapper around [`MockUsbTransport`] so integration tests can inspect recorded wire
    /// exchanges and inject autonomous hardware transitions while exercising the public
    /// [`DigiBaseUsb`] API.
    #[derive(Clone)]
    struct SharedUsbMock {
        inner: Arc<Mutex<MockUsbTransport>>,
        serial: Option<String>,
        variant: DigiBaseUsbVariant,
    }

    impl SharedUsbMock {
        async fn lock(&self) -> tokio::sync::MutexGuard<'_, MockUsbTransport> {
            self.inner.lock().await
        }

        fn new(mock: MockUsbTransport) -> Self {
            let variant = mock.variant();
            let serial = mock.serial_number().map(ToOwned::to_owned);
            Self {
                inner: Arc::new(Mutex::new(mock)),
                serial,
                variant,
            }
        }
    }

    impl UsbTransport for SharedUsbMock {
        fn exchange<'transport>(
            &'transport mut self,
            pipe: UsbPipe,
            framing: UsbFraming,
            tx: &'transport [u8],
            max_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            let inner = Arc::clone(&self.inner);
            let tx_owned = tx.to_vec();
            Box::pin(async move {
                let mut guard = inner.lock().await;
                guard.exchange(pipe, framing, &tx_owned, max_rx_len).await
            })
        }

        fn serial_number(&self) -> Option<&str> {
            self.serial.as_deref()
        }

        fn variant(&self) -> DigiBaseUsbVariant {
            self.variant
        }
    }

    /// Minimal scripted [`UsbTransport`] for exercising edge-case wire replies (such as the RH
    /// High-Speed synthetic `[0x01]` empty-FIFO ack).
    struct ScriptedUsb {
        cursor: usize,
        replies: Vec<Vec<u8>>,
        variant: DigiBaseUsbVariant,
    }

    impl ScriptedUsb {
        const fn new(variant: DigiBaseUsbVariant, replies: Vec<Vec<u8>>) -> Self {
            Self {
                cursor: 0,
                replies,
                variant,
            }
        }
    }

    impl UsbTransport for ScriptedUsb {
        fn exchange<'transport>(
            &'transport mut self,
            _pipe: UsbPipe,
            _framing: UsbFraming,
            _tx: &'transport [u8],
            _max_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            let reply = self.replies.get(self.cursor).cloned().unwrap_or_default();
            self.cursor = self.cursor.saturating_add(1);
            Box::pin(async move { Ok(reply) })
        }

        fn serial_number(&self) -> Option<&str> {
            Some("SCRIPTED-USB")
        }

        fn variant(&self) -> DigiBaseUsbVariant {
            self.variant
        }
    }

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    fn synthetic_rbf(len: usize, seed: usize) -> Vec<u8> {
        (0..len)
            .map(|idx| u8::try_from((idx.wrapping_mul(seed) ^ (idx >> 4_u32)) & 0xFF).unwrap_or(0))
            .collect()
    }

    fn setup_temp_rbf_dir(std_rbf: &[u8], rh_rbf: &[u8]) -> TempDirGuard {
        let tmp_dir = TempDirGuard(std::env::temp_dir().join(format!(
            "digibase_wire_rbf_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
        std::fs::create_dir_all(&tmp_dir.0).unwrap();
        std::fs::write(tmp_dir.0.join("digiBase.rbf"), std_rbf).unwrap();
        std::fs::write(tmp_dir.0.join("digiBaseRH.rbf"), rh_rbf).unwrap();
        tmp_dir
    }

    #[tokio::test]
    async fn cold_boot_multichunk_rbf_upload_standard_via_directory() {
        // Standard digiBase.rbf size (166,965 B -> 3 chunks).
        let std_rbf = synthetic_rbf(166_965, 31);
        let rh_rbf = synthetic_rbf(74_474, 17);
        let tmp_dir = setup_temp_rbf_dir(&std_rbf, &rh_rbf);
        let source = FpgaSource::Directory(tmp_dir.0.clone());

        let std_shared = SharedUsbMock::new(
            MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::Standard)
                .with_serial("STD-COLD"),
        );
        let std_dev = DigiBaseUsb::connect_transport(std_shared.clone(), Some(&source))
            .await
            .unwrap();
        assert_eq!(std_dev.variant(), DigiBaseUsbVariant::Standard);
        assert_eq!(std_dev.serial_number(), Some("STD-COLD"));

        let mock = std_shared.lock().await;
        assert!(mock.is_fpga_configured());
        assert_eq!(mock.fpga_bitstream_received(), std_rbf.as_slice());
        assert_eq!(mock.fpga_hardware_reset_count(), 0);
        let exchanges = mock.exchanges().to_vec();
        drop(mock);

        // Initial IsFPGAConfigured (0x06): Standard rx[0] == 0 -> unconfigured
        let ex0 = exchanges.first().unwrap();
        assert_eq!(ex0.pipe, UsbPipe::FullSpeed);
        assert_eq!(ex0.framing, UsbFraming::SendCommandZlp);
        assert_eq!(ex0.tx, vec![0x06]);
        assert_eq!(ex0.rx, vec![0x00, 0x00]);

        // InitFPGA (0x04)
        let ex1 = exchanges.get(1).expect("missing InitFPGA exchange");
        assert_eq!(ex1.pipe, UsbPipe::FullSpeed);
        assert_eq!(ex1.tx, vec![0x04]);

        // 3 LoadFPGA (0x05) chunks with 1-byte header on FullSpeed + SendCommandZlp
        let load_chunks: Vec<_> = exchanges
            .iter()
            .filter(|ex| ex.tx.first() == Some(&OPCODE_LOAD_FPGA))
            .collect();
        assert_eq!(load_chunks.len(), 3);
        assert_eq!(load_chunks.first().unwrap().tx.len(), 1 + FPGA_CHUNK_MAX);
        assert_eq!(
            load_chunks.get(1).map(|chunk| chunk.tx.len()),
            Some(1 + FPGA_CHUNK_MAX)
        );
        assert_eq!(
            load_chunks.get(2).map(|chunk| chunk.tx.len()),
            Some(1 + (166_965 - 2 * FPGA_CHUNK_MAX))
        );
        for chunk in load_chunks {
            assert_eq!(chunk.pipe, UsbPipe::FullSpeed);
            assert_eq!(chunk.framing, UsbFraming::SendCommandZlp);
            assert_eq!(chunk.tx.first().copied(), Some(0x05));
        }

        // Post-load IsFPGAConfigured (0x06): Standard rx[0] == 1 -> configured
        let post_check = exchanges
            .iter()
            .skip(2)
            .find(|ex| ex.tx == vec![0x06])
            .expect("missing post-load 0x06 verification");
        assert_eq!(post_check.rx, vec![0x01, 0x00]);

        // Cold-boot init ends with Standard ClearData (0x02, 4097 bytes on FullSpeed)
        let clear = exchanges.last().unwrap();
        assert_eq!(clear.pipe, UsbPipe::FullSpeed);
        assert_eq!(clear.tx.len(), 4097);
        assert_eq!(clear.tx.first().copied(), Some(0x02));
    }

    #[tokio::test]
    async fn cold_boot_multichunk_rbf_upload_rh_via_directory() {
        // Radiation-hardened digiBaseRH.rbf size (74,474 B -> 2 chunks).
        let std_rbf = synthetic_rbf(166_965, 31);
        let rh_rbf = synthetic_rbf(74_474, 17);
        let tmp_dir = setup_temp_rbf_dir(&std_rbf, &rh_rbf);
        let source = FpgaSource::Directory(tmp_dir.0.clone());

        let rh_shared = SharedUsbMock::new(
            MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::RadiationHardened)
                .with_serial("RH-COLD"),
        );
        let rh_dev = DigiBaseUsb::connect_transport(rh_shared.clone(), Some(&source))
            .await
            .unwrap();
        assert_eq!(rh_dev.variant(), DigiBaseUsbVariant::RadiationHardened);
        assert_eq!(rh_dev.serial_number(), Some("RH-COLD"));

        let mock = rh_shared.lock().await;
        assert!(mock.is_fpga_configured());
        assert_eq!(mock.fpga_bitstream_received(), rh_rbf.as_slice());
        assert_eq!(mock.fpga_hardware_reset_count(), 1);
        let exchanges = mock.exchanges().to_vec();
        drop(mock);

        // Initial IsFPGAConfigured (0x06): RH opposite polarity rx[0] == 1 -> unconfigured
        let ex0 = exchanges.first().unwrap();
        assert_eq!(ex0.pipe, UsbPipe::FullSpeed);
        assert_eq!(ex0.framing, UsbFraming::UsbDialogPadByte);
        assert_eq!(ex0.tx, vec![0x06, 0x00, 0x02, 0x00]);
        assert_eq!(ex0.rx, vec![0x01, 0x00]);

        // InitFPGA (0x04) on FullSpeed + UsbDialogPadByte
        let ex1 = exchanges.get(1).expect("missing RH InitFPGA exchange");
        assert_eq!(ex1.pipe, UsbPipe::FullSpeed);
        assert_eq!(ex1.framing, UsbFraming::UsbDialogPadByte);
        assert_eq!(ex1.tx, vec![0x04, 0x00, 0x02, 0x00]);

        // 2 LoadFPGA (0x05) chunks with 4-byte [0x05, 0x00, 0x02, 0x00] header on FullSpeed + SendCommandZlp
        let load_chunks: Vec<_> = exchanges
            .iter()
            .filter(|ex| ex.tx.first() == Some(&OPCODE_LOAD_FPGA))
            .collect();
        assert_eq!(load_chunks.len(), 2);
        assert_eq!(load_chunks.first().unwrap().tx.len(), 4 + FPGA_CHUNK_MAX);
        assert_eq!(
            load_chunks.get(1).map(|chunk| chunk.tx.len()),
            Some(4 + (74_474 - FPGA_CHUNK_MAX))
        );
        for chunk in load_chunks {
            assert_eq!(chunk.pipe, UsbPipe::FullSpeed);
            assert_eq!(chunk.framing, UsbFraming::SendCommandZlp);
            assert_eq!(
                chunk.tx.get(0..4),
                Some([0x05, 0x00, 0x02, 0x00].as_slice())
            );
        }

        // Post-load IsFPGAConfigured (0x06): RH opposite polarity rx[0] == 0 -> configured
        let post_check = exchanges
            .iter()
            .skip(2)
            .find(|ex| ex.tx == vec![0x06, 0x00, 0x02, 0x00])
            .expect("missing post-load RH 0x06 verification");
        assert_eq!(post_check.rx, vec![0x00, 0x00]);

        // HardwareResetFPGA (0x11) issued on FullSpeed + UsbDialogPadByte
        assert!(exchanges.iter().any(|ex| {
            ex.pipe == UsbPipe::FullSpeed
                && ex.framing == UsbFraming::UsbDialogPadByte
                && ex.tx == vec![0x11, 0x00, 0x02, 0x00]
        }));

        // Cold-boot init ends with RH ClearData (0x04, 1 byte on HighSpeed)
        let clear = exchanges.last().unwrap();
        assert_eq!(clear.pipe, UsbPipe::HighSpeed);
        assert_eq!(clear.tx, vec![0x04]);
    }

    #[tokio::test]
    async fn fpga_upload_exact_64_byte_tx_boundary_uses_send_command_zlp() {
        // Standard: 63-byte payload + 1-byte header = 64 bytes -> tx.len() % 64 == 0
        let std_shared = SharedUsbMock::new(MockUsbTransport::new_unconfigured(
            DigiBaseUsbVariant::Standard,
        ));
        let std_bs = FpgaBitstream::from_bytes(vec![0x5A; 63]).unwrap();
        let _std = DigiBaseUsb::connect_transport(
            std_shared.clone(),
            Some(&FpgaSource::Bitstream(std_bs)),
        )
        .await
        .unwrap();
        {
            let exchanges = std_shared.lock().await.exchanges().to_vec();
            let load = exchanges
                .iter()
                .find(|ex| ex.tx.first() == Some(&0x05))
                .unwrap();
            assert_eq!(load.tx.len(), 64);
            assert_eq!(load.pipe, UsbPipe::FullSpeed);
            assert_eq!(load.framing, UsbFraming::SendCommandZlp);
        }

        // RH: 60-byte payload + 4-byte header = 64 bytes -> tx.len() % 64 == 0
        let rh_shared = SharedUsbMock::new(MockUsbTransport::new_unconfigured(
            DigiBaseUsbVariant::RadiationHardened,
        ));
        let rh_bs = FpgaBitstream::from_bytes(vec![0xA5; 60]).unwrap();
        let _rh =
            DigiBaseUsb::connect_transport(rh_shared.clone(), Some(&FpgaSource::Bitstream(rh_bs)))
                .await
                .unwrap();
        {
            let exchanges = rh_shared.lock().await.exchanges().to_vec();
            let load = exchanges
                .iter()
                .find(|ex| ex.tx.first() == Some(&0x05))
                .unwrap();
            assert_eq!(load.tx.len(), 64);
            assert_eq!(load.pipe, UsbPipe::FullSpeed);
            assert_eq!(load.framing, UsbFraming::SendCommandZlp);
        }
    }

    #[tokio::test]
    async fn hot_non_destructive_attach_preserves_live_hv_and_running_acquisition() {
        for variant in [
            DigiBaseUsbVariant::Standard,
            DigiBaseUsbVariant::RadiationHardened,
        ] {
            let mut mock = MockUsbTransport::new(variant);
            // Simulate active HV (800 V -> raw 640 = 0x0280) and running acquisition.
            if let Some(ctrl) = mock.hardware_state_mut().first_mut() {
                *ctrl |= CTRL_HV_EN | CTRL_START;
            }
            if let Some(status) = mock.hardware_state_mut().get_mut(1) {
                *status |= STATUS_RUNNING;
            }
            if let Some(hv_dst) = mock.hardware_state_mut().get_mut(42..44) {
                hv_dst.copy_from_slice(&640_u16.to_le_bytes());
            }

            let shared = SharedUsbMock::new(mock);
            let dummy_source =
                FpgaSource::Bitstream(FpgaBitstream::from_bytes(vec![0xFF; 128]).unwrap());
            let dev = DigiBaseUsb::connect_transport(shared.clone(), Some(&dummy_source))
                .await
                .unwrap();

            // Must NOT have sent InitFPGA (0x04 on FS), LoadFPGA (0x05), or SetHardwareState (0x00).
            {
                let mock_guard = shared.lock().await;
                let bitstream_len = mock_guard.fpga_bitstream_received().len();
                let exchanges = mock_guard.exchanges().to_vec();
                drop(mock_guard);

                assert_eq!(bitstream_len, 0);
                assert!(!exchanges.iter().any(|ex| ex.tx.first() == Some(&0x05)));
                assert!(!exchanges.iter().any(|ex| ex.tx.first() == Some(&0x00)));
            }

            // Live HV and active acquisition remain undisturbed.
            let status = dev.acquisition().status().await.unwrap();
            assert!(status.is_running());
            let hv = dev.hv().status().await.unwrap();
            assert!(hv.enabled);
            assert!((hv.target_volts - 800.0).abs() < 1e-6_f64);
        }
    }

    #[tokio::test]
    async fn unconfigured_cold_handle_fails_fast_until_explicit_fpga_load() {
        let shared = SharedUsbMock::new(MockUsbTransport::new_unconfigured(
            DigiBaseUsbVariant::RadiationHardened,
        ));
        let dev = DigiBaseUsb::connect_transport(shared.clone(), None)
            .await
            .unwrap();

        assert!(!dev.fpga().is_configured().await.unwrap());
        shared.lock().await.clear_exchanges();

        // Every MCA/state command fails fast with FpgaNotConfigured and issues ZERO USB traffic.
        assert!(matches!(
            dev.hv().status().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            dev.acquisition().start().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            dev.amp().fine_gain().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            dev.state().refresh().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert_eq!(shared.lock().await.exchanges().len(), 0);

        // Explicit fpga().load() configures SRAM and unlocks MCA operations.
        let bs = FpgaBitstream::from_bytes(synthetic_rbf(1024, 13)).unwrap();
        dev.fpga().load(&bs).await.unwrap();
        assert!(dev.fpga().is_configured().await.unwrap());
        assert!(!dev.acquisition().status().await.unwrap().is_running());
    }

    #[tokio::test]
    async fn rmw_coherence_preserves_counters_and_clears_stale_start_on_preset_expiry() {
        let shared = SharedUsbMock::new(MockUsbTransport::new(DigiBaseUsbVariant::Standard));
        let dev = DigiBaseUsb::connect_transport(shared.clone(), None)
            .await
            .unwrap();

        dev.acquisition().start().await.unwrap();
        assert!(dev.acquisition().status().await.unwrap().is_running());

        // Simulate autonomous hardware counter advance (LT=150 ticks=3.0s, RT=160 ticks=3.2s)
        // and preset expiry (hardware clears Status bit 0 while Control bit 1 remains stale-high).
        {
            let mut mock_guard = shared.lock().await;
            if let Some(status) = mock_guard.hardware_state_mut().get_mut(1) {
                *status &= !STATUS_RUNNING;
            }
            if let Some(lt_dst) = mock_guard.hardware_state_mut().get_mut(28..32) {
                lt_dst.copy_from_slice(&150_u32.to_le_bytes());
            }
            if let Some(rt_dst) = mock_guard.hardware_state_mut().get_mut(36..40) {
                rt_dst.copy_from_slice(&160_u32.to_le_bytes());
            }
            mock_guard.clear_exchanges();
        }

        // Perform an unrelated typed setter (ULD = 900).
        dev.amp().set_uld(900).await.unwrap();

        // Verify wire RMW cleared stale CTRL_START (bit 1) before writing SetHardwareState (0x00),
        // and that hardware counters remained intact and acquisition stayed stopped.
        {
            let exchanges = shared.lock().await.exchanges().to_vec();
            let set_ex = exchanges
                .iter()
                .find(|ex| ex.tx.first() == Some(&0x00))
                .expect("expected SetHardwareState");
            assert_eq!(set_ex.tx.get(1).copied().unwrap() & CTRL_START, 0);
        }

        let status = dev.acquisition().status().await.unwrap();
        assert!(!status.is_running());
        assert_eq!(status.live_time, Duration::from_secs(3));
        assert_eq!(status.real_time, Duration::from_millis(3200));
        assert_eq!(dev.amp().uld().await.unwrap(), 900);
    }

    #[tokio::test]
    async fn hv_status_control2_bit2_latch_and_10bit_split_hv_actual() {
        let shared = SharedUsbMock::new(MockUsbTransport::new(DigiBaseUsbVariant::Standard));
        let dev = DigiBaseUsb::connect_transport(shared.clone(), None)
            .await
            .unwrap();

        // Target 1000 V (raw 800), enable HV, and inject a 10-bit ADC readback with non-zero MSBs:
        // raw10 = 0x0325 = 805 -> 805 * 1.25 = 1006.25 V (low8 = 0x25, hi2 = 0x03 in Status bits 5..6).
        let outcome = dev.hv().set_target(1000.6).await.unwrap();
        assert!(outcome.is_rounded());
        assert!((outcome.applied - 1000.0).abs() < 1e-6_f64);
        dev.hv().set_enabled(true).await.unwrap();

        {
            let mut mock_guard = shared.lock().await;
            mock_guard.set_hv_actual_raw(Some(0x0325));
            mock_guard.clear_exchanges();
        }

        let hv = dev.hv().status().await.unwrap();
        assert!(hv.enabled);
        assert_eq!(hv.polarity, Some(Polarity::Positive));
        assert!((hv.target_volts - 1000.0).abs() < 1e-6_f64);
        // SHOW_HV_ACTUAL rounding: floor(805 * 1.25 + 0.5) = 1006.0 V
        assert!((hv.actual_volts - 1006.0).abs() < 1e-6_f64);
        let cached = dev.state().cached().await.unwrap();
        assert_eq!(cached.hv_actual_raw10(), 0x0325);
        assert!((cached.hv_actual_volts_raw() - 1006.25).abs() < 1e-6_f64);

        // Verify wire Control2 bit 2 (0x04) low -> high rising edge latch.
        let mock_guard = shared.lock().await;
        let exchanges = mock_guard.exchanges().to_vec();
        let hw_state = *mock_guard.hardware_state();
        drop(mock_guard);

        let set_writes: Vec<_> = exchanges
            .iter()
            .filter(|ex| ex.tx.first() == Some(&0x00))
            .collect();
        assert!(set_writes.len() >= 2);
        // tx[77] is HardwareState byte 76 (Control2)
        assert_eq!(
            set_writes.first().unwrap().tx.get(77).copied().unwrap() & CTRL2_HV_READ_LATCH,
            0
        );
        assert_eq!(
            set_writes
                .get(1)
                .and_then(|ex| ex.tx.get(77))
                .copied()
                .map(|byte| byte & CTRL2_HV_READ_LATCH),
            Some(CTRL2_HV_READ_LATCH)
        );
        // Verify split encoding in mock state: low8 at byte 3, hi2 in Status (byte 1) bits 5..6
        assert_eq!(hw_state.get(3).copied(), Some(0x25));
        assert_eq!((hw_state.get(1).copied().unwrap() >> 5_u32) & 0x03, 0x03);
    }

    #[tokio::test]
    async fn fine_gain_lld_preservation_rounding_and_clear_data_standard_vs_rh() {
        // 1) Standard: LLD preservation + fine gain rounding + ClearData (0x02, 4097 B FS)
        let std_shared = SharedUsbMock::new(MockUsbTransport::new(DigiBaseUsbVariant::Standard));
        let std_dev = DigiBaseUsb::connect_transport(std_shared.clone(), None)
            .await
            .unwrap();

        std_dev.amp().set_fine_gain(0.5).await.unwrap();
        std_dev.amp().set_lld(100).await.unwrap();
        assert_eq!(std_dev.amp().lld().await.unwrap(), 100);

        // Non-exact fine gain triggers RoundedOutcome::is_rounded() while preserving user LLD = 100.
        let rounded = std_dev.amp().set_fine_gain(0.750_005).await.unwrap();
        assert!(rounded.is_rounded());
        assert!((rounded.applied - 0.75).abs() < 2e-5_f64);
        assert_eq!(std_dev.amp().lld().await.unwrap(), 100);

        // Exact power-of-two fraction is not rounded.
        let exact = std_dev.amp().set_fine_gain(1.0).await.unwrap();
        assert!(!exact.is_rounded());
        assert_eq!(std_dev.amp().lld().await.unwrap(), 100);

        // Out-of-range fine gain returns Err(InvalidParameter).
        assert!(matches!(
            std_dev.amp().set_fine_gain(1.5).await,
            Err(DigiBaseError::InvalidParameter { .. })
        ));

        // Standard ClearData sends 4097-byte [0x02, 0x00..] on FullSpeed.
        {
            let mut mock_guard = std_shared.lock().await;
            mock_guard.set_pha_channel(42, 999);
            mock_guard.clear_exchanges();
        }
        std_dev.acquisition().clear_data().await.unwrap();
        {
            let mock_guard = std_shared.lock().await;
            let ch42 = mock_guard.pha_memory().get(42).copied();
            let exchanges = mock_guard.exchanges().to_vec();
            drop(mock_guard);

            assert_eq!(ch42, Some(0));
            let clear = exchanges
                .iter()
                .find(|ex| ex.tx.first() == Some(&0x02))
                .expect("expected Standard 0x02 ClearData");
            assert_eq!(clear.pipe, UsbPipe::FullSpeed);
            assert_eq!(clear.tx.len(), 4097);
        }

        // 2) RH: ClearData sends 1-byte [0x04] on HighSpeed.
        let rh_shared =
            SharedUsbMock::new(MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened));
        let rh_dev = DigiBaseUsb::connect_transport(rh_shared.clone(), None)
            .await
            .unwrap();
        {
            let mut mock_guard = rh_shared.lock().await;
            mock_guard.set_pha_channel(42, 777);
            mock_guard.clear_exchanges();
        }
        rh_dev.acquisition().clear_data().await.unwrap();
        {
            let mock_guard = rh_shared.lock().await;
            let ch42 = mock_guard.pha_memory().get(42).copied();
            let exchanges = mock_guard.exchanges().to_vec();
            drop(mock_guard);

            assert_eq!(ch42, Some(0));
            let clear = exchanges
                .iter()
                .find(|ex| ex.pipe == UsbPipe::HighSpeed && ex.tx == vec![0x04])
                .expect("expected RH 0x04 HS ClearData");
            assert_eq!(clear.tx.len(), 1);
        }
    }

    #[tokio::test]
    async fn pha_1024_and_subrange_spectrum_with_host_roi_bit31_overlay() {
        let shared = SharedUsbMock::new(MockUsbTransport::new(DigiBaseUsbVariant::Standard));
        {
            let mut mock_guard = shared.lock().await;
            for ch in 0..1024_u32 {
                mock_guard.set_pha_channel(usize::try_from(ch).unwrap(), ch * 5 + 1);
            }
            if let Some(lt_dst) = mock_guard.hardware_state_mut().get_mut(28..32) {
                lt_dst.copy_from_slice(&100_u32.to_le_bytes()); // 2.0s LT
            }
            if let Some(rt_dst) = mock_guard.hardware_state_mut().get_mut(36..40) {
                rt_dst.copy_from_slice(&125_u32.to_le_bytes()); // 2.5s RT
            }
        }
        let dev = DigiBaseUsb::connect_transport(shared.clone(), None)
            .await
            .unwrap();

        dev.rois().set_range(20, 4).await.unwrap();
        dev.rois().set_range(1020, 4).await.unwrap();

        let full = dev.acquisition().read_spectrum().await.unwrap();
        assert_eq!(full.start_channel, 0);
        assert_eq!(full.len(), 1024);
        assert_eq!(full.counts.get(20).copied(), Some(101));
        assert_eq!(full.roi_flags.get(20).copied(), Some(true));
        assert_eq!(full.roi_flags.get(19).copied(), Some(false));
        assert_eq!(full.roi_flags.get(1023).copied(), Some(true));
        assert_eq!(
            full.with_roi_bits().get(20).copied(),
            Some(0x0065 | ROI_BIT)
        );
        assert_eq!(full.with_roi_bits().get(19).copied(), Some(96));
        assert_eq!(full.live_time, Some(Duration::from_secs(2)));
        assert_eq!(full.real_time, Some(Duration::from_millis(2500)));

        let sub = dev.acquisition().read_spectrum_range(19, 6).await.unwrap();
        assert_eq!(sub.start_channel, 19);
        assert_eq!(sub.counts, vec![96, 101, 106, 111, 116, 121]);
        assert_eq!(sub.roi_flags, vec![false, true, true, true, true, false]);
    }

    #[tokio::test]
    async fn list_mode_floor_block_math_unchanged_memsize_skip_and_rh_empty_ack() {
        let shared =
            SharedUsbMock::new(MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened));
        let dev = DigiBaseUsb::connect_transport(shared.clone(), None)
            .await
            .unwrap();

        dev.acquisition()
            .set_mode(AcquisitionMode::List)
            .await
            .unwrap();

        // 1..16 words rejected.
        assert!(matches!(
            dev.acquisition().read_list_events(15).await,
            Err(DigiBaseError::InvalidParameter {
                name: "max_words",
                ..
            })
        ));

        // Queue 25 words; request 20 -> floors down to 1 block (16 words = 64 B), leaving 9 in FIFO.
        let queued: Vec<u32> = (1..=25_u32)
            .map(|idx| if idx % 5 == 0 { 0x8000_0000 | idx } else { idx })
            .collect();
        {
            let mut mock_guard = shared.lock().await;
            mock_guard.push_list_words(&queued);
            mock_guard.clear_exchanges();
        }

        let batch1 = dev.acquisition().read_list_events(20).await.unwrap();
        assert_eq!(batch1.len(), 16);
        assert_eq!(batch1.bytes_read, 64);
        assert_eq!(batch1.events.get(4).map(|ev| ev.raw()), Some(0x8000_0005));
        assert_eq!(batch1.events.get(4).map(|ev| ev.is_time_word()), Some(true));
        assert_eq!(shared.lock().await.list_fifo_len(), 9);
        // First call updated MemSize (64 -> 1): SetHardwareState (0x00) + GetData (0x80).
        {
            let exchanges = shared.lock().await.exchanges().to_vec();
            assert!(exchanges.iter().any(|ex| ex.tx.first() == Some(&0x00)));
            assert_eq!(exchanges.last().unwrap().tx, vec![0x80]);
        }

        // Second call with max_words = 31 (still floors to 1 block): MUST skip SetHardwareState (0x00)!
        shared.lock().await.clear_exchanges();
        let batch2 = dev.acquisition().read_list_events(31).await.unwrap();
        assert_eq!(batch2.len(), 9);
        {
            let exchanges = shared.lock().await.exchanges().to_vec();
            assert!(!exchanges.iter().any(|ex| ex.tx.first() == Some(&0x00)));
            assert_eq!(exchanges.len(), 1);
            let only_ex = exchanges.first().unwrap();
            assert_eq!(only_ex.pipe, UsbPipe::HighSpeed);
            assert_eq!(only_ex.tx, vec![0x80]);
        }

        // RH High-Speed empty FIFO synthetic [0x01] reply decodes cleanly as empty ListBatch.
        let mut state_bytes = digibase::transport::default_usb_hardware_state_bytes();
        if let Some(ctrl) = state_bytes.first_mut() {
            *ctrl &= !0x01; // List mode
        }
        if let Some(mem_dst) = state_bytes.get_mut(72..74) {
            mem_dst.copy_from_slice(&1_u16.to_le_bytes()); // MemSize = 1
        }
        let mut state_rx = state_bytes.to_vec();
        state_rx.push(0x01);

        let scripted = ScriptedUsb::new(
            DigiBaseUsbVariant::RadiationHardened,
            vec![
                vec![0x00, 0x00], // IsFPGAConfigured (0x06): RH 0 = configured
                state_rx,         // GetHardwareState (0x01) during connect_transport
                vec![0x01],       // GetData (0x80) HS synthetic empty-FIFO ack
            ],
        );
        let rh_scripted = DigiBaseUsb::connect_transport(scripted, None)
            .await
            .unwrap();
        let empty_batch = rh_scripted
            .acquisition()
            .read_list_events(16)
            .await
            .unwrap();
        assert!(empty_batch.is_empty());
        assert_eq!(empty_batch.bytes_read, 0);
    }

    #[tokio::test]
    async fn insight_24bit_sign_extension_markers_rearm_and_rh_seu_version() {
        let shared =
            SharedUsbMock::new(MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened));
        {
            let mut mock_guard = shared.lock().await;
            mock_guard.set_seu_status(0x03);
            mock_guard.set_firmware_version(42);
        }
        let dev = DigiBaseUsb::connect_transport(shared.clone(), None)
            .await
            .unwrap();

        // RH SEU (0x13) and Version (0x12) + DeviceInfo
        let seu = dev.fpga().seu_status().await.unwrap();
        assert_eq!(seu, SeuStatus::new(0x03));
        assert!(seu.has_upset());
        assert_eq!(dev.fpga().firmware_version().await.unwrap(), Some(42));

        let info = dev.device_info().await.unwrap();
        assert_eq!(info.model, "digiBASE-RH");
        assert_eq!(info.firmware_version.as_deref(), Some("DBAS-042"));

        // Not-ready InSight returns CommandRejected(0, 0x80)
        assert!(matches!(
            dev.insight().read_waveform().await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 0,
                micro_code: 0x80
            })
        ));

        // Load 256 samples testing positive, negative, boundary sign-extension, and bit-23 markers.
        let mut raw = vec![0_u32; 256];
        let sample_prefix = [
            0x0000_0050, // +80, marker = false
            0x0080_0050, // +80, marker = true
            0x007F_FFB0, // -80, marker = false
            0x00FF_FFB0, // -80, marker = true
            0x003F_FFFF, // +4_194_303, marker = false
            0x00C0_0000, // -4_194_304, marker = true
        ];
        if let Some(dst) = raw.get_mut(..sample_prefix.len()) {
            dst.copy_from_slice(&sample_prefix);
        }
        {
            let mut mock_guard = shared.lock().await;
            mock_guard.set_insight_samples(&raw);
            mock_guard.clear_exchanges();
        }

        let wfm = dev.insight().read_waveform().await.unwrap();
        assert_eq!(wfm.len(), 256);
        assert_eq!(
            wfm.samples.get(0..6),
            Some(
                [
                    80_i32,
                    80_i32,
                    -80_i32,
                    -80_i32,
                    0x003F_FFFF_i32,
                    -0x0040_0000_i32
                ]
                .as_slice()
            )
        );
        assert_eq!(
            wfm.markers.get(0..6),
            Some([false, true, false, true, false, true].as_slice())
        );
        assert_eq!(wfm.raw_words.get(0..6), raw.get(0..6));

        // Verify opcode 0x03 followed by ArmInsight (InSightCtl bit 5 low -> refresh -> high).
        let exchanges = shared.lock().await.exchanges().to_vec();
        assert_eq!(exchanges.first().map(|ex| &ex.tx), Some(&vec![0x01]));
        assert_eq!(exchanges.get(1).map(|ex| &ex.tx), Some(&vec![0x03]));
        let ex2 = exchanges.get(2).expect("missing InSight clear-arm write");
        assert_eq!(ex2.tx.first().copied(), Some(0x00));
        assert_eq!(ex2.tx.get(6).copied().unwrap() & INSIGHT_ARM_WFM, 0);
        assert_eq!(exchanges.get(3).map(|ex| &ex.tx), Some(&vec![0x01]));
        let ex4 = exchanges.get(4).expect("missing InSight re-arm write");
        assert_eq!(ex4.tx.first().copied(), Some(0x00));
        assert_eq!(
            ex4.tx.get(6).copied().unwrap() & INSIGHT_ARM_WFM,
            INSIGHT_ARM_WFM
        );
    }
}
