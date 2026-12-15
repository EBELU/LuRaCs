#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]

//! Cross-crate integration regression suite for `RunManager` + `luracs-clients`.
//!
//! Pins:
//! 1. Zombie device replacement on reconnect after fatal `PollFailed`
//! 2. Concurrent duplicate `addr_key` deduplication
//! 3. `DeviceConnected` + `DeviceSpectrumRequested` ordering before first `SpectrumUpdated`
//! 4. Live `Category::Scanning` `PollConfig` propagation
//! 5. Bounded `RunManager::shutdown()` cancellation while a device is mid-reconnect
//! 6. `DeviceEvent::CommandFailed` -> `RunManagerEvent::DeviceError` propagation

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
    RunManagerEvent, SaveFn, Settings, SharedSettingsExt, SpectrogramManager, SpectrumManager,
};
use ndarray::Array1;

// ---------------------------------------------------------------------------
// 5. Bounded RunManager::shutdown() cancellation while mid-reconnect
// ---------------------------------------------------------------------------

struct BlockingReconnectLink {
    in_reconnect: Arc<AtomicBool>,
    policy: ReconnectPolicy,
}

struct DroppingDriver {
    name: String,
}

// ---------------------------------------------------------------------------
// 6. DeviceEvent::CommandFailed -> RunManagerEvent::DeviceError propagation
// ---------------------------------------------------------------------------

struct FailingResetDriver {
    name: String,
}

// ---------------------------------------------------------------------------
// 1. Zombie device replacement on reconnect after fatal PollFailed
// ---------------------------------------------------------------------------

struct ZombieDriver {
    name: String,
    fail_fatally: bool,
}

fn poll_until(
    rm: &mut RunManager,
    timeout: Duration,
    mut pred: impl FnMut(&[RunManagerEvent]) -> bool,
) -> Vec<RunManagerEvent> {
    let deadline = Instant::now() + timeout;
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
                in_reconnect: Arc::clone(&in_reconnect_cb),
                policy: ReconnectPolicy::network_default(),
            }),
        })
    });

    let mut rm = RunManager::new(
        8,
        PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        },
    )
    .unwrap();

    let h = rm.add_device(
        DeviceAddress::Other("reconnecting-dev".into()),
        DeviceKind::Custom("RegMidReconnect".into()),
        ConnectionType::Network,
    );
    rm.runtime_handle().block_on(h).unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    while !in_reconnect.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        in_reconnect.load(Ordering::SeqCst),
        "device runner never entered link.reconnect()"
    );

    let t0 = Instant::now();
    rm.shutdown();
    let elapsed = t0.elapsed();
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
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        },
    )
    .unwrap();

    let h = rm.add_device(
        DeviceAddress::Other("cmd-fail-dev".into()),
        DeviceKind::Custom("RegCmdFail".into()),
        ConnectionType::Usb,
    );
    rm.runtime_handle().block_on(h).unwrap();

    rm.send_device_command("cmd-fail-dev", DeviceCommand::ResetSpectrum);

    let evs = poll_until(&mut rm, Duration::from_secs(2), |evs| {
        evs.iter().any(|e| {
            matches!(
                e,
                RunManagerEvent::DeviceError { name, error }
                    if name == "cmd-fail-dev" && error.contains("reset rejected by hardware")
            )
        })
    });

    assert!(
        evs.iter().any(|e| matches!(
            e,
            RunManagerEvent::DeviceError { name, error }
                if name == "cmd-fail-dev" && error.contains("reset rejected by hardware")
        )),
        "expected DeviceError from CommandFailed, got {evs:?}"
    );

    rm.shutdown();
}

// ---------------------------------------------------------------------------
// 2. Concurrent duplicate addr_key dedup
// ---------------------------------------------------------------------------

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
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        },
    )
    .unwrap();

    let addr = DeviceAddress::Other("dedup-dev".into());
    let handles: Vec<_> = (0..5)
        .map(|_| {
            rm.add_device(
                addr.clone(),
                DeviceKind::Custom("RegDedup".into()),
                ConnectionType::Network,
            )
        })
        .collect();

    rm.runtime_handle().block_on(async {
        for h in handles {
            h.await.unwrap();
        }
    });

    assert_eq!(
        connect_count.load(Ordering::SeqCst),
        1,
        "concurrent duplicate addr_key must only invoke connect once"
    );
    assert_eq!(rm.list_devices(), vec!["dedup-dev".to_string()]);

    let evs = rm.poll();
    let connected_count = evs
        .iter()
        .filter(|e| matches!(e, RunManagerEvent::DeviceConnected { name } if name == "dedup-dev"))
        .count();
    assert_eq!(connected_count, 1);

    rm.shutdown();
}

// ---------------------------------------------------------------------------
// 3. DeviceConnected + DeviceSpectrumRequested ordering before SpectrumUpdated
// ---------------------------------------------------------------------------

