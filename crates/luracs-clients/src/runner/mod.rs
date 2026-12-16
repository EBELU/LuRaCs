//! Isolated per-detector background supervision task.
//!
//! Runs one [`DeviceDriver`] and [`DeviceLink`] inside a panic-isolated Tokio task,
//! handling polling intervals, command dispatch, transient error tolerance, link
//! reconnection, and guaranteed teardown.

pub mod cancel;
pub mod events;

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::device_wrapper_base::{DeviceState, PollConfig};
use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{DeviceLink, LinkError};
pub use cancel::CancelToken;
pub use events::{DeviceCommand, DeviceEvent};

/// Consecutive transient errors (`LinkError::Timeout` / `DeviceError::Protocol`) tolerated
/// before escalating to link reconnection or fatal failure.
const MAX_CONSECUTIVE_TRANSIENT_ERRORS: u32 = 3;

/// Maximum time allowed for `driver.stop_acquisition()` during runner teardown.
const STOP_ACQUISITION_TIMEOUT: Duration = Duration::from_secs(2);

/// Public handle to an active, supervised detector task.
pub struct DeviceHandle {
    name: String,
    command_tx: mpsc::Sender<DeviceCommand>,
    cancel: CancelToken,
    join_handle: Option<JoinHandle<()>>,
}

/// The background supervisor engine for a single detector.
pub struct DeviceRunner {
    name: String,
    driver: Box<dyn DeviceDriver>,
    link: Box<dyn DeviceLink>,
    events_tx: mpsc::UnboundedSender<DeviceEvent>,
    command_rx: mpsc::Receiver<DeviceCommand>,
    config: Arc<RwLock<PollConfig>>,
    cancel: CancelToken,
}

enum ErrorOutcome {
    Reconnected,
    Cancelled,
    Fatal,
}

enum PollStep<T> {
    Value(T),
    TransientSkip,
    Reconnected,
    Cancelled,
    Fatal,
}

const fn is_transient_error(err: &DeviceError) -> bool {
    matches!(
        err,
        DeviceError::Link(LinkError::Timeout(_)) | DeviceError::Protocol(_)
    )
}

impl DeviceHandle {
    /// Cancels and aborts the runner task immediately without waiting for teardown.
    pub fn abort(&self) {
        self.cancel.cancel();
        if let Some(handle) = &self.join_handle {
            handle.abort();
        }
    }

    /// Returns `true` if the background runner task has already exited.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.join_handle
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }

    /// Returns the detector instance name owned by this runner.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Sends a [`DeviceCommand`] asynchronously to the supervised detector task.
    ///
    /// # Errors
    ///
    /// Returns [`mpsc::error::SendError`] if the runner task has already exited and
    /// dropped its command receiver.
    pub async fn send_command(
        &self,
        cmd: DeviceCommand,
    ) -> Result<(), mpsc::error::SendError<DeviceCommand>> {
        self.command_tx.send(cmd).await
    }

    /// Requests a graceful stop and awaits runner exit so the underlying link is released.
    pub async fn shutdown(mut self) {
        // INVARIANT: Enqueue `Shutdown` before triggering `cancel()` so a task parked on
        // command reception sees the explicit stop command, while a task blocked in I/O
        // or reconnect backoff still wakes immediately via the cancellation token.
        drop(self.command_tx.send(DeviceCommand::Shutdown).await);
        self.cancel.cancel();
        if let Some(handle) = self.join_handle.take() {
            drop(handle.await);
        }
    }

    /// Requests a graceful stop without waiting for the background task to finish.
    pub async fn stop(&self) {
        // INVARIANT: Send `Shutdown` before `cancel()` for the same reason as `shutdown()`.
        drop(self.command_tx.send(DeviceCommand::Shutdown).await);
        self.cancel.cancel();
    }

    /// Attempts to enqueue a [`DeviceCommand`] without blocking (for synchronous UI callers).
    ///
    /// # Errors
    ///
    /// Returns [`mpsc::error::TrySendError::Full`] if the 32-slot command queue is full,
    /// or [`mpsc::error::TrySendError::Closed`] if the runner task has exited.
    pub fn try_send_command(
        &self,
        cmd: DeviceCommand,
    ) -> Result<(), mpsc::error::TrySendError<DeviceCommand>> {
        self.command_tx.try_send(cmd)
    }
}

