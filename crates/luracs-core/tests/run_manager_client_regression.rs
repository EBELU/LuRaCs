//! Cross-crate integration regression suite for `RunManager` + `luracs-clients`.
//!
//! Pins:
//! 1. Zombie device replacement on reconnect after fatal `PollFailed`
//! 2. Concurrent duplicate `addr_key` deduplication
//! 3. `DeviceConnected` + `DeviceSpectrumRequested` ordering before first `SpectrumUpdated`
//! 4. Live `Category::Scanning` `PollConfig` propagation
//! 5. Bounded `RunManager::shutdown()` cancellation while a device is mid-reconnect
//! 6. `DeviceEvent::CommandFailed` -> `RunManagerEvent::DeviceError` propagation

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use luracs_clients::link::{DeviceLink, LinkError, LinkStatus, MockLink, ReconnectPolicy};
    use luracs_clients::{
        CancelToken, ConnectedDriver, ConnectionType, DeviceAddress, DeviceCommand, DeviceDriver,
        DeviceError, DeviceInfo, DeviceKind, PollConfig, WrappedRealTimePackage,
        WrappedSpectrumPackage, WrappedStatusPackage, register_driver,
    };
    use luracs_core::theme::ColorScheme;
    use luracs_core::{
        Category, EventDispatcher, IoManager, PathOverrides, Paths, RoiManager, RunManager,
        RunManagerEvent, SaveFn, Settings, SharedSettingsExt as _, SpectrogramManager,
        SpectrumManager,
    };
    use ndarray::Array1;

    struct BlockingReconnectLink {
        address: String,
        in_reconnect: Arc<AtomicBool>,
        policy: ReconnectPolicy,
    }

    struct DroppingDriver {
        name: String,
    }

    struct FailingResetDriver {
        name: String,
    }

    struct TempDirGuard(std::path::PathBuf);

    struct ZombieDriver {
        fail_fatally: bool,
        name: String,
    }

    #[async_trait]
    impl DeviceLink for BlockingReconnectLink {
        fn address_name(&self) -> &str {
            &self.address
        }

        async fn close(&self) -> Result<(), LinkError> {
            Ok(())
        }

        async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
            self.in_reconnect.store(true, Ordering::SeqCst);
            tokio::select! {
                () = cancel.cancelled() => Err(LinkError::Disconnected("cancelled".into())),
                () = tokio::time::sleep(Duration::from_secs(60)) => Ok(()),
            }
        }

        fn reconnect_policy(&self) -> &ReconnectPolicy {
            &self.policy
        }

        async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
            Ok(Vec::new())
        }

        async fn send(&self, _data: &[u8]) -> Result<(), LinkError> {
            Ok(())
        }

        fn status(&self) -> LinkStatus {
            LinkStatus::Disconnected
        }
    }

    #[async_trait]
    impl DeviceDriver for DroppingDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                name: self.name.clone(),
                model: "RegMidReconnect".to_owned(),
                kind: DeviceKind::Custom("RegMidReconnect".to_owned()),
                channels: 16,
                connection_type: ConnectionType::Network,
                supported_settings: Vec::new(),
                settings_schema: Vec::new(),
            }
        }

        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Err(DeviceError::Link(LinkError::Disconnected(
                "link dropped".to_owned(),
            )))
        }

        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage::default())
        }

        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
    }

    #[async_trait]
    impl DeviceDriver for FailingResetDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                name: self.name.clone(),
                model: "RegCmdFail".to_owned(),
                kind: DeviceKind::Custom("RegCmdFail".to_owned()),
                channels: 16,
                connection_type: ConnectionType::Usb,
                supported_settings: Vec::new(),
                settings_schema: Vec::new(),
            }
        }

        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Ok(WrappedRealTimePackage::default())
        }

        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(16),
                live_time: 1.0_f64,
                ..Default::default()
            })
        }

        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }

        async fn reset_spectrum(&self) -> Result<(), DeviceError> {
            Err(DeviceError::Hardware(
                "reset rejected by hardware".to_owned(),
            ))
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    #[async_trait]
    impl DeviceDriver for ZombieDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                name: self.name.clone(),
                model: "RegZombie".to_owned(),
                kind: DeviceKind::Custom("RegZombie".to_owned()),
                channels: 16,
                connection_type: ConnectionType::Network,
                supported_settings: Vec::new(),
                settings_schema: Vec::new(),
            }
        }

        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            if self.fail_fatally {
                Err(DeviceError::Hardware("fatal hardware fault".to_owned()))
            } else {
                Ok(WrappedRealTimePackage {
                    cps: 42.0_f64,
                    dr: 0.42_f64,
                    ..Default::default()
                })
            }
        }

        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(16),
                live_time: 1.0_f64,
                ..Default::default()
            })
        }

        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
    }

    fn poll_until(
        rm: &mut RunManager,
        timeout: Duration,
        mut pred: impl FnMut(&[RunManagerEvent]) -> bool,
    ) -> Vec<RunManagerEvent> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .expect("deadline overflow");
        let mut all = Vec::new();
        while Instant::now() < deadline {
            all.extend(rm.poll());
            if pred(&all) {
                return all;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        all.extend(rm.poll());
        all
    }

    #[test]
    fn regression_bounded_shutdown_cancels_mid_reconnect() {
        let in_reconnect = Arc::new(AtomicBool::new(false));
        let in_reconnect_cb = Arc::clone(&in_reconnect);
        register_driver("RegMidReconnect", move |addr, _conn| {
            Ok(ConnectedDriver {
                driver: Box::new(DroppingDriver {
                    name: addr.display_name(),
                }),
                link: Box::new(BlockingReconnectLink {
                    address: "MOCK:BlockingReconnect".to_owned(),
                    in_reconnect: Arc::clone(&in_reconnect_cb),
                    policy: ReconnectPolicy::network_default(),
                }),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
            },
        )
        .unwrap();

        let handle = rm.add_device(
            DeviceAddress::Other("reconnecting-dev".into()),
            DeviceKind::Custom("RegMidReconnect".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(handle).unwrap();

        let deadline = Instant::now()
            .checked_add(Duration::from_secs(2))
            .expect("deadline overflow");
        while !in_reconnect.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            in_reconnect.load(Ordering::SeqCst),
            "device runner never entered link.reconnect()"
        );

        let started = Instant::now();
        rm.shutdown();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "shutdown() took {elapsed:?} while device was mid-reconnect (expected < 2s)"
        );
    }

    #[test]
    fn regression_command_failed_propagates_to_run_manager_device_error() {
        register_driver("RegCmdFail", |addr, _conn| {
            Ok(ConnectedDriver {
                driver: Box::new(FailingResetDriver {
                    name: addr.display_name(),
                }),
                link: Box::new(MockLink::usb_mock("MOCK:RegCmdFail")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
            },
        )
        .unwrap();

        let handle = rm.add_device(
            DeviceAddress::Other("cmd-fail-dev".into()),
            DeviceKind::Custom("RegCmdFail".into()),
            ConnectionType::Usb,
        );
        rm.runtime_handle().block_on(handle).unwrap();

        rm.send_device_command("cmd-fail-dev", DeviceCommand::ResetSpectrum);

        let evs = poll_until(&mut rm, Duration::from_secs(2), |events| {
            events.iter().any(|ev| {
                matches!(
                    ev,
                    RunManagerEvent::DeviceError { name, error }
                        if name == "cmd-fail-dev" && error.contains("reset rejected by hardware")
                )
            })
        });

        assert!(
            evs.iter().any(|ev| matches!(
                ev,
                RunManagerEvent::DeviceError { name, error }
                    if name == "cmd-fail-dev" && error.contains("reset rejected by hardware")
            )),
            "expected DeviceError from CommandFailed, got {evs:?}"
        );

        rm.shutdown();
    }

    #[test]
    fn regression_concurrent_duplicate_addr_key_dedup() {
        let connect_count = Arc::new(AtomicUsize::new(0));
        let connect_cb = Arc::clone(&connect_count);
        register_driver("RegDedup", move |addr, _conn| {
            connect_cb.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(40));
            Ok(ConnectedDriver {
                driver: Box::new(ZombieDriver {
                    name: addr.display_name(),
                    fail_fatally: false,
                }),
                link: Box::new(MockLink::usb_mock("MOCK:RegDedup")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
            },
        )
        .unwrap();

        let addr = DeviceAddress::Other("dedup-dev".into());
        let handles: Vec<_> = std::iter::repeat_with(|| {
            rm.add_device(
                addr.clone(),
                DeviceKind::Custom("RegDedup".into()),
                ConnectionType::Network,
            )
        })
        .take(5)
        .collect();

        rm.runtime_handle().block_on(async {
            for handle in handles {
                handle.await.unwrap();
            }
        });

        assert_eq!(
            connect_count.load(Ordering::SeqCst),
            1,
            "concurrent duplicate addr_key must only invoke connect once"
        );
        assert_eq!(rm.list_devices(), vec!["dedup-dev".to_owned()]);

        let evs = rm.poll();
        let connected_count = evs
            .iter()
            .filter(
                |ev| matches!(ev, RunManagerEvent::DeviceConnected { name } if name == "dedup-dev"),
            )
            .count();
        assert_eq!(connected_count, 1);

        rm.shutdown();
    }

    #[test]
    fn regression_device_connected_and_spectrum_requested_before_first_spectrum_updated() {
        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
            },
        )
        .unwrap();

        let handle = rm.add_device(
            DeviceAddress::Other("OrderMock".into()),
            DeviceKind::Mock,
            ConnectionType::Usb,
        );
        rm.runtime_handle().block_on(handle).unwrap();

        let evs = poll_until(&mut rm, Duration::from_secs(2), |events| {
            events.iter().any(
                |ev| matches!(ev, RunManagerEvent::SpectrumUpdated { name, .. } if name == "OrderMock"),
            )
        });

        let idx_connected = evs.iter().position(
            |ev| matches!(ev, RunManagerEvent::DeviceConnected { name } if name == "OrderMock"),
        );
        let idx_spec_req = evs.iter().position(|ev| {
            matches!(
                ev,
                RunManagerEvent::DeviceSpectrumRequested { device_name, .. } if device_name == "OrderMock"
            )
        });
        let idx_spec_upd = evs.iter().position(
            |ev| matches!(ev, RunManagerEvent::SpectrumUpdated { name, .. } if name == "OrderMock"),
        );

        assert!(
            idx_connected.is_some() && idx_spec_req.is_some() && idx_spec_upd.is_some(),
            "missing expected lifecycle events: {evs:?}"
        );
        let idx_conn = idx_connected.expect("checked above");
        let idx_req = idx_spec_req.expect("checked above");
        let idx_upd = idx_spec_upd.expect("checked above");
        assert!(
            idx_conn < idx_upd && idx_req < idx_upd,
            "DeviceConnected ({idx_conn}) and DeviceSpectrumRequested ({idx_req}) must precede first SpectrumUpdated ({idx_upd})"
        );

        rm.shutdown();
    }

    #[test]
    fn regression_live_scanning_poll_config_propagation() {
        let dir_guard = TempDirGuard(
            std::env::temp_dir().join(format!("luracs_reg_scan_cfg_{}", std::process::id())),
        );
        let dir = &dir_guard.0;
        drop(std::fs::remove_dir_all(dir));
        std::fs::create_dir_all(dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Arc::new(std::sync::RwLock::new(
            Settings::builder()
                .headless(true)
                .paths(paths)
                .load_from_disk(false)
                .build()
                .unwrap(),
        ));

        let mut run_mgr = RunManager::from_settings(&settings.read_settings()).unwrap();
        let mut spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let mut roi_mgr = RoiManager::new();
        let mut sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io_mgr = IoManager::new(dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let mut dispatcher = EventDispatcher::new();

        {
            let mut guard = settings.write_settings();
            guard
                .update(
                    Category::Scanning,
                    "update_loop_delay_s",
                    serde_json::json!(0.15_f64),
                )
                .unwrap();
            guard
                .update(
                    Category::Scanning,
                    "spectrum_update_delay_s",
                    serde_json::json!(0.45_f64),
                )
                .unwrap();
        }

        dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            None,
            &settings,
        );

        let cfg = run_mgr.poll_config_get();
        assert!((cfg.update_loop_delay - 0.15_f64).abs() < 1e-9_f64);
        assert!((cfg.spectrum_update_delay - 0.45_f64).abs() < 1e-9_f64);

        run_mgr.shutdown();
    }

    #[test]
    fn regression_zombie_device_replaced_on_reconnect_after_fatal_poll_failed() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_cb = Arc::clone(&attempts);
        register_driver("RegZombie", move |addr, _conn| {
            let attempt = attempts_cb.fetch_add(1, Ordering::SeqCst);
            Ok(ConnectedDriver {
                driver: Box::new(ZombieDriver {
                    name: addr.display_name(),
                    fail_fatally: attempt == 0,
                }),
                link: Box::new(MockLink::usb_mock("MOCK:RegZombie")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
            },
        )
        .unwrap();

        let addr = DeviceAddress::Other("zombie-dev".into());
        let handle1 = rm.add_device(
            addr.clone(),
            DeviceKind::Custom("RegZombie".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(handle1).unwrap();

        let evs1 = poll_until(&mut rm, Duration::from_secs(2), |events| {
            events.iter().any(|ev| {
                matches!(
                    ev,
                    RunManagerEvent::DeviceError { name, error }
                        if name == "zombie-dev" && error.contains("fatal hardware fault")
                )
            })
        });
        assert!(
            evs1.iter().any(|ev| matches!(
                ev,
                RunManagerEvent::DeviceError { name, error }
                    if name == "zombie-dev" && error.contains("fatal hardware fault")
            )),
            "expected fatal PollFailed error, got {evs1:?}"
        );

        let deadline = Instant::now()
            .checked_add(Duration::from_secs(2))
            .expect("deadline overflow");
        while attempts.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            let handle2 = rm.add_device(
                addr.clone(),
                DeviceKind::Custom("RegZombie".into()),
                ConnectionType::Network,
            );
            rm.runtime_handle().block_on(handle2).unwrap();
            if attempts.load(Ordering::SeqCst) < 2 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        let evs2 = poll_until(&mut rm, Duration::from_secs(2), |events| {
            events.iter().any(|ev| {
                matches!(
                    ev,
                    RunManagerEvent::RealTimeUpdated { name, data }
                        if name == "zombie-dev" && (data.cps - 42.0_f64).abs() < 1e-6_f64
                )
            })
        });
        assert!(
            evs2.iter().any(|ev| matches!(
                ev,
                RunManagerEvent::DeviceConnected { name } if name == "zombie-dev"
            )),
            "expected replacement DeviceConnected, got {evs2:?}"
        );
        assert!(
            evs2.iter().any(|ev| matches!(
                ev,
                RunManagerEvent::RealTimeUpdated { name, data }
                    if name == "zombie-dev" && (data.cps - 42.0_f64).abs() < 1e-6_f64
            )),
            "expected healthy telemetry after zombie replacement, got {evs2:?}"
        );

        rm.shutdown();
    }
}