#[test]
fn regression_device_connected_and_spectrum_requested_before_first_spectrum_updated() {
    let mut rm = RunManager::new(
        8,
        PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        },
    )
    .unwrap();

    let h = rm.add_device(
        DeviceAddress::Other("OrderMock".into()),
        DeviceKind::Mock,
        ConnectionType::Usb,
    );
    rm.runtime_handle().block_on(h).unwrap();

    let evs = poll_until(&mut rm, Duration::from_secs(2), |evs| {
        evs.iter().any(
            |e| matches!(e, RunManagerEvent::SpectrumUpdated { name, .. } if name == "OrderMock"),
        )
    });

    let idx_connected = evs.iter().position(
        |e| matches!(e, RunManagerEvent::DeviceConnected { name } if name == "OrderMock"),
    );
    let idx_spec_req = evs.iter().position(|e| {
        matches!(
            e,
            RunManagerEvent::DeviceSpectrumRequested { device_name, .. } if device_name == "OrderMock"
        )
    });
    let idx_spec_upd = evs.iter().position(
        |e| matches!(e, RunManagerEvent::SpectrumUpdated { name, .. } if name == "OrderMock"),
    );

    let (Some(ic), Some(ir), Some(iu)) = (idx_connected, idx_spec_req, idx_spec_upd) else {
        panic!("missing expected lifecycle events: {evs:?}");
    };
    assert!(
        ic < iu && ir < iu,
        "DeviceConnected ({ic}) and DeviceSpectrumRequested ({ir}) must precede first SpectrumUpdated ({iu})"
    );

    rm.shutdown();
}

// ---------------------------------------------------------------------------
// 4. Live Category::Scanning PollConfig propagation
// ---------------------------------------------------------------------------

#[test]
fn regression_live_scanning_poll_config_propagation() {
    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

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
        let mut s = settings.write_settings();
        s.update(
            Category::Scanning,
            "update_loop_delay_s",
            serde_json::json!(0.15),
        )
        .unwrap();
        s.update(
            Category::Scanning,
            "spectrum_update_delay_s",
            serde_json::json!(0.45),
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
    assert!((cfg.update_loop_delay - 0.15).abs() < 1e-9);
    assert!((cfg.spectrum_update_delay - 0.45).abs() < 1e-9);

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
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        },
    )
    .unwrap();

    let addr = DeviceAddress::Other("zombie-dev".into());
    let h1 = rm.add_device(
        addr.clone(),
        DeviceKind::Custom("RegZombie".into()),
        ConnectionType::Network,
    );
    rm.runtime_handle().block_on(h1).unwrap();

    // Wait for fatal PollFailed -> DeviceError and runner exit.
    let evs1 = poll_until(&mut rm, Duration::from_secs(2), |evs| {
        evs.iter()
            .any(|e| matches!(e, RunManagerEvent::DeviceError { name, error } if name == "zombie-dev" && error.contains("fatal hardware fault")))
    });
    assert!(
        evs1.iter().any(|e| matches!(
            e,
            RunManagerEvent::DeviceError { name, error }
                if name == "zombie-dev" && error.contains("fatal hardware fault")
        )),
        "expected fatal PollFailed error, got {evs1:?}"
    );

    // Re-adding the same address once runner teardown finishes must replace the zombie entry.
    let deadline = Instant::now() + Duration::from_secs(2);
    while attempts.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
        let h2 = rm.add_device(
            addr.clone(),
            DeviceKind::Custom("RegZombie".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(h2).unwrap();
        if attempts.load(Ordering::SeqCst) < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    let evs2 = poll_until(&mut rm, Duration::from_secs(2), |evs| {
        evs.iter().any(|e| {
            matches!(
                e,
                RunManagerEvent::RealTimeUpdated { name, data }
                    if name == "zombie-dev" && (data.cps - 42.0).abs() < 1e-6
            )
        })
    });
    assert!(
        evs2.iter().any(|e| matches!(
            e,
            RunManagerEvent::DeviceConnected { name } if name == "zombie-dev"
        )),
        "expected replacement DeviceConnected, got {evs2:?}"
    );
    assert!(
        evs2.iter().any(|e| matches!(
            e,
            RunManagerEvent::RealTimeUpdated { name, data }
                if name == "zombie-dev" && (data.cps - 42.0).abs() < 1e-6
        )),
        "expected healthy telemetry after zombie replacement, got {evs2:?}"
    );

    rm.shutdown();
}

#[async_trait]
impl DeviceLink for BlockingReconnectLink {
    fn address_name(&self) -> &str {
        "MOCK:BlockingReconnect"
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
            model: "RegMidReconnect".to_string(),
            kind: DeviceKind::Custom("RegMidReconnect".to_string()),
            channels: 16,
            connection_type: ConnectionType::Network,
            supported_settings: Vec::new(),
            settings_schema: Vec::new(),
        }
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        Err(DeviceError::Link(LinkError::Disconnected(
            "link dropped".to_string(),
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
            model: "RegCmdFail".to_string(),
            kind: DeviceKind::Custom("RegCmdFail".to_string()),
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
            live_time: 1.0,
            ..Default::default()
        })
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        Ok(WrappedStatusPackage::default())
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        Err(DeviceError::Hardware(
            "reset rejected by hardware".to_string(),
        ))
    }
}

#[async_trait]
impl DeviceDriver for ZombieDriver {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            name: self.name.clone(),
            model: "RegZombie".to_string(),
            kind: DeviceKind::Custom("RegZombie".to_string()),
            channels: 16,
            connection_type: ConnectionType::Network,
            supported_settings: Vec::new(),
            settings_schema: Vec::new(),
        }
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        if self.fail_fatally {
            Err(DeviceError::Hardware("fatal hardware fault".to_string()))
        } else {
            Ok(WrappedRealTimePackage {
                cps: 42.0,
                dr: 0.42,
                ..Default::default()
            })
        }
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        Ok(WrappedSpectrumPackage {
            y_axis: Array1::zeros(16),
            live_time: 1.0,
            ..Default::default()
        })
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        Ok(WrappedStatusPackage::default())
    }
}