impl Drop for DeviceHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl DeviceRunner {
    async fn cleanup(&self, name: &str) {
        // INVARIANT: Always stop acquisition (bounded by `STOP_ACQUISITION_TIMEOUT`) BEFORE
        // closing the link so the stop command can still reach hardware without hanging teardown.
        match tokio::time::timeout(STOP_ACQUISITION_TIMEOUT, self.driver.stop_acquisition()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!(device = %name, "stop_acquisition failed during cleanup: {e}");
            }
            Err(_) => {
                tracing::warn!(
                    device = %name,
                    timeout = ?STOP_ACQUISITION_TIMEOUT,
                    "stop_acquisition timed out during cleanup"
                );
            }
        }
        if let Err(e) = self.link.close().await {
            tracing::warn!(device = %name, "link close failed during cleanup: {e}");
        }
    }

    async fn handle_command(&self, cmd: DeviceCommand, name: &str) -> bool {
        let cmd_name = cmd.label();
        let res = match cmd {
            DeviceCommand::ResetSpectrum => self.driver.reset_spectrum().await,
            DeviceCommand::StartAcquisition => self.driver.start_acquisition().await,
            DeviceCommand::StopAcquisition => self.driver.stop_acquisition().await,
            DeviceCommand::SetCalibration(coeffs) => self.driver.set_calibration(&coeffs).await,
            DeviceCommand::SetHvEnabled(enabled) => match self.driver.hv_control() {
                Some(hv) => hv.set_hv_enabled(enabled).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            DeviceCommand::SetHv(volts) => match self.driver.hv_control() {
                Some(hv) => hv.set_hv(volts).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            DeviceCommand::SetLld(lld) => match self.driver.hv_control() {
                Some(hv) => hv.set_lld(lld).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            DeviceCommand::SetUld(uld) => match self.driver.hv_control() {
                Some(hv) => hv.set_uld(uld).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            DeviceCommand::SetFineGain(gain) => match self.driver.hv_control() {
                Some(hv) => hv.set_fine_gain(gain).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            DeviceCommand::SetSetting { id, value } => {
                let apply_res = self.driver.apply_setting(&id, value).await;
                let event_res = match &apply_res {
                    Ok(()) => Ok(()),
                    Err(e) => Err(e.to_string()),
                };
                drop(self.events_tx.send(DeviceEvent::SettingApplyResult {
                    name: name.to_string(),
                    id: id.clone(),
                    result: event_res,
                }));
                if apply_res.is_ok() {
                    match self.driver.read_settings().await {
                        Ok(values) if !values.is_empty() => {
                            drop(self.events_tx.send(DeviceEvent::SettingsSnapshot {
                                name: name.to_string(),
                                values,
                            }));
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(
                                device = %name,
                                setting_id = %id,
                                "Failed to read settings back after SetSetting: {e}"
                            );
                        }
                    }
                }
                apply_res
            }
            DeviceCommand::RefreshSettings => match self.driver.read_settings().await {
                Ok(values) => {
                    drop(self.events_tx.send(DeviceEvent::SettingsSnapshot {
                        name: name.to_string(),
                        values,
                    }));
                    Ok(())
                }
                Err(e) => Err(e),
            },
            DeviceCommand::Shutdown => {
                tracing::info!(device = %name, "Detector received stop command");
                return false;
            }
        };
        if let Err(e) = res {
            tracing::warn!(device = %name, command = cmd_name, "Device command failed: {e}");
            drop(self.events_tx.send(DeviceEvent::CommandFailed {
                device: name.to_string(),
                command: cmd_name.to_string(),
                message: e.to_string(),
            }));
        }
        true
    }

    /// Handles an error during polling. Returns whether reconnection succeeded,
    /// cancellation interrupted recovery, or the runner must terminate fatally.
    async fn handle_error(&self, err: DeviceError, name: &str) -> ErrorOutcome {
        if self.cancel.is_cancelled() {
            return ErrorOutcome::Cancelled;
        }

        let is_recoverable = match &err {
            DeviceError::Link(link_err) => {
                link_err.is_recoverable() && self.link.reconnect_policy().is_reconnectable()
            }
            DeviceError::Protocol(_) => self.link.reconnect_policy().is_reconnectable(),
            _ => false,
        };

        if is_recoverable {
            tracing::warn!(device = %name, "Recoverable link drop detected, entering reconnect loop: {err}");

            drop(self.events_tx.send(DeviceEvent::DeviceStateUpdated {
                name: name.to_string(),
                state: DeviceState::Connecting,
            }));

            let policy = self.link.reconnect_policy().clone();
            let start_time = Instant::now();
            let mut on_reconnect_attempts: u32 = 0;

            loop {
                match self.link.reconnect(&self.cancel).await {
                    Ok(()) => {
                        tracing::info!(
                            device = %name,
                            "Link reconnected successfully, restoring driver state"
                        );
                        let on_reconnect_res = tokio::select! {
                            biased;
                            () = self.cancel.cancelled() => return ErrorOutcome::Cancelled,
                            res = self.driver.on_reconnect() => res,
                        };
                        match on_reconnect_res {
                            Ok(()) => {
                                drop(self.events_tx.send(DeviceEvent::Reconnected {
                                    name: name.to_string(),
                                }));
                                drop(self.events_tx.send(DeviceEvent::DeviceStateUpdated {
                                    name: name.to_string(),
                                    state: DeviceState::Connected,
                                }));
                                return ErrorOutcome::Reconnected;
                            }
                            Err(e) => {
                                if self.cancel.is_cancelled() {
                                    return ErrorOutcome::Cancelled;
                                }
                                let retryable = match &e {
                                    DeviceError::Link(link_err) => link_err.is_recoverable(),
                                    DeviceError::Protocol(_) => true,
                                    _ => false,
                                };
                                tracing::warn!(
                                    device = %name,
                                    attempt = on_reconnect_attempts + 1,
                                    "Driver on_reconnect failed: {e}"
                                );
                                let next_delay = if retryable {
                                    policy.next_attempt(on_reconnect_attempts, start_time.elapsed())
                                } else {
                                    None
                                };
                                on_reconnect_attempts += 1;
                                if let Some(delay) = next_delay {
                                    tokio::select! {
                                        biased;
                                        () = self.cancel.cancelled() => return ErrorOutcome::Cancelled,
                                        () = tokio::time::sleep(delay) => {}
                                    }
                                    continue;
                                }
                                let state = if retryable {
                                    DeviceState::ConnectionLost
                                } else {
                                    DeviceState::Error
                                };
                                tracing::error!(
                                    device = %name,
                                    "Driver on_reconnect failed permanently: {e}"
                                );
                                drop(self.events_tx.send(DeviceEvent::DeviceStateUpdated {
                                    name: name.to_string(),
                                    state,
                                }));
                                drop(self.events_tx.send(DeviceEvent::PollFailed {
                                    name: name.to_string(),
                                    state,
                                    reason: format!("on_reconnect failed: {e}"),
                                }));
                                return ErrorOutcome::Fatal;
                            }
                        }
                    }
                    Err(reconnect_err) => {
                        if self.cancel.is_cancelled() {
                            return ErrorOutcome::Cancelled;
                        }
                        tracing::error!(
                            device = %name,
                            "Reconnection failed or limits exhausted: {reconnect_err}"
                        );
                        drop(self.events_tx.send(DeviceEvent::DeviceStateUpdated {
                            name: name.to_string(),
                            state: DeviceState::ConnectionLost,
                        }));
                        drop(self.events_tx.send(DeviceEvent::PollFailed {
                            name: name.to_string(),
                            state: DeviceState::ConnectionLost,
                            reason: reconnect_err.to_string(),
                        }));
                        return ErrorOutcome::Fatal;
                    }
                }
            }
        }

        tracing::error!(device = %name, "Unrecoverable detector error: {err}");
        drop(self.events_tx.send(DeviceEvent::DeviceStateUpdated {
            name: name.to_string(),
            state: DeviceState::Error,
        }));
        drop(self.events_tx.send(DeviceEvent::PollFailed {
            name: name.to_string(),
            state: DeviceState::Error,
            reason: err.to_string(),
        }));
        ErrorOutcome::Fatal
    }

    async fn poll_step<T>(
        &self,
        result: Result<T, DeviceError>,
        name: &str,
        is_connected: &mut bool,
        consecutive_transient_errors: &mut u32,
    ) -> PollStep<T> {
        match result {
            Ok(val) => {
                if !*is_connected {
                    *is_connected = true;
                    drop(self.events_tx.send(DeviceEvent::DeviceStateUpdated {
                        name: name.to_string(),
                        state: DeviceState::Connected,
                    }));
                }
                PollStep::Value(val)
            }
            Err(e) => {
                // NOTE: 3-strike tolerance absorbs isolated USB/BLE/HTTP hiccups (timeouts or
                // single-frame decode glitches) without tearing down a healthy link; the counter
                // resets after any fully clean poll iteration.
                if is_transient_error(&e) {
                    *consecutive_transient_errors += 1;
                    if *consecutive_transient_errors <= MAX_CONSECUTIVE_TRANSIENT_ERRORS {
                        tracing::warn!(
                            device = %name,
                            consecutive = *consecutive_transient_errors,
                            max = MAX_CONSECUTIVE_TRANSIENT_ERRORS,
                            "Transient poll error tolerated: {e}"
                        );
                        return PollStep::TransientSkip;
                    }
                }
                *consecutive_transient_errors = 0;
                *is_connected = false;
                match self.handle_error(e, name).await {
                    ErrorOutcome::Reconnected => {
                        *is_connected = true;
                        PollStep::Reconnected
                    }
                    ErrorOutcome::Cancelled => PollStep::Cancelled,
                    ErrorOutcome::Fatal => PollStep::Fatal,
                }
            }
        }
    }

    async fn run(&mut self) {
        let name = self.name.clone();
        tracing::info!(device = %name, "Detector runner started");

        let events_tx = self.events_tx.clone();
        let send_event = move |ev: DeviceEvent| {
            drop(events_tx.send(ev));
        };

        // Runner is always spawned on an already-connected driver; only emit
        // `DeviceState::Connecting` if a subsequent poll error triggers reconnect recovery.
        let mut is_connected = true;
        let mut consecutive_transient_errors: u32 = 0;
        let mut loops_since_spectrum: usize = 0;
        let mut last_cfg = self
            .config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sanitized();
        let mut emit_stopped = false;

        'main: loop {
            if self.cancel.is_cancelled() || self.events_tx.is_closed() {
                emit_stopped = true;
                break;
            }

            let iter_start = Instant::now();

            loop {
                match self.command_rx.try_recv() {
                    Ok(cmd) => {
                        if !self.handle_command(cmd, &name).await {
                            emit_stopped = true;
                            break 'main;
                        }
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        tracing::info!(device = %name, "Command channel closed; stopping detector runner");
                        emit_stopped = true;
                        break 'main;
                    }
                }
            }

            if self.cancel.is_cancelled() || self.events_tx.is_closed() {
                emit_stopped = true;
                break;
            }

            let cfg = self
                .config
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sanitized();
            if (cfg.update_loop_delay - last_cfg.update_loop_delay).abs() > f64::EPSILON
                || (cfg.spectrum_update_delay - last_cfg.spectrum_update_delay).abs() > f64::EPSILON
            {
                last_cfg = cfg;
                loops_since_spectrum = 0;
            }

            let loop_delay = cfg.update_loop_delay;
            let spectrum_interval =
                ((cfg.spectrum_update_delay / loop_delay).ceil() as usize).max(1);
            let mut had_transient_error = false;

            // INVARIANT: All `tokio::select!` blocks in this loop use `biased;` with
            // `cancel.cancelled()` first so shutdown always preempts ready driver I/O or commands.
            let rt_res = tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    emit_stopped = true;
                    break;
                }
                res = self.driver.read_realtime() => res,
            };
            match self
                .poll_step(
                    rt_res,
                    &name,
                    &mut is_connected,
                    &mut consecutive_transient_errors,
                )
                .await
            {
                PollStep::Value(data) => send_event(DeviceEvent::RealTimeUpdated {
                    name: name.clone(),
                    data,
                }),
                PollStep::TransientSkip => {
                    had_transient_error = true;
                }
                PollStep::Reconnected => continue,
                PollStep::Cancelled => {
                    emit_stopped = true;
                    break;
                }
                PollStep::Fatal => break,
            }

            let status_res = tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    emit_stopped = true;
                    break;
                }
                res = self.driver.read_status() => res,
            };
            match self
                .poll_step(
                    status_res,
                    &name,
                    &mut is_connected,
                    &mut consecutive_transient_errors,
                )
                .await
            {
                PollStep::Value(data) => send_event(DeviceEvent::StatusUpdated {
                    name: name.clone(),
                    data,
                }),
                PollStep::TransientSkip => {
                    had_transient_error = true;
                }
                PollStep::Reconnected => continue,
                PollStep::Cancelled => {
                    emit_stopped = true;
                    break;
                }
                PollStep::Fatal => break,
            }

            loops_since_spectrum += 1;
            if loops_since_spectrum >= spectrum_interval {
                loops_since_spectrum = 0;
                let spec_res = tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => {
                        emit_stopped = true;
                        break;
                    }
                    res = self.driver.read_spectrum() => res,
                };
                match self
                    .poll_step(
                        spec_res,
                        &name,
                        &mut is_connected,
                        &mut consecutive_transient_errors,
                    )
                    .await
                {
                    PollStep::Value(data) => send_event(DeviceEvent::SpectrumUpdated {
                        name: name.clone(),
                        data,
                    }),
                    PollStep::TransientSkip => {
                        had_transient_error = true;
                    }
                    PollStep::Reconnected => continue,
                    PollStep::Cancelled => {
                        emit_stopped = true;
                        break;
                    }
                    PollStep::Fatal => break,
                }
            }

            if !had_transient_error {
                consecutive_transient_errors = 0;
            }

            let gps_opt = tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    emit_stopped = true;
                    break;
                }
                gps = self.driver.read_gps() => gps,
            };
            if let Some(gps) = gps_opt {
                send_event(DeviceEvent::GpsUpdated {
                    name: name.clone(),
                    data: gps,
                });
            }

            if self.events_tx.is_closed() {
                emit_stopped = true;
                break;
            }

            let target = Duration::from_secs_f64(loop_delay);
            let elapsed = iter_start.elapsed();
            if let Some(remaining) = target.checked_sub(elapsed) {
                tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => {
                        emit_stopped = true;
                        break;
                    }
                    maybe_cmd = self.command_rx.recv() => {
                        match maybe_cmd {
                            Some(cmd) => {
                                if !self.handle_command(cmd, &name).await {
                                    emit_stopped = true;
                                    break;
                                }
                            }
                            None => {
                                tracing::info!(device = %name, "Command channel closed; stopping detector runner");
                                emit_stopped = true;
                                break;
                            }
                        }
                    }
                    () = tokio::time::sleep(remaining) => {}
                }
            } else {
                send_event(DeviceEvent::PollBehindSchedule {
                    name: name.clone(),
                    behind_secs: (elapsed - target).as_secs_f64(),
                });
            }
        }

        // Guaranteed teardown on every exit path (normal, fatal, cancel).
        self.cleanup(&name).await;
        if emit_stopped {
            send_event(DeviceEvent::DeviceStateUpdated {
                name,
                state: DeviceState::Stopped,
            });
        }
    }

    /// Spawns an isolated detector runner task with a fresh [`CancelToken`].
    ///
    /// Panics inside the driver are caught at the task boundary and reported as
    /// [`DeviceEvent::TaskPanicked`] without affecting other detectors.
    pub fn spawn(
        driver: Box<dyn DeviceDriver>,
        link: Box<dyn DeviceLink>,
        events_tx: mpsc::UnboundedSender<DeviceEvent>,
        config: Arc<RwLock<PollConfig>>,
    ) -> DeviceHandle {
        Self::spawn_with_cancel(driver, link, config, events_tx, CancelToken::new())
    }

    /// Spawns an isolated detector runner task observing `cancel`.
    ///
    /// Derives a child [`CancelToken`] so dropping the returned [`DeviceHandle`]
    /// cancels only this runner without cancelling a shared parent token.
    pub fn spawn_with_cancel(
        driver: Box<dyn DeviceDriver>,
        link: Box<dyn DeviceLink>,
        poll_config: Arc<RwLock<PollConfig>>,
        events_tx: mpsc::UnboundedSender<DeviceEvent>,
        cancel: CancelToken,
    ) -> DeviceHandle {
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let name = driver.info().name;
        let runner_cancel = cancel.child();
        let handle_cancel = runner_cancel.clone();

        let mut runner = Self {
            name: name.clone(),
            driver,
            link,
            events_tx: events_tx.clone(),
            command_rx: cmd_rx,
            config: poll_config,
            cancel: runner_cancel,
        };

        let runner_name = name.clone();
        let panic_events_tx = events_tx;
        let panic_name = name;

        let join_handle = tokio::spawn(async move {
            // Panic isolation boundary
            let run_result = std::panic::AssertUnwindSafe(runner.run())
                .catch_unwind()
                .await;

            if let Err(panic_err) = run_result {
                let reason = panic_err.downcast_ref::<&str>().map_or_else(
                    || {
                        panic_err
                            .downcast_ref::<String>()
                            .cloned()
                            .unwrap_or_else(|| "unspecified panic in device runner".to_string())
                    },
                    |s| (*s).to_string(),
                );

                tracing::error!(device = %panic_name, "Detector crashed (isolated panic): {reason}");

                drop(panic_events_tx.send(DeviceEvent::TaskPanicked {
                    name: panic_name.clone(),
                    reason,
                }));
                drop(panic_events_tx.send(DeviceEvent::DeviceStateUpdated {
                    name: panic_name,
                    state: DeviceState::Error,
                }));
            }
        });

        DeviceHandle {
            name: runner_name,
            command_tx: cmd_tx,
            cancel: handle_cancel,
            join_handle: Some(join_handle),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_wrapper_base::{
        ConnectionType, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
    };
    use crate::driver::DeviceInfo;
    use crate::link::MockLink;
    use async_trait::async_trait;
    use ndarray::Array1;

    struct ConfigurableDriver {
        name: String,
        realtime_err: std::sync::Mutex<Option<DeviceError>>,
        status_err: std::sync::Mutex<Option<DeviceError>>,
        spectrum_err: std::sync::Mutex<Option<DeviceError>>,
        gps_data: Option<crate::gps::GpsData>,
    }

    struct TestDriver {
        name: String,
        should_panic: bool,
    }

    #[tokio::test]
    async fn runner_cancels_during_reconnect_and_exits_on_handle_drop_with_link_close() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::sync::Notify;

        struct CancelTrackLink {
            policy: crate::link::ReconnectPolicy,
            entered_reconnect: Arc<Notify>,
            closed: Arc<AtomicBool>,
            closed_notify: Arc<Notify>,
        }

        #[async_trait]
        impl DeviceLink for CancelTrackLink {
            fn address_name(&self) -> &str {
                "TEST:CancelTrack"
            }
            fn status(&self) -> crate::link::LinkStatus {
                crate::link::LinkStatus::Connected
            }
            fn reconnect_policy(&self) -> &crate::link::ReconnectPolicy {
                &self.policy
            }
            async fn send(&self, _data: &[u8]) -> Result<(), crate::link::LinkError> {
                Ok(())
            }
            async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, crate::link::LinkError> {
                Ok(Vec::new())
            }
            async fn reconnect(&self, cancel: &CancelToken) -> Result<(), crate::link::LinkError> {
                self.entered_reconnect.notify_one();
                cancel.cancelled().await;
                Err(crate::link::LinkError::Disconnected("cancelled".into()))
            }
            async fn close(&self) -> Result<(), crate::link::LinkError> {
                self.closed.store(true, Ordering::Release);
                self.closed_notify.notify_waiters();
                Ok(())
            }
        }

        struct StopTrackDriver {
            name: String,
            fail_realtime: bool,
            stopped: Arc<AtomicBool>,
        }

        #[async_trait]
        impl DeviceDriver for StopTrackDriver {
            fn info(&self) -> DeviceInfo {
                DeviceInfo {
                    name: self.name.clone(),
                    model: "StopTrack".into(),
                    kind: crate::devices::DeviceKind::Mock,
                    channels: 64,
                    connection_type: ConnectionType::Ble,
                    supported_settings: Vec::new(),
                    settings_schema: Vec::new(),
                }
            }
            async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
                if self.fail_realtime {
                    return Err(DeviceError::Link(crate::link::LinkError::Disconnected(
                        "dropped".into(),
                    )));
                }
                Ok(WrappedRealTimePackage::default())
            }
            async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
            async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
                Ok(WrappedSpectrumPackage {
                    y_axis: Array1::zeros(64),
                    live_time: 1.0,
                    ..Default::default()
                })
            }
            async fn stop_acquisition(&self) -> Result<(), DeviceError> {
                self.stopped.store(true, Ordering::Release);
                Ok(())
            }
        }

        // Part A: cancel while blocked in link.reconnect()
        let (tx, mut rx) = mpsc::unbounded_channel();
        let config = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));
        let entered = Arc::new(Notify::new());
        let closed = Arc::new(AtomicBool::new(false));
        let closed_notify = Arc::new(Notify::new());
        let stopped = Arc::new(AtomicBool::new(false));
        let cancel = CancelToken::new();

        let link = Box::new(CancelTrackLink {
            policy: crate::link::ReconnectPolicy::ble_default(),
            entered_reconnect: Arc::clone(&entered),
            closed: Arc::clone(&closed),
            closed_notify: Arc::clone(&closed_notify),
        });
        let driver = Box::new(StopTrackDriver {
            name: "CancelDuringReconnect".into(),
            fail_realtime: true,
            stopped: Arc::clone(&stopped),
        });

        let handle = DeviceRunner::spawn_with_cancel(driver, link, config, tx, cancel.clone());
        tokio::time::timeout(Duration::from_millis(500), entered.notified())
            .await
            .expect("runner should enter reconnect");
        cancel.cancel();

        tokio::time::timeout(Duration::from_millis(500), closed_notify.notified())
            .await
            .expect("link.close() should run on cancel");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            handle.is_finished(),
            "runner should exit promptly on cancel"
        );
        assert!(
            stopped.load(Ordering::Acquire),
            "stop_acquisition must run on cancel"
        );
        assert!(
            closed.load(Ordering::Acquire),
            "link.close must run on cancel"
        );

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, DeviceEvent::PollFailed { .. })),
            "cancellation must not emit PollFailed"
        );

        // Part B: dropping DeviceHandle cancels runner and calls stop_acquisition + link.close
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let config2 = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));
        let closed2 = Arc::new(AtomicBool::new(false));
        let closed_notify2 = Arc::new(Notify::new());
        let stopped2 = Arc::new(AtomicBool::new(false));
        let link2 = Box::new(CancelTrackLink {
            policy: crate::link::ReconnectPolicy::ble_default(),
            entered_reconnect: Arc::new(Notify::new()),
            closed: Arc::clone(&closed2),
            closed_notify: Arc::clone(&closed_notify2),
        });
        let driver2 = Box::new(StopTrackDriver {
            name: "DropHandle".into(),
            fail_realtime: false,
            stopped: Arc::clone(&stopped2),
        });
        let handle2 =
            DeviceRunner::spawn_with_cancel(driver2, link2, config2, tx2, CancelToken::new());

        // Wait for at least one realtime event
        tokio::time::timeout(Duration::from_millis(500), async {
            while let Some(ev) = rx2.recv().await {
                if matches!(ev, DeviceEvent::RealTimeUpdated { .. }) {
                    break;
                }
            }
        })
        .await
        .expect("should receive realtime event before drop");

        drop(handle2);
        tokio::time::timeout(Duration::from_millis(500), closed_notify2.notified())
            .await
            .expect("dropping DeviceHandle must close link");
        assert!(
            stopped2.load(Ordering::Acquire),
            "stop_acquisition must run on handle drop"
        );
        assert!(
            closed2.load(Ordering::Acquire),
            "link.close must run on handle drop"
        );
    }

    #[tokio::test]
    async fn runner_does_not_emit_reconnected_when_on_reconnect_fails() {
        struct FailOnReconnectDriver;

        #[async_trait]
        impl DeviceDriver for FailOnReconnectDriver {
            fn info(&self) -> DeviceInfo {
                DeviceInfo {
                    name: "FailOnReconnect".into(),
                    model: "Test".into(),
                    kind: crate::devices::DeviceKind::Mock,
                    channels: 16,
                    connection_type: ConnectionType::Ble,
                    supported_settings: Vec::new(),
                    settings_schema: Vec::new(),
                }
            }
            async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
                Err(DeviceError::Link(crate::link::LinkError::Disconnected(
                    "drop".into(),
                )))
            }
            async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
            async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
                Ok(WrappedSpectrumPackage {
                    y_axis: Array1::zeros(16),
                    live_time: 1.0,
                    ..Default::default()
                })
            }
            async fn on_reconnect(&self) -> Result<(), DeviceError> {
                Err(DeviceError::Hardware("re-init handshake failed".into()))
            }
        }

        let (tx, mut rx) = mpsc::unbounded_channel();
        let config = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));
        let link = Box::new(MockLink::ble_mock("BLE:FailOnReconnect"));
        let handle = DeviceRunner::spawn(Box::new(FailOnReconnectDriver), link, tx, config);

        let mut events = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = rx.recv().await {
                let is_poll_failed = matches!(ev, DeviceEvent::PollFailed { .. });
                events.push(ev);
                if is_poll_failed {
                    break;
                }
            }
        })
        .await
        .expect("timed out waiting for PollFailed when on_reconnect fails");

        tokio::time::timeout(Duration::from_secs(2), async {
            while !handle.is_finished() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("runner should terminate when on_reconnect fails permanently");

        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, DeviceEvent::Reconnected { .. })),
            "must not emit Reconnected when on_reconnect fails"
        );
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, DeviceEvent::PollFailed { .. })),
            "must emit PollFailed when on_reconnect fails"
        );
    }

    #[tokio::test]
    async fn runner_emits_command_failed_on_driver_error_and_sanitizes_infinite_poll_config() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let config = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: f64::INFINITY,
            spectrum_update_delay: f64::NAN,
        }));
        let driver = Box::new(TestDriver {
            name: "CmdFailDetector".into(),
            should_panic: false,
        });
        let link = Box::new(MockLink::ble_mock("BLE:CmdFailDetector"));
        let handle = DeviceRunner::spawn(driver, link, tx, config);

        handle
            .send_command(DeviceCommand::SetCalibration(vec![0.0, 1.0]))
            .await
            .unwrap();

        let mut saw_cmd_failed = false;
        let mut saw_realtime = false;
        let mut saw_panic = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = rx.recv().await {
                match ev {
                    DeviceEvent::CommandFailed {
                        device,
                        command,
                        message,
                    } => {
                        assert_eq!(device, "CmdFailDetector");
                        assert_eq!(command, "set_calibration");
                        assert!(!message.is_empty());
                        saw_cmd_failed = true;
                    }
                    DeviceEvent::RealTimeUpdated { .. } => {
                        saw_realtime = true;
                    }
                    DeviceEvent::TaskPanicked { .. } => {
                        saw_panic = true;
                    }
                    _ => {}
                }
                if saw_cmd_failed && saw_realtime {
                    break;
                }
            }
        })
        .await
        .expect("should observe CommandFailed and RealTimeUpdated without panicking");

        handle.shutdown().await;
        assert!(!saw_panic, "infinite/NaN PollConfig must not panic runner");
        assert!(saw_cmd_failed);
        assert!(saw_realtime);
    }

    #[tokio::test]
    async fn runner_tolerates_three_consecutive_transient_errors_before_reconnect() {
        use std::collections::VecDeque;
        use std::sync::atomic::{AtomicU32, Ordering};

        struct CountingReconnectLink {
            policy: crate::link::ReconnectPolicy,
            reconnects: Arc<AtomicU32>,
        }

        #[async_trait]
        impl DeviceLink for CountingReconnectLink {
            fn address_name(&self) -> &str {
                "TEST:Counting"
            }
            fn status(&self) -> crate::link::LinkStatus {
                crate::link::LinkStatus::Connected
            }
            fn reconnect_policy(&self) -> &crate::link::ReconnectPolicy {
                &self.policy
            }
            async fn send(&self, _data: &[u8]) -> Result<(), crate::link::LinkError> {
                Ok(())
            }
            async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, crate::link::LinkError> {
                Ok(Vec::new())
            }
            async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), crate::link::LinkError> {
                self.reconnects.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }
            async fn close(&self) -> Result<(), crate::link::LinkError> {
                Ok(())
            }
        }

        struct ScriptedDriver {
            script: std::sync::Mutex<VecDeque<Result<WrappedRealTimePackage, DeviceError>>>,
        }

        #[async_trait]
        impl DeviceDriver for ScriptedDriver {
            fn info(&self) -> DeviceInfo {
                DeviceInfo {
                    name: "TransientTest".into(),
                    model: "Scripted".into(),
                    kind: crate::devices::DeviceKind::Mock,
                    channels: 16,
                    connection_type: ConnectionType::Ble,
                    supported_settings: Vec::new(),
                    settings_schema: Vec::new(),
                }
            }
            async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
                self.script
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| Ok(WrappedRealTimePackage::default()))
            }
            async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
            async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
                Ok(WrappedSpectrumPackage {
                    y_axis: Array1::zeros(16),
                    live_time: 1.0,
                    ..Default::default()
                })
            }
        }

        // First: 3 timeouts + Ok + 3 protocol errors + Ok => 0 reconnects
        let (tx1, mut rx1) = mpsc::unbounded_channel();
        let cfg1 = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));
        let reconnects1 = Arc::new(AtomicU32::new(0));
        let script1 = VecDeque::from(vec![
            Err(DeviceError::Link(crate::link::LinkError::Timeout(
                Duration::from_millis(10),
            ))),
            Err(DeviceError::Link(crate::link::LinkError::Timeout(
                Duration::from_millis(10),
            ))),
            Err(DeviceError::Link(crate::link::LinkError::Timeout(
                Duration::from_millis(10),
            ))),
            Ok(WrappedRealTimePackage {
                cps: 1.0,
                ..Default::default()
            }),
            Err(DeviceError::Protocol("crc 1".into())),
            Err(DeviceError::Protocol("crc 2".into())),
            Err(DeviceError::Protocol("crc 3".into())),
            Ok(WrappedRealTimePackage {
                cps: 2.0,
                ..Default::default()
            }),
        ]);
        let h1 = DeviceRunner::spawn(
            Box::new(ScriptedDriver {
                script: std::sync::Mutex::new(script1),
            }),
            Box::new(CountingReconnectLink {
                policy: crate::link::ReconnectPolicy::ble_default(),
                reconnects: Arc::clone(&reconnects1),
            }),
            tx1,
            cfg1,
        );

        let mut rt_seen = 0;
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = rx1.recv().await {
                if matches!(ev, DeviceEvent::RealTimeUpdated { .. }) {
                    rt_seen += 1;
                    if rt_seen >= 2 {
                        break;
                    }
                }
            }
        })
        .await
        .expect("should see 2 realtime updates after tolerated transient errors");
        h1.shutdown().await;
        assert_eq!(
            reconnects1.load(Ordering::Acquire),
            0,
            "3 consecutive transient errors must be tolerated without reconnect"
        );

        // Second: 4 consecutive timeouts => triggers reconnect
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let cfg2 = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));
        let reconnects2 = Arc::new(AtomicU32::new(0));
        let script2 = VecDeque::from(vec![
            Err(DeviceError::Link(crate::link::LinkError::Timeout(
                Duration::from_millis(10),
            ))),
            Err(DeviceError::Link(crate::link::LinkError::Timeout(
                Duration::from_millis(10),
            ))),
            Err(DeviceError::Link(crate::link::LinkError::Timeout(
                Duration::from_millis(10),
            ))),
            Err(DeviceError::Link(crate::link::LinkError::Timeout(
                Duration::from_millis(10),
            ))),
        ]);
        let h2 = DeviceRunner::spawn(
            Box::new(ScriptedDriver {
                script: std::sync::Mutex::new(script2),
            }),
            Box::new(CountingReconnectLink {
                policy: crate::link::ReconnectPolicy::ble_default(),
                reconnects: Arc::clone(&reconnects2),
            }),
            tx2,
            cfg2,
        );

        let mut got_reconnected = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = rx2.recv().await {
                if matches!(ev, DeviceEvent::Reconnected { .. }) {
                    got_reconnected = true;
                    break;
                }
            }
        })
        .await
        .expect("4th consecutive transient error must trigger reconnect");
        h2.shutdown().await;
        assert!(got_reconnected);
        assert_eq!(reconnects2.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn test_runner_commands_config_change_and_gps() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let config = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));

        let driver = Box::new(ConfigurableDriver {
            name: "CmdDetector".into(),
            realtime_err: std::sync::Mutex::new(None),
            status_err: std::sync::Mutex::new(None),
            spectrum_err: std::sync::Mutex::new(None),
            gps_data: Some(crate::gps::GpsData::default()),
        });
        let link = Box::new(MockLink::ble_mock("BLE:CmdDetector"));
        let handle = DeviceRunner::spawn(driver, link, tx, config.clone());

        drop(handle.command_tx.send(DeviceCommand::ResetSpectrum).await);
        drop(
            handle
                .command_tx
                .send(DeviceCommand::StartAcquisition)
                .await,
        );
        drop(handle.command_tx.send(DeviceCommand::StopAcquisition).await);
        drop(
            handle
                .command_tx
                .send(DeviceCommand::SetCalibration(vec![0.0, 1.0]))
                .await,
        );
        tokio::time::sleep(Duration::from_millis(80)).await;

        config.write().unwrap().update_loop_delay = 0.06;
        tokio::time::sleep(Duration::from_millis(80)).await;

        drop(handle.command_tx.send(DeviceCommand::Shutdown).await);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(handle.is_finished());

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, DeviceEvent::GpsUpdated { .. }))
        );
        assert!(events.iter().any(|ev| matches!(
            ev,
            DeviceEvent::DeviceStateUpdated {
                state: DeviceState::Stopped,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn test_runner_fault_isolation_catches_panic() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let config = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));

        let driver = Box::new(TestDriver {
            name: "CrashingDetector".into(),
            should_panic: true,
        });
        let link = Box::new(MockLink::ble_mock("BLE:CrashingDetector"));

        let handle = DeviceRunner::spawn(driver, link, tx, config);

        // Await runner completion
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(handle.is_finished());

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }

        // Verify that TaskPanicked was emitted and the device state is Error
        let panicked = events
            .iter()
            .any(|ev| matches!(ev, DeviceEvent::TaskPanicked { .. }));
        let state_err = events.iter().any(|ev| {
            matches!(
                ev,
                DeviceEvent::DeviceStateUpdated {
                    state: DeviceState::Error,
                    ..
                }
            )
        });

        assert!(panicked, "TaskPanicked event must be emitted on crash");
        assert!(state_err, "State must be updated to Error on crash");
    }

    #[tokio::test]
    async fn test_runner_normal_telemetry() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let config = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));

        let driver = Box::new(TestDriver {
            name: "HealthyDetector".into(),
            should_panic: false,
        });
        let link = Box::new(MockLink::ble_mock("BLE:HealthyDetector"));

        let handle = DeviceRunner::spawn(driver, link, tx, config);

        // Let it run for 120ms
        tokio::time::sleep(Duration::from_millis(120)).await;
        handle.stop().await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }

        let has_realtime = events
            .iter()
            .any(|ev| matches!(ev, DeviceEvent::RealTimeUpdated { .. }));
        let has_status = events
            .iter()
            .any(|ev| matches!(ev, DeviceEvent::StatusUpdated { .. }));
        let has_spectrum = events
            .iter()
            .any(|ev| matches!(ev, DeviceEvent::SpectrumUpdated { .. }));

        assert!(has_realtime);
        assert!(has_status);
        assert!(has_spectrum);
        assert!(
            !events.iter().any(|ev| matches!(
                ev,
                DeviceEvent::DeviceStateUpdated {
                    state: DeviceState::Connecting,
                    ..
                }
            )),
            "healthy runner must not emit Connecting after startup"
        );
    }

    #[tokio::test]
    async fn test_runner_reconnect_success_failure_and_unrecoverable() {
        // 1. Recoverable error -> reconnect succeeds
        let (tx1, mut rx1) = mpsc::unbounded_channel();
        let cfg1 = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));
        let drv1 = Box::new(ConfigurableDriver {
            name: "ReconnOk".into(),
            realtime_err: std::sync::Mutex::new(Some(DeviceError::Link(
                crate::link::LinkError::Disconnected("drop".into()),
            ))),
            status_err: std::sync::Mutex::new(None),
            spectrum_err: std::sync::Mutex::new(None),
            gps_data: None,
        });
        let link1 = Box::new(MockLink::ble_mock("BLE:ReconnOk"));
        let h1 = DeviceRunner::spawn(drv1, link1, tx1, cfg1);
        tokio::time::sleep(Duration::from_millis(120)).await;
        h1.stop().await;
        let mut ev1 = Vec::new();
        while let Ok(ev) = rx1.try_recv() {
            ev1.push(ev);
        }
        assert!(
            ev1.iter()
                .any(|ev| matches!(ev, DeviceEvent::Reconnected { .. }))
        );

        // 2. Recoverable error -> reconnect fails -> ConnectionLost
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let cfg2 = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));
        let drv2 = Box::new(ConfigurableDriver {
            name: "ReconnFail".into(),
            realtime_err: std::sync::Mutex::new(None),
            status_err: std::sync::Mutex::new(Some(DeviceError::Link(
                crate::link::LinkError::Disconnected("drop2".into()),
            ))),
            spectrum_err: std::sync::Mutex::new(None),
            gps_data: None,
        });
        let link2 = MockLink::ble_mock("BLE:ReconnFail");
        link2.set_fail_next_reconnect(Some(crate::link::LinkError::Disconnected("nope".into())));
        let h2 = DeviceRunner::spawn(drv2, Box::new(link2), tx2, cfg2);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(h2.is_finished());
        let mut ev2 = Vec::new();
        while let Ok(ev) = rx2.try_recv() {
            ev2.push(ev);
        }
        assert!(ev2.iter().any(|ev| matches!(
            ev,
            DeviceEvent::PollFailed {
                state: DeviceState::ConnectionLost,
                ..
            }
        )));

        // 3. Unrecoverable error in spectrum -> DeviceState::Error + PollFailed
        let (tx3, mut rx3) = mpsc::unbounded_channel();
        let cfg3 = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.05,
        }));
        let drv3 = Box::new(ConfigurableDriver {
            name: "Unrecov".into(),
            realtime_err: std::sync::Mutex::new(None),
            status_err: std::sync::Mutex::new(None),
            spectrum_err: std::sync::Mutex::new(Some(DeviceError::Hardware("sensor fault".into()))),
            gps_data: None,
        });
        let link3 = Box::new(MockLink::ble_mock("BLE:Unrecov"));
        let h3 = DeviceRunner::spawn(drv3, link3, tx3, cfg3);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(h3.is_finished());
        let mut ev3 = Vec::new();
        while let Ok(ev) = rx3.try_recv() {
            ev3.push(ev);
        }
        assert!(ev3.iter().any(|ev| matches!(
            ev,
            DeviceEvent::PollFailed {
                state: DeviceState::Error,
                ..
            }
        )));
    }

    #[async_trait]
    impl DeviceDriver for ConfigurableDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                name: self.name.clone(),
                model: "ConfigModel".into(),
                kind: crate::devices::DeviceKind::Mock,
                channels: 512,
                connection_type: ConnectionType::Ble,
                supported_settings: Vec::new(),
                settings_schema: Vec::new(),
            }
        }

        async fn read_gps(&self) -> Option<crate::gps::GpsData> {
            self.gps_data.clone()
        }

        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            let err = self.realtime_err.lock().unwrap().take();
            if let Some(err) = err {
                return Err(err);
            }
            Ok(WrappedRealTimePackage::default())
        }

        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            let err = self.spectrum_err.lock().unwrap().take();
            if let Some(err) = err {
                return Err(err);
            }
            Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(512),
                live_time: 1.0,
                ..Default::default()
            })
        }

        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            let err = self.status_err.lock().unwrap().take();
            if let Some(err) = err {
                return Err(err);
            }
            Ok(WrappedStatusPackage::default())
        }
    }

    #[async_trait]
    impl DeviceDriver for TestDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                name: self.name.clone(),
                model: "TestModel".into(),
                kind: crate::devices::DeviceKind::Mock,
                channels: 1024,
                connection_type: ConnectionType::Ble,
                supported_settings: Vec::new(),
                settings_schema: Vec::new(),
            }
        }

        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            if self.should_panic {
                panic!("intentional driver panic for isolation test");
            }
            Ok(WrappedRealTimePackage {
                cps: 42.0,
                dr: 0.15,
                timestamp: 100.0,
                ..Default::default()
            })
        }

        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(1024),
                live_time: 1.0,
                ..Default::default()
            })
        }

        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage {
                battery: Some(85),
                ..Default::default()
            })
        }
    }
}
