//! Isolated per-detector background supervision task.
//!
//! Runs one [`DeviceDriver`] and [`DeviceLink`] inside a panic-isolated Tokio task,
//! handling polling intervals, command dispatch, transient error tolerance, link
//! reconnection, and guaranteed teardown.

pub mod cancel;
pub mod events;

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use futures_util::FutureExt as _;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::device_wrapper_base::{DeviceState, PollConfig, SettingValue};
use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{DeviceLink, LinkError};
pub use cancel::CancelToken;
pub use events::{DeviceCommand, DeviceEvent};

/// Consecutive transient errors (`LinkError::Timeout` / `DeviceError::Protocol`) tolerated
/// before escalating to link reconnection or fatal failure.
const MAX_CONSECUTIVE_TRANSIENT_ERRORS: u32 = 3;

/// Maximum time allowed for `driver.stop_acquisition()` during runner teardown.
const STOP_ACQUISITION_TIMEOUT: Duration = Duration::from_secs(2);

enum CycleFlow {
    ContinueLoop,
    Exit,
    Proceed,
}

enum ErrorOutcome {
    Cancelled,
    Fatal,
    Reconnected,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExitDisposition {
    EmitStopped,
    TerminalEmitted,
}

enum PollStep<T> {
    Cancelled,
    Fatal,
    Reconnected,
    TransientSkip,
    Value(T),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpectrumMode {
    Supported,
    Unsupported,
}

/// Public handle to an active, supervised detector task.
#[derive(Debug)]
pub struct DeviceHandle {
    cancel: CancelToken,
    command_tx: mpsc::Sender<DeviceCommand>,
    join_handle: Option<JoinHandle<()>>,
    name: String,
}

/// The background supervisor engine for a single detector.
pub struct DeviceRunner {
    cancel: CancelToken,
    command_rx: mpsc::Receiver<DeviceCommand>,
    config: Arc<RwLock<PollConfig>>,
    driver: Box<dyn DeviceDriver>,
    events_tx: mpsc::UnboundedSender<DeviceEvent>,
    link: Box<dyn DeviceLink>,
    name: String,
}

struct RunnerLoopState {
    exit_disposition: ExitDisposition,
    had_transient_error: bool,
    is_connected: bool,
    last_cfg: PollConfig,
    loops_since_spectrum: usize,
    recovery_started_at: Option<Instant>,
    rt_strikes: u32,
    spectrum_mode: SpectrumMode,
    spectrum_ok_since_reconnect: bool,
    spectrum_strikes: u32,
    status_strikes: u32,
    unrecovered_reconnects: u32,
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
    async fn attempt_reconnect_loop(
        &self,
        err: &DeviceError,
        name: &str,
        unrecovered_reconnects: &mut u32,
        recovery_started_at: &mut Option<Instant>,
    ) -> ErrorOutcome {
        let policy = self.link.reconnect_policy().clone();
        let start_time = *recovery_started_at.get_or_insert_with(Instant::now);

        if *unrecovered_reconnects > 0
            && policy
                .next_attempt(*unrecovered_reconnects, start_time.elapsed())
                .is_none()
        {
            tracing::error!(
                device = %name,
                attempts = *unrecovered_reconnects,
                "Reconnection loop exhausted policy limits across unrecovered poll cycles: {err}"
            );
            self.emit_poll_failed(name, DeviceState::ConnectionLost, err.to_string());
            return ErrorOutcome::Fatal;
        }

        tracing::warn!(device = %name, "Recoverable link drop detected, entering reconnect loop: {err}");
        self.send_event(DeviceEvent::DeviceStateUpdated {
            name: name.to_owned(),
            state: DeviceState::Connecting,
        });

        let mut on_reconnect_attempts: u32 = *unrecovered_reconnects;
        loop {
            match self.link.reconnect(&self.cancel).await {
                Ok(()) => {
                    if let Some(outcome) = self
                        .complete_link_reconnect(
                            name,
                            &policy,
                            start_time,
                            unrecovered_reconnects,
                            &mut on_reconnect_attempts,
                        )
                        .await
                    {
                        return outcome;
                    }
                }
                Err(reconnect_err) => {
                    return self.fail_link_reconnect(name, &reconnect_err);
                }
            }
        }
    }

    fn classify_error(&self, err: &DeviceError) -> (bool, DeviceState) {
        let is_recoverable_link_err = matches!(err, DeviceError::Link(le) if le.is_recoverable());
        let is_recoverable = match err {
            DeviceError::Link(link_err) => {
                link_err.is_recoverable() && self.link.reconnect_policy().is_reconnectable()
            }
            DeviceError::Protocol(_) => self.link.reconnect_policy().is_reconnectable(),
            DeviceError::Hardware(_)
            | DeviceError::NotSupported(_)
            | DeviceError::Uninitialized => false,
        };
        let terminal_state = if is_recoverable_link_err {
            DeviceState::ConnectionLost
        } else {
            DeviceState::Error
        };
        (is_recoverable, terminal_state)
    }

    async fn cleanup(&self, name: &str) {
        // INVARIANT: Stop acquisition (bounded by `STOP_ACQUISITION_TIMEOUT`) BEFORE closing a live
        // link so the stop command can still reach hardware without hanging teardown; skip when the
        // link is already disconnected or failed so dead transports do not add a 2s teardown stall.
        if !matches!(
            self.link.status(),
            crate::link::LinkStatus::Disconnected | crate::link::LinkStatus::Failed(_)
        ) {
            self.stop_acquisition_bounded(name).await;
        }
        if let Err(err) = self.link.close().await {
            tracing::warn!(device = %name, "link close failed during cleanup: {err}");
        }
    }

    async fn complete_link_reconnect(
        &self,
        name: &str,
        policy: &crate::link::ReconnectPolicy,
        start_time: Instant,
        unrecovered_reconnects: &mut u32,
        on_reconnect_attempts: &mut u32,
    ) -> Option<ErrorOutcome> {
        tracing::info!(
            device = %name,
            "Link reconnected successfully, restoring driver state"
        );
        let on_reconnect_res = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Some(ErrorOutcome::Cancelled),
            res = self.driver.on_reconnect() => res,
        };
        match on_reconnect_res {
            Ok(()) => {
                *unrecovered_reconnects = on_reconnect_attempts.saturating_add(1);
                self.emit_reconnected(name);
                Some(ErrorOutcome::Reconnected)
            }
            Err(reconn_err) => {
                self.handle_on_reconnect_failure(
                    &reconn_err,
                    name,
                    policy,
                    start_time,
                    on_reconnect_attempts,
                )
                .await
            }
        }
    }

    async fn dispatch_command(
        &self,
        cmd: DeviceCommand,
        name: &str,
    ) -> Option<Result<(), DeviceError>> {
        Some(match cmd {
            DeviceCommand::ResetSpectrum => self.driver.reset_spectrum().await,
            DeviceCommand::StartAcquisition => self.driver.start_acquisition().await,
            DeviceCommand::StopAcquisition => self.driver.stop_acquisition().await,
            DeviceCommand::SetCalibration(coeffs) => self.driver.set_calibration(&coeffs).await,
            DeviceCommand::SetHvEnabled(_)
            | DeviceCommand::SetHv(_)
            | DeviceCommand::SetLld(_)
            | DeviceCommand::SetUld(_)
            | DeviceCommand::SetFineGain(_) => self.handle_hv_command(cmd).await,
            DeviceCommand::SetSetting { id, value } => {
                self.handle_set_setting(id, value, name).await
            }
            DeviceCommand::RefreshSettings => self.handle_refresh_settings(name).await,
            DeviceCommand::Shutdown => return None,
        })
    }

    async fn drain_pending_commands(
        &mut self,
        name: &str,
        loop_state: &mut RunnerLoopState,
    ) -> bool {
        loop {
            if self.cancel.is_cancelled() {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                return false;
            }
            match self.command_rx.try_recv() {
                Ok(cmd) => {
                    if !self
                        .execute_cancellable_command(cmd, name, loop_state)
                        .await
                    {
                        return false;
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => return true,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    tracing::info!(device = %name, "Command channel closed; stopping detector runner");
                    loop_state.exit_disposition = ExitDisposition::EmitStopped;
                    return false;
                }
            }
        }
    }

    fn emit_command_failed(&self, name: &str, command: &str, err: &DeviceError) {
        tracing::warn!(device = %name, command, "Device command failed: {err}");
        self.send_event(DeviceEvent::CommandFailed {
            name: name.to_owned(),
            command: command.to_owned(),
            message: err.to_string(),
        });
    }

    fn emit_poll_failed(&self, name: &str, state: DeviceState, reason: String) {
        self.send_event(DeviceEvent::DeviceStateUpdated {
            name: name.to_owned(),
            state,
        });
        self.send_event(DeviceEvent::PollFailed {
            name: name.to_owned(),
            state,
            reason,
        });
    }

    fn emit_reconnected(&self, name: &str) {
        self.send_event(DeviceEvent::DeviceInfoUpdated {
            name: name.to_owned(),
            info: self.driver.info(),
        });
        self.send_event(DeviceEvent::Reconnected {
            name: name.to_owned(),
        });
        self.send_event(DeviceEvent::DeviceStateUpdated {
            name: name.to_owned(),
            state: DeviceState::Connected,
        });
    }

    async fn execute_cancellable_command(
        &self,
        cmd: DeviceCommand,
        name: &str,
        loop_state: &mut RunnerLoopState,
    ) -> bool {
        let keep_running = tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                return false;
            }
            cont = self.handle_command(cmd, name) => cont,
        };
        if !keep_running {
            loop_state.exit_disposition = ExitDisposition::EmitStopped;
        }
        keep_running
    }

    fn fail_link_reconnect(&self, name: &str, reconnect_err: &LinkError) -> ErrorOutcome {
        if self.cancel.is_cancelled() {
            return ErrorOutcome::Cancelled;
        }
        let state = if reconnect_err.is_recoverable() {
            DeviceState::ConnectionLost
        } else {
            DeviceState::Error
        };
        tracing::error!(
            device = %name,
            "Reconnection failed or limits exhausted: {reconnect_err}"
        );
        self.emit_poll_failed(name, state, reconnect_err.to_string());
        ErrorOutcome::Fatal
    }

    fn fail_persistent_protocol(&self, name: &str, err: &DeviceError) -> ErrorOutcome {
        tracing::error!(
            device = %name,
            "Persistent protocol error after reconnect resync; terminating runner: {err}"
        );
        self.emit_poll_failed(name, DeviceState::Error, err.to_string());
        ErrorOutcome::Fatal
    }

    async fn handle_channel_command(
        &self,
        maybe_cmd: Option<DeviceCommand>,
        name: &str,
        loop_state: &mut RunnerLoopState,
    ) -> CycleFlow {
        let Some(cmd) = maybe_cmd else {
            tracing::info!(device = %name, "Command channel closed; stopping detector runner");
            loop_state.exit_disposition = ExitDisposition::EmitStopped;
            return CycleFlow::Exit;
        };
        if self
            .execute_cancellable_command(cmd, name, loop_state)
            .await
        {
            CycleFlow::ContinueLoop
        } else {
            CycleFlow::Exit
        }
    }

    async fn handle_command(&self, cmd: DeviceCommand, name: &str) -> bool {
        let cmd_name = cmd.label();
        let Some(res) = self.dispatch_command(cmd, name).await else {
            tracing::info!(device = %name, "Detector received stop command");
            return false;
        };
        if let Err(err) = res {
            self.emit_command_failed(name, cmd_name, &err);
        }
        true
    }

    /// Handles an error during polling. Returns whether reconnection succeeded,
    /// cancellation interrupted recovery, or the runner must terminate fatally.
    async fn handle_error(
        &self,
        err: DeviceError,
        name: &str,
        unrecovered_reconnects: &mut u32,
        recovery_started_at: &mut Option<Instant>,
    ) -> ErrorOutcome {
        if self.cancel.is_cancelled() {
            return ErrorOutcome::Cancelled;
        }

        // If we already reconnected + ran `on_reconnect()` and polling still fails with a
        // protocol error before completing a healthy cycle, resync did not cure the issue;
        // fail fast with `DeviceState::Error` instead of spinning in an infinite reconnect loop.
        if matches!(&err, DeviceError::Protocol(_)) && *unrecovered_reconnects >= 1 {
            return self.fail_persistent_protocol(name, &err);
        }

        let (is_recoverable, terminal_state) = self.classify_error(&err);
        if is_recoverable {
            return self
                .attempt_reconnect_loop(&err, name, unrecovered_reconnects, recovery_started_at)
                .await;
        }

        tracing::error!(device = %name, ?terminal_state, "Unrecoverable detector error: {err}");
        self.emit_poll_failed(name, terminal_state, err.to_string());
        ErrorOutcome::Fatal
    }

    async fn handle_hv_command(&self, cmd: DeviceCommand) -> Result<(), DeviceError> {
        let hv = self
            .driver
            .hv_control()
            .ok_or(DeviceError::NotSupported("hv_control"))?;
        match cmd {
            DeviceCommand::SetHvEnabled(enabled) => hv.set_hv_enabled(enabled).await,
            DeviceCommand::SetHv(volts) => hv.set_hv(volts).await,
            DeviceCommand::SetLld(lld) => hv.set_lld(lld).await,
            DeviceCommand::SetUld(uld) => hv.set_uld(uld).await,
            DeviceCommand::SetFineGain(gain) => hv.set_fine_gain(gain).await,
            DeviceCommand::ResetSpectrum
            | DeviceCommand::StartAcquisition
            | DeviceCommand::StopAcquisition
            | DeviceCommand::SetCalibration(_)
            | DeviceCommand::SetSetting { .. }
            | DeviceCommand::RefreshSettings
            | DeviceCommand::Shutdown => Ok(()),
        }
    }

    async fn handle_on_reconnect_failure(
        &self,
        err: &DeviceError,
        name: &str,
        policy: &crate::link::ReconnectPolicy,
        start_time: Instant,
        on_reconnect_attempts: &mut u32,
    ) -> Option<ErrorOutcome> {
        if self.cancel.is_cancelled() {
            return Some(ErrorOutcome::Cancelled);
        }
        let retryable = Self::is_on_reconnect_retryable(err);
        let next_attempt_num = on_reconnect_attempts.saturating_add(1);
        tracing::warn!(
            device = %name,
            attempt = next_attempt_num,
            "Driver on_reconnect failed: {err}"
        );
        *on_reconnect_attempts = next_attempt_num;
        let next_delay = retryable
            .then(|| policy.next_attempt(*on_reconnect_attempts, start_time.elapsed()))
            .flatten();
        if let Some(delay) = next_delay {
            return self.wait_extra_reconnect_delay(delay, policy).await;
        }
        let state = if retryable {
            DeviceState::ConnectionLost
        } else {
            DeviceState::Error
        };
        tracing::error!(
            device = %name,
            "Driver on_reconnect failed permanently: {err}"
        );
        self.emit_poll_failed(name, state, format!("on_reconnect failed: {err}"));
        Some(ErrorOutcome::Fatal)
    }

    async fn handle_refresh_settings(&self, name: &str) -> Result<(), DeviceError> {
        let values = self.driver.read_settings().await?;
        self.send_event(DeviceEvent::DeviceInfoUpdated {
            name: name.to_owned(),
            info: self.driver.info(),
        });
        self.send_event(DeviceEvent::SettingsSnapshot {
            name: name.to_owned(),
            values,
        });
        Ok(())
    }

    async fn handle_set_setting(
        &self,
        id: String,
        value: SettingValue,
        name: &str,
    ) -> Result<(), DeviceError> {
        let apply_res = self.driver.apply_setting(&id, value).await;
        let event_res = match &apply_res {
            Ok(()) => Ok(()),
            Err(err) => Err(err.to_string()),
        };
        self.send_event(DeviceEvent::SettingApplyResult {
            name: name.to_owned(),
            id: id.clone(),
            result: event_res,
        });
        let should_refresh_snapshot = id != "power_off"
            && (apply_res.is_ok()
                || matches!(
                    apply_res,
                    Err(DeviceError::Hardware(_) | DeviceError::NotSupported(_))
                ));
        if apply_res.is_ok() && id != "power_off" {
            self.send_event(DeviceEvent::DeviceInfoUpdated {
                name: name.to_owned(),
                info: self.driver.info(),
            });
        }
        if should_refresh_snapshot {
            match self.driver.read_settings().await {
                Ok(values) if !values.is_empty() => {
                    self.send_event(DeviceEvent::SettingsSnapshot {
                        name: name.to_owned(),
                        values,
                    });
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(
                        device = %name,
                        setting_id = %id,
                        "Failed to read settings back after SetSetting: {err}"
                    );
                }
            }
        }
        apply_res
    }

    const fn is_on_reconnect_retryable(err: &DeviceError) -> bool {
        match err {
            DeviceError::Link(link_err) => link_err.is_recoverable(),
            DeviceError::Protocol(_) => true,
            DeviceError::Hardware(_)
            | DeviceError::NotSupported(_)
            | DeviceError::Uninitialized => false,
        }
    }

    fn log_stop_outcome(
        name: &str,
        res: Result<Result<(), DeviceError>, tokio::time::error::Elapsed>,
    ) {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::warn!(device = %name, "stop_acquisition failed during cleanup: {err}");
            }
            Err(_) => {
                tracing::warn!(
                    device = %name,
                    timeout = ?STOP_ACQUISITION_TIMEOUT,
                    "stop_acquisition timed out during cleanup"
                );
            }
        }
    }

    async fn poll_gps_tick(&self, name: &str, loop_state: &mut RunnerLoopState) -> bool {
        let gps_opt = tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                return false;
            }
            gps = self.driver.read_gps() => gps,
        };
        if let Some(gps) = gps_opt {
            self.send_event(DeviceEvent::GpsUpdated {
                name: name.to_owned(),
                data: gps,
            });
        }
        true
    }

    async fn poll_realtime_tick(&self, name: &str, loop_state: &mut RunnerLoopState) -> CycleFlow {
        let rt_res = tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                return CycleFlow::Exit;
            }
            res = self.driver.read_realtime() => res,
        };
        match self
            .poll_step(
                rt_res,
                name,
                &mut loop_state.is_connected,
                &mut loop_state.rt_strikes,
                &mut loop_state.unrecovered_reconnects,
                &mut loop_state.recovery_started_at,
            )
            .await
        {
            PollStep::Value(data) => {
                self.send_event(DeviceEvent::RealTimeUpdated {
                    name: name.to_owned(),
                    data,
                });
                CycleFlow::Proceed
            }
            PollStep::TransientSkip => {
                loop_state.had_transient_error = true;
                CycleFlow::Proceed
            }
            PollStep::Reconnected => {
                loop_state.spectrum_ok_since_reconnect = false;
                CycleFlow::ContinueLoop
            }
            PollStep::Cancelled => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                CycleFlow::Exit
            }
            PollStep::Fatal => CycleFlow::Exit,
        }
    }

    async fn poll_spectrum_tick(
        &self,
        name: &str,
        loop_state: &mut RunnerLoopState,
        spectrum_interval: usize,
    ) -> CycleFlow {
        if loop_state.spectrum_mode == SpectrumMode::Unsupported {
            return CycleFlow::Proceed;
        }
        loop_state.loops_since_spectrum = loop_state.loops_since_spectrum.saturating_add(1);
        if loop_state.loops_since_spectrum < spectrum_interval {
            return CycleFlow::Proceed;
        }
        loop_state.loops_since_spectrum = 0;
        let spec_res = tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                return CycleFlow::Exit;
            }
            res = self.driver.read_spectrum() => res,
        };
        if matches!(spec_res, Err(DeviceError::NotSupported(_))) {
            tracing::info!(
                device = %name,
                "Detector does not support gamma spectrum; continuing in dosimeter mode"
            );
            loop_state.spectrum_mode = SpectrumMode::Unsupported;
            loop_state.spectrum_strikes = 0;
            return CycleFlow::Proceed;
        }
        match self
            .poll_step(
                spec_res,
                name,
                &mut loop_state.is_connected,
                &mut loop_state.spectrum_strikes,
                &mut loop_state.unrecovered_reconnects,
                &mut loop_state.recovery_started_at,
            )
            .await
        {
            PollStep::Value(data) => {
                loop_state.spectrum_ok_since_reconnect = true;
                self.send_event(DeviceEvent::SpectrumUpdated {
                    name: name.to_owned(),
                    data,
                });
                CycleFlow::Proceed
            }
            PollStep::TransientSkip => {
                loop_state.had_transient_error = true;
                CycleFlow::Proceed
            }
            PollStep::Reconnected => {
                loop_state.spectrum_ok_since_reconnect = false;
                CycleFlow::ContinueLoop
            }
            PollStep::Cancelled => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                CycleFlow::Exit
            }
            PollStep::Fatal => CycleFlow::Exit,
        }
    }

    async fn poll_status_tick(&self, name: &str, loop_state: &mut RunnerLoopState) -> CycleFlow {
        let status_res = tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                return CycleFlow::Exit;
            }
            res = self.driver.read_status() => res,
        };
        match self
            .poll_step(
                status_res,
                name,
                &mut loop_state.is_connected,
                &mut loop_state.status_strikes,
                &mut loop_state.unrecovered_reconnects,
                &mut loop_state.recovery_started_at,
            )
            .await
        {
            PollStep::Value(data) => {
                self.send_event(DeviceEvent::StatusUpdated {
                    name: name.to_owned(),
                    data,
                });
                CycleFlow::Proceed
            }
            PollStep::TransientSkip => {
                loop_state.had_transient_error = true;
                CycleFlow::Proceed
            }
            PollStep::Reconnected => {
                loop_state.spectrum_ok_since_reconnect = false;
                CycleFlow::ContinueLoop
            }
            PollStep::Cancelled => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                CycleFlow::Exit
            }
            PollStep::Fatal => CycleFlow::Exit,
        }
    }

    async fn poll_step<T>(
        &self,
        result: Result<T, DeviceError>,
        name: &str,
        is_connected: &mut bool,
        op_transient_errors: &mut u32,
        unrecovered_reconnects: &mut u32,
        recovery_started_at: &mut Option<Instant>,
    ) -> PollStep<T> {
        match result {
            Ok(val) => {
                *op_transient_errors = 0;
                if !*is_connected {
                    *is_connected = true;
                    self.send_event(DeviceEvent::DeviceStateUpdated {
                        name: name.to_owned(),
                        state: DeviceState::Connected,
                    });
                }
                PollStep::Value(val)
            }
            Err(err) => {
                // NOTE: Per-operation 3-strike tolerance absorbs isolated USB/BLE/HTTP hiccups
                // without tearing down a healthy link and ensures infrequent operations (such as
                // `read_spectrum` when `spectrum_interval > 1`) still escalate on persistent failure.
                if is_transient_error(&err) {
                    *op_transient_errors = op_transient_errors.saturating_add(1);
                    if *op_transient_errors <= MAX_CONSECUTIVE_TRANSIENT_ERRORS {
                        tracing::warn!(
                            device = %name,
                            consecutive = *op_transient_errors,
                            max = MAX_CONSECUTIVE_TRANSIENT_ERRORS,
                            "Transient poll error tolerated: {err}"
                        );
                        return PollStep::TransientSkip;
                    }
                }
                *op_transient_errors = 0;
                *is_connected = false;
                match self
                    .handle_error(err, name, unrecovered_reconnects, recovery_started_at)
                    .await
                {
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

        let spectrum_mode = if self.driver.info().channels > 0 {
            SpectrumMode::Supported
        } else {
            SpectrumMode::Unsupported
        };
        let mut loop_state = RunnerLoopState::new(
            spectrum_mode,
            self.config
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sanitized(),
        );

        loop {
            if matches!(
                self.run_one_iteration(&name, &mut loop_state).await,
                CycleFlow::Exit
            ) {
                break;
            }
        }

        // Guaranteed teardown on every exit path (normal, fatal, cancel).
        self.cleanup(&name).await;
        if loop_state.exit_disposition == ExitDisposition::EmitStopped {
            self.send_event(DeviceEvent::DeviceStateUpdated {
                name,
                state: DeviceState::Stopped,
            });
        }
    }

    async fn run_one_iteration(
        &mut self,
        name: &str,
        loop_state: &mut RunnerLoopState,
    ) -> CycleFlow {
        if self.should_stop_loop(loop_state) {
            return CycleFlow::Exit;
        }
        let iter_start = Instant::now();
        if !self.drain_pending_commands(name, loop_state).await || self.should_stop_loop(loop_state)
        {
            return CycleFlow::Exit;
        }

        let loop_delay = loop_state.refresh_config(&self.config);
        let spectrum_interval =
            f64_ceil_to_usize(loop_state.last_cfg.spectrum_update_delay / loop_delay).max(1);
        loop_state.had_transient_error = false;

        match self
            .run_poll_cycle(name, loop_state, spectrum_interval)
            .await
        {
            CycleFlow::Proceed => {}
            flow @ (CycleFlow::ContinueLoop | CycleFlow::Exit) => return flow,
        }

        loop_state.clear_recovery_if_healthy();

        if !self.poll_gps_tick(name, loop_state).await || self.events_tx.is_closed() {
            if self.events_tx.is_closed() {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
            }
            return CycleFlow::Exit;
        }
        if !self
            .wait_for_next_tick(name, loop_delay, iter_start, loop_state)
            .await
        {
            return CycleFlow::Exit;
        }
        CycleFlow::Proceed
    }

    async fn run_poll_cycle(
        &self,
        name: &str,
        loop_state: &mut RunnerLoopState,
        spectrum_interval: usize,
    ) -> CycleFlow {
        // INVARIANT: All `tokio::select!` blocks in this cycle use `biased;` with
        // `cancel.cancelled()` first so shutdown always preempts ready driver I/O or commands.
        match self.poll_realtime_tick(name, loop_state).await {
            CycleFlow::Proceed => {}
            flow @ (CycleFlow::ContinueLoop | CycleFlow::Exit) => return flow,
        }
        match self.poll_status_tick(name, loop_state).await {
            CycleFlow::Proceed => {}
            flow @ (CycleFlow::ContinueLoop | CycleFlow::Exit) => return flow,
        }
        self.poll_spectrum_tick(name, loop_state, spectrum_interval)
            .await
    }

    fn send_event(&self, ev: DeviceEvent) {
        drop(self.events_tx.send(ev));
    }

    fn should_stop_loop(&self, loop_state: &mut RunnerLoopState) -> bool {
        if self.cancel.is_cancelled() || self.events_tx.is_closed() {
            loop_state.exit_disposition = ExitDisposition::EmitStopped;
            return true;
        }
        false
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
        let runner_cancel = cancel.into_child();
        let handle_cancel = runner_cancel.clone();

        let mut runner = Self {
            cancel: runner_cancel,
            command_rx: cmd_rx,
            config: poll_config,
            driver,
            events_tx: events_tx.clone(),
            link,
            name: name.clone(),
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
                            .unwrap_or_else(|| "unspecified panic in device runner".to_owned())
                    },
                    |msg| (*msg).to_owned(),
                );

                tracing::error!(device = %panic_name, "Detector crashed (isolated panic): {reason}");
                if let Err(err) = runner.link.close().await {
                    tracing::warn!(device = %panic_name, "link close failed after panic: {err}");
                }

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
            cancel: handle_cancel,
            command_tx: cmd_tx,
            join_handle: Some(join_handle),
            name: runner_name,
        }
    }

    async fn stop_acquisition_bounded(&self, name: &str) {
        let res =
            tokio::time::timeout(STOP_ACQUISITION_TIMEOUT, self.driver.stop_acquisition()).await;
        Self::log_stop_outcome(name, res);
    }

    async fn wait_extra_reconnect_delay(
        &self,
        delay: Duration,
        policy: &crate::link::ReconnectPolicy,
    ) -> Option<ErrorOutcome> {
        // `link.reconnect()` already waits `delay_for_attempt(0)` on entry;
        // subtract that base delay so total wait equals `delay`.
        let extra_delay = delay.saturating_sub(policy.strategy.delay_for_attempt(0));
        if !extra_delay.is_zero() {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Some(ErrorOutcome::Cancelled),
                () = tokio::time::sleep(extra_delay) => {}
            }
        }
        None
    }

    async fn wait_for_next_tick(
        &mut self,
        name: &str,
        loop_delay: f64,
        iter_start: Instant,
        loop_state: &mut RunnerLoopState,
    ) -> bool {
        let target = Duration::from_secs_f64(loop_delay);
        let elapsed = iter_start.elapsed();
        if elapsed >= target {
            self.send_event(DeviceEvent::PollBehindSchedule {
                name: name.to_owned(),
                behind_secs: elapsed.saturating_sub(target).as_secs_f64(),
            });
            return true;
        }
        while let Some(remaining) = target.checked_sub(iter_start.elapsed()) {
            if remaining.is_zero() {
                break;
            }
            match self.wait_select_step(name, remaining, loop_state).await {
                CycleFlow::ContinueLoop => {}
                CycleFlow::Proceed => break,
                CycleFlow::Exit => return false,
            }
        }
        true
    }

    async fn wait_select_step(
        &mut self,
        name: &str,
        remaining: Duration,
        loop_state: &mut RunnerLoopState,
    ) -> CycleFlow {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                loop_state.exit_disposition = ExitDisposition::EmitStopped;
                CycleFlow::Exit
            }
            maybe_cmd = self.command_rx.recv() => {
                self.handle_channel_command(maybe_cmd, name, loop_state)
                    .await
            }
            () = tokio::time::sleep(remaining) => CycleFlow::Proceed,
        }
    }
}

impl std::fmt::Debug for DeviceRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceRunner")
            .field("name", &self.name)
            .field("config", &self.config)
            .field("cancel", &self.cancel)
            .finish_non_exhaustive()
    }
}

impl RunnerLoopState {
    const fn clear_recovery_if_healthy(&mut self) {
        if !self.had_transient_error
            && (matches!(self.spectrum_mode, SpectrumMode::Unsupported)
                || self.spectrum_ok_since_reconnect)
        {
            self.unrecovered_reconnects = 0;
            self.recovery_started_at = None;
        }
    }

    const fn new(spectrum_mode: SpectrumMode, last_cfg: PollConfig) -> Self {
        // Runner is always spawned on an already-connected driver; only emit
        // `DeviceState::Connecting` if a subsequent poll error triggers reconnect recovery.
        Self {
            exit_disposition: ExitDisposition::TerminalEmitted,
            had_transient_error: false,
            is_connected: true,
            last_cfg,
            loops_since_spectrum: 0,
            recovery_started_at: None,
            rt_strikes: 0,
            spectrum_mode,
            spectrum_ok_since_reconnect: true,
            spectrum_strikes: 0,
            status_strikes: 0,
            unrecovered_reconnects: 0,
        }
    }

    fn refresh_config(&mut self, config: &Arc<RwLock<PollConfig>>) -> f64 {
        let cfg = config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sanitized();
        if (cfg.update_loop_delay - self.last_cfg.update_loop_delay).abs() > f64::EPSILON
            || (cfg.spectrum_update_delay - self.last_cfg.spectrum_update_delay).abs()
                > f64::EPSILON
        {
            self.last_cfg = cfg;
            self.loops_since_spectrum = 0;
        }
        cfg.update_loop_delay
    }
}

fn f64_ceil_to_usize(val: f64) -> usize {
    let ceiled = val.ceil();
    if !ceiled.is_finite() || ceiled < 1.0_f64 {
        return 0;
    }
    if ceiled >= f64::from(u32::MAX) {
        return usize::try_from(u32::MAX).unwrap_or(usize::MAX);
    }
    let bits = ceiled.to_bits();
    let biased_exp = u32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0);
    let Some(exp) = biased_exp.checked_sub(1023) else {
        return 0;
    };
    let mantissa = (bits & ((1_u64 << 52_u32) - 1)) | (1_u64 << 52_u32);
    let Some(shift) = 52_u32.checked_sub(exp) else {
        return usize::MAX;
    };
    let count_u32 = u32::try_from(mantissa >> shift).unwrap_or(u32::MAX);
    usize::try_from(count_u32).unwrap_or(usize::MAX)
}

const fn is_transient_error(err: &DeviceError) -> bool {
    matches!(
        err,
        DeviceError::Link(LinkError::Timeout(_)) | DeviceError::Protocol(_)
    )
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    use async_trait::async_trait;
    use ndarray::Array1;
    use tokio::sync::Notify;

    use super::*;
    use crate::device_wrapper_base::{
        ConnectionType, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
    };
    use crate::devices::DeviceKind;
    use crate::driver::DeviceInfo;
    use crate::gps::GpsData;
    use crate::link::{LinkStatus, MockLink, ReconnectPolicy};

    struct CancelTrackLink {
        address: &'static str,
        closed: Arc<AtomicBool>,
        closed_notify: Arc<Notify>,
        entered_reconnect: Arc<Notify>,
        policy: ReconnectPolicy,
    }

    struct ConfigurableDriver {
        gps_data: Option<GpsData>,
        name: String,
        realtime_err: Mutex<Option<DeviceError>>,
        spectrum_err: Mutex<Option<DeviceError>>,
        status_err: Mutex<Option<DeviceError>>,
    }

    struct CountingReconnectLink {
        address: &'static str,
        policy: ReconnectPolicy,
        reconnects: Arc<AtomicU32>,
    }

    struct DosimeterDriver {
        channels: usize,
        name: String,
        spec_calls: Arc<AtomicUsize>,
    }

    struct FailOnReconnectDriver;

    struct FastReconnectLink {
        address: &'static str,
        policy: ReconnectPolicy,
        reconnects: Arc<AtomicU32>,
    }

    struct ScriptedDriver {
        script: Mutex<VecDeque<Result<WrappedRealTimePackage, DeviceError>>>,
    }

    struct StopTrackDriver {
        fail_realtime: bool,
        name: String,
        stopped: Arc<AtomicBool>,
    }

    struct TestDriver {
        name: String,
        should_panic: bool,
    }

    #[async_trait]
    impl DeviceLink for CancelTrackLink {
        fn address_name(&self) -> &str {
            self.address
        }
        async fn close(&self) -> Result<(), LinkError> {
            self.closed.store(true, Ordering::Release);
            self.closed_notify.notify_waiters();
            Ok(())
        }
        async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
            self.entered_reconnect.notify_one();
            cancel.cancelled().await;
            Err(LinkError::Disconnected("cancelled".into()))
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
            LinkStatus::Connected
        }
    }

    #[async_trait]
    impl DeviceDriver for ConfigurableDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                channels: 512,
                connection_type: ConnectionType::Ble,
                kind: DeviceKind::Mock,
                model: "ConfigModel".into(),
                name: self.name.clone(),
                settings_schema: Vec::new(),
                supported_settings: Vec::new(),
            }
        }

        async fn read_gps(&self) -> Option<GpsData> {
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
                live_time: 1.0_f64,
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
    impl DeviceLink for CountingReconnectLink {
        fn address_name(&self) -> &str {
            self.address
        }
        async fn close(&self) -> Result<(), LinkError> {
            Ok(())
        }
        async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
            self.reconnects.fetch_add(1, Ordering::AcqRel);
            Ok(())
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
            LinkStatus::Connected
        }
    }

    #[async_trait]
    impl DeviceDriver for DosimeterDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                channels: self.channels,
                connection_type: ConnectionType::Ble,
                kind: DeviceKind::Radiacode,
                model: "RadiaCode Zero".into(),
                name: self.name.clone(),
                settings_schema: Vec::new(),
                supported_settings: Vec::new(),
            }
        }
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Ok(WrappedRealTimePackage {
                cps: 1.5_f64,
                dr: 0.08_f64,
                ..Default::default()
            })
        }
        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            self.spec_calls.fetch_add(1, Ordering::SeqCst);
            Err(DeviceError::NotSupported("spectrum"))
        }
        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
    }

    #[async_trait]
    impl DeviceDriver for FailOnReconnectDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                channels: 16,
                connection_type: ConnectionType::Ble,
                kind: DeviceKind::Mock,
                model: "Test".into(),
                name: "FailOnReconnect".into(),
                settings_schema: Vec::new(),
                supported_settings: Vec::new(),
            }
        }
        async fn on_reconnect(&self) -> Result<(), DeviceError> {
            Err(DeviceError::Hardware("re-init handshake failed".into()))
        }
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Err(DeviceError::Link(LinkError::Disconnected("drop".into())))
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

    #[async_trait]
    impl DeviceLink for FastReconnectLink {
        fn address_name(&self) -> &str {
            self.address
        }
        async fn close(&self) -> Result<(), LinkError> {
            Ok(())
        }
        async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
            self.reconnects.fetch_add(1, Ordering::SeqCst);
            Ok(())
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
            LinkStatus::Connected
        }
    }

    #[async_trait]
    impl DeviceDriver for ScriptedDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                channels: 16,
                connection_type: ConnectionType::Ble,
                kind: DeviceKind::Mock,
                model: "Scripted".into(),
                name: "TransientTest".into(),
                settings_schema: Vec::new(),
                supported_settings: Vec::new(),
            }
        }
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            self.script
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok(WrappedRealTimePackage::default()))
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

    #[async_trait]
    impl DeviceDriver for StopTrackDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                channels: 64,
                connection_type: ConnectionType::Ble,
                kind: DeviceKind::Mock,
                model: "StopTrack".into(),
                name: self.name.clone(),
                settings_schema: Vec::new(),
                supported_settings: Vec::new(),
            }
        }
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            if self.fail_realtime {
                return Err(DeviceError::Link(LinkError::Disconnected("dropped".into())));
            }
            Ok(WrappedRealTimePackage::default())
        }
        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(64),
                live_time: 1.0_f64,
                ..Default::default()
            })
        }
        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
        async fn stop_acquisition(&self) -> Result<(), DeviceError> {
            self.stopped.store(true, Ordering::Release);
            Ok(())
        }
    }

    #[async_trait]
    impl DeviceDriver for TestDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                channels: 1024,
                connection_type: ConnectionType::Ble,
                kind: DeviceKind::Mock,
                model: "TestModel".into(),
                name: self.name.clone(),
                settings_schema: Vec::new(),
                supported_settings: Vec::new(),
            }
        }

        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            assert!(
                !self.should_panic,
                "intentional driver panic for isolation test"
            );
            Ok(WrappedRealTimePackage {
                cps: 42.0_f64,
                dr: 0.15_f64,
                timestamp: 100.0_f64,
                ..Default::default()
            })
        }

        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(1024),
                live_time: 1.0_f64,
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

    fn fast_poll_config() -> Arc<RwLock<PollConfig>> {
        Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05_f64,
            spectrum_update_delay: 0.05_f64,
        }))
    }

    fn spawn_scripted_runner(
        script: VecDeque<Result<WrappedRealTimePackage, DeviceError>>,
    ) -> (
        DeviceHandle,
        mpsc::UnboundedReceiver<DeviceEvent>,
        Arc<AtomicU32>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel();
        let reconnects = Arc::new(AtomicU32::new(0));
        let handle = DeviceRunner::spawn(
            Box::new(ScriptedDriver {
                script: Mutex::new(script),
            }),
            Box::new(CountingReconnectLink {
                address: "TEST:Counting",
                policy: ReconnectPolicy::ble_default(),
                reconnects: Arc::clone(&reconnects),
            }),
            tx,
            fast_poll_config(),
        );
        (handle, rx, reconnects)
    }

    #[tokio::test]
    async fn runner_cancels_during_reconnect_and_exits_on_handle_drop_with_link_close() {
        // Part A: cancel while blocked in link.reconnect()
        let (tx, mut rx) = mpsc::unbounded_channel();
        let entered = Arc::new(Notify::new());
        let closed = Arc::new(AtomicBool::new(false));
        let closed_notify = Arc::new(Notify::new());
        let stopped = Arc::new(AtomicBool::new(false));
        let cancel = CancelToken::new();

        let link = Box::new(CancelTrackLink {
            address: "TEST:CancelTrack",
            closed: Arc::clone(&closed),
            closed_notify: Arc::clone(&closed_notify),
            entered_reconnect: Arc::clone(&entered),
            policy: ReconnectPolicy::ble_default(),
        });
        let driver = Box::new(StopTrackDriver {
            fail_realtime: true,
            name: "CancelDuringReconnect".into(),
            stopped: Arc::clone(&stopped),
        });

        let handle =
            DeviceRunner::spawn_with_cancel(driver, link, fast_poll_config(), tx, cancel.clone());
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
        let closed2 = Arc::new(AtomicBool::new(false));
        let closed_notify2 = Arc::new(Notify::new());
        let stopped2 = Arc::new(AtomicBool::new(false));
        let link2 = Box::new(CancelTrackLink {
            address: "TEST:CancelTrack",
            closed: Arc::clone(&closed2),
            closed_notify: Arc::clone(&closed_notify2),
            entered_reconnect: Arc::new(Notify::new()),
            policy: ReconnectPolicy::ble_default(),
        });
        let driver2 = Box::new(StopTrackDriver {
            fail_realtime: false,
            name: "DropHandle".into(),
            stopped: Arc::clone(&stopped2),
        });
        let handle2 = DeviceRunner::spawn_with_cancel(
            driver2,
            link2,
            fast_poll_config(),
            tx2,
            CancelToken::new(),
        );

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
        let (tx, mut rx) = mpsc::unbounded_channel();
        let link = Box::new(MockLink::ble_mock("BLE:FailOnReconnect"));
        let handle = DeviceRunner::spawn(
            Box::new(FailOnReconnectDriver),
            link,
            tx,
            fast_poll_config(),
        );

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
            .send_command(DeviceCommand::SetCalibration(vec![0.0_f64, 1.0_f64]))
            .await
            .unwrap();

        let mut saw_cmd_failed = false;
        let mut saw_realtime = false;
        let mut saw_panic = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = rx.recv().await {
                match ev {
                    DeviceEvent::CommandFailed {
                        name,
                        command,
                        message,
                    } => {
                        assert_eq!(name, "CmdFailDetector");
                        assert_eq!(command, "set_calibration");
                        assert_ne!(message, "");
                        saw_cmd_failed = true;
                    }
                    DeviceEvent::RealTimeUpdated { .. } => {
                        saw_realtime = true;
                    }
                    DeviceEvent::TaskPanicked { .. } => {
                        saw_panic = true;
                    }
                    DeviceEvent::DeviceInfoUpdated { .. }
                    | DeviceEvent::DeviceStateUpdated { .. }
                    | DeviceEvent::GpsUpdated { .. }
                    | DeviceEvent::PollBehindSchedule { .. }
                    | DeviceEvent::PollFailed { .. }
                    | DeviceEvent::Reconnected { .. }
                    | DeviceEvent::SettingApplyResult { .. }
                    | DeviceEvent::SettingsSnapshot { .. }
                    | DeviceEvent::SpectrumUpdated { .. }
                    | DeviceEvent::StatusUpdated { .. } => {}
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
        // First: 3 timeouts + Ok + 3 protocol errors + Ok => 0 reconnects
        let timeout_err = || {
            Err(DeviceError::Link(LinkError::Timeout(
                Duration::from_millis(10),
            )))
        };
        let (h1, mut rx1, reconnects1) = spawn_scripted_runner(VecDeque::from(vec![
            timeout_err(),
            timeout_err(),
            timeout_err(),
            Ok(WrappedRealTimePackage {
                cps: 1.0_f64,
                ..Default::default()
            }),
            Err(DeviceError::Protocol("crc 1".into())),
            Err(DeviceError::Protocol("crc 2".into())),
            Err(DeviceError::Protocol("crc 3".into())),
            Ok(WrappedRealTimePackage {
                cps: 2.0_f64,
                ..Default::default()
            }),
        ]));

        let mut rt_seen = 0_usize;
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = rx1.recv().await {
                if matches!(ev, DeviceEvent::RealTimeUpdated { .. }) {
                    rt_seen += 1;
                    if rt_seen >= 2_usize {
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
        let (h2, mut rx2, reconnects2) = spawn_scripted_runner(VecDeque::from(vec![
            timeout_err(),
            timeout_err(),
            timeout_err(),
            timeout_err(),
        ]));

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
    async fn runner_commands_config_change_and_gps() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let config = fast_poll_config();

        let driver = Box::new(ConfigurableDriver {
            gps_data: Some(GpsData::default()),
            name: "CmdDetector".into(),
            realtime_err: Mutex::new(None),
            spectrum_err: Mutex::new(None),
            status_err: Mutex::new(None),
        });
        let link = Box::new(MockLink::ble_mock("BLE:CmdDetector"));
        let handle = DeviceRunner::spawn(driver, link, tx, Arc::clone(&config));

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
                .send(DeviceCommand::SetCalibration(vec![0.0_f64, 1.0_f64]))
                .await,
        );
        tokio::time::sleep(Duration::from_millis(80)).await;

        config.write().unwrap().update_loop_delay = 0.06_f64;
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
    async fn runner_fault_isolation_catches_panic() {
        let (tx, mut rx) = mpsc::unbounded_channel();

        let driver = Box::new(TestDriver {
            name: "CrashingDetector".into(),
            should_panic: true,
        });
        let link = Box::new(MockLink::ble_mock("BLE:CrashingDetector"));

        let handle = DeviceRunner::spawn(driver, link, tx, fast_poll_config());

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
    async fn runner_normal_telemetry() {
        let (tx, mut rx) = mpsc::unbounded_channel();

        let driver = Box::new(TestDriver {
            name: "HealthyDetector".into(),
            should_panic: false,
        });
        let link = Box::new(MockLink::ble_mock("BLE:HealthyDetector"));

        let handle = DeviceRunner::spawn(driver, link, tx, fast_poll_config());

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
    async fn runner_reconnect_success_failure_and_unrecoverable() {
        // 1. Recoverable error -> reconnect succeeds
        let (tx1, mut rx1) = mpsc::unbounded_channel();
        let drv1 = Box::new(ConfigurableDriver {
            gps_data: None,
            name: "ReconnOk".into(),
            realtime_err: Mutex::new(Some(DeviceError::Link(LinkError::Disconnected(
                "drop".into(),
            )))),
            spectrum_err: Mutex::new(None),
            status_err: Mutex::new(None),
        });
        let link1 = Box::new(MockLink::ble_mock("BLE:ReconnOk"));
        let h1 = DeviceRunner::spawn(drv1, link1, tx1, fast_poll_config());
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
        let drv2 = Box::new(ConfigurableDriver {
            gps_data: None,
            name: "ReconnFail".into(),
            realtime_err: Mutex::new(None),
            spectrum_err: Mutex::new(None),
            status_err: Mutex::new(Some(DeviceError::Link(LinkError::Disconnected(
                "drop2".into(),
            )))),
        });
        let link2 = MockLink::ble_mock("BLE:ReconnFail");
        link2.set_fail_next_reconnect(Some(LinkError::Disconnected("nope".into())));
        let h2 = DeviceRunner::spawn(drv2, Box::new(link2), tx2, fast_poll_config());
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
        let drv3 = Box::new(ConfigurableDriver {
            gps_data: None,
            name: "Unrecov".into(),
            realtime_err: Mutex::new(None),
            spectrum_err: Mutex::new(Some(DeviceError::Hardware("sensor fault".into()))),
            status_err: Mutex::new(None),
        });
        let link3 = Box::new(MockLink::ble_mock("BLE:Unrecov"));
        let h3 = DeviceRunner::spawn(drv3, link3, tx3, fast_poll_config());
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

    #[tokio::test]
    async fn runner_supports_dosimeter_zero_channels_and_latches_not_supported_spectrum() {
        // Case A: channels == 0 -> never even calls read_spectrum()
        let spec_calls_a = Arc::new(AtomicUsize::new(0));
        let (tx_a, mut rx_a) = mpsc::unbounded_channel();
        let cfg = fast_poll_config();
        let h_a = DeviceRunner::spawn(
            Box::new(DosimeterDriver {
                channels: 0,
                name: "RC-Zero-0ch".into(),
                spec_calls: Arc::clone(&spec_calls_a),
            }),
            Box::new(MockLink::ble_mock("BLE:RC-Zero-0ch")),
            tx_a,
            Arc::clone(&cfg),
        );
        tokio::time::sleep(Duration::from_millis(130)).await;
        h_a.shutdown().await;
        assert_eq!(spec_calls_a.load(Ordering::SeqCst), 0);
        let mut rt_count = 0_usize;
        while let Ok(ev) = rx_a.try_recv() {
            assert!(!matches!(ev, DeviceEvent::PollFailed { .. }));
            if matches!(ev, DeviceEvent::RealTimeUpdated { .. }) {
                rt_count += 1;
            }
        }
        assert!(rt_count >= 2_usize);

        // Case B: channels > 0 initially, read_spectrum() returns NotSupported -> latches once and keeps running
        let spec_calls_b = Arc::new(AtomicUsize::new(0));
        let (tx_b, mut rx_b) = mpsc::unbounded_channel();
        let h_b = DeviceRunner::spawn(
            Box::new(DosimeterDriver {
                channels: 1024,
                name: "RC-Zero-dynamic".into(),
                spec_calls: Arc::clone(&spec_calls_b),
            }),
            Box::new(MockLink::ble_mock("BLE:RC-Zero-dynamic")),
            tx_b,
            cfg,
        );
        tokio::time::sleep(Duration::from_millis(160)).await;
        assert!(
            !h_b.is_finished(),
            "NotSupported on read_spectrum() must latch dosimeter mode instead of killing runner"
        );
        h_b.shutdown().await;
        assert_eq!(spec_calls_b.load(Ordering::SeqCst), 1);
        let mut rt_count_b = 0_usize;
        while let Ok(ev) = rx_b.try_recv() {
            assert!(!matches!(ev, DeviceEvent::PollFailed { .. }));
            if matches!(ev, DeviceEvent::RealTimeUpdated { .. }) {
                rt_count_b += 1;
            }
        }
        assert!(rt_count_b >= 2_usize);
    }

    #[tokio::test]
    async fn runner_escalates_spectrum_errors_when_interval_gt_one_and_stops_persistent_protocol_loop()
     {
        struct BrokenSpectrumDriver;

        #[async_trait]
        impl DeviceDriver for BrokenSpectrumDriver {
            fn info(&self) -> DeviceInfo {
                DeviceInfo {
                    channels: 64,
                    connection_type: ConnectionType::Ble,
                    kind: DeviceKind::Mock,
                    model: "Test".into(),
                    name: "BrokenSpec".into(),
                    settings_schema: Vec::new(),
                    supported_settings: Vec::new(),
                }
            }
            async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
                Ok(WrappedRealTimePackage::default())
            }
            async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
                Err(DeviceError::Protocol("persistent bad spectrum".into()))
            }
            async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
        }

        let reconnects = Arc::new(AtomicU32::new(0));
        let (tx, mut rx) = mpsc::unbounded_channel();
        // spectrum_interval = 2 (0.10 / 0.05) -> previously masked spectrum strikes forever!
        let cfg = Arc::new(RwLock::new(PollConfig {
            update_loop_delay: 0.05_f64,
            spectrum_update_delay: 0.10_f64,
        }));
        let policy = ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(5);
        let handle = DeviceRunner::spawn(
            Box::new(BrokenSpectrumDriver),
            Box::new(FastReconnectLink {
                address: "BLE:Fast",
                policy,
                reconnects: Arc::clone(&reconnects),
            }),
            tx,
            cfg,
        );

        let maybe_fatal_state = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = rx.recv().await {
                if let DeviceEvent::PollFailed { state, .. } = ev {
                    return Some(state);
                }
            }
            None
        })
        .await
        .expect("persistent spectrum protocol error must escalate and terminate instead of looping forever");
        let fatal_state = maybe_fatal_state.expect("event stream closed without PollFailed");

        assert_eq!(fatal_state, DeviceState::Error);
        assert_eq!(
            reconnects.load(Ordering::SeqCst),
            1,
            "persistent protocol error should attempt at most 1 resync reconnect before failing with Error"
        );
        tokio::time::timeout(Duration::from_millis(500), async {
            while !handle.is_finished() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn runner_closes_link_on_panic_and_distinguishes_usb_disconnect_from_fatal_error() {
        // 1. Panic closes link
        let (tx_p, _rx_p) = mpsc::unbounded_channel();
        let cfg = fast_poll_config();
        let panic_link = MockLink::ble_mock("BLE:PanicClose");
        let h_p = DeviceRunner::spawn(
            Box::new(TestDriver {
                name: "PanicClose".into(),
                should_panic: true,
            }),
            Box::new(panic_link.clone()),
            tx_p,
            Arc::clone(&cfg),
        );
        tokio::time::timeout(Duration::from_millis(500), async {
            while !h_p.is_finished() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            panic_link.status(),
            LinkStatus::Disconnected,
            "runner must close link when catching driver panic"
        );

        // 2. USB (non-reconnectable) link disconnect -> ConnectionLost (not Error)
        let (tx_u, mut rx_u) = mpsc::unbounded_channel();
        let usb_drv = Box::new(ConfigurableDriver {
            gps_data: None,
            name: "UsbUnplugged".into(),
            realtime_err: Mutex::new(Some(DeviceError::Link(LinkError::Disconnected(
                "usb cable pulled".into(),
            )))),
            spectrum_err: Mutex::new(None),
            status_err: Mutex::new(None),
        });
        let h_u = DeviceRunner::spawn(
            usb_drv,
            Box::new(MockLink::usb_mock("USB:Unplugged")),
            tx_u,
            Arc::clone(&cfg),
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(h_u.is_finished());
        let mut usb_evs = Vec::new();
        while let Ok(ev) = rx_u.try_recv() {
            usb_evs.push(ev);
        }
        assert!(
            usb_evs.iter().any(|ev| matches!(
                ev,
                DeviceEvent::PollFailed {
                    state: DeviceState::ConnectionLost,
                    ..
                }
            )),
            "USB cable disconnect must emit ConnectionLost, got {usb_evs:?}"
        );

        // 3. Fatal error during reconnect -> DeviceState::Error (not ConnectionLost)
        let (tx_f, mut rx_f) = mpsc::unbounded_channel();
        let fatal_drv = Box::new(ConfigurableDriver {
            gps_data: None,
            name: "FatalReconn".into(),
            realtime_err: Mutex::new(Some(DeviceError::Link(LinkError::Disconnected(
                "dropped".into(),
            )))),
            spectrum_err: Mutex::new(None),
            status_err: Mutex::new(None),
        });
        let fatal_link = MockLink::ble_mock("BLE:FatalReconn");
        fatal_link.set_fail_next_reconnect(Some(LinkError::Fatal("adapter vanished".into())));
        let h_f = DeviceRunner::spawn(fatal_drv, Box::new(fatal_link), tx_f, cfg);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(h_f.is_finished());
        let mut fatal_evs = Vec::new();
        while let Ok(ev) = rx_f.try_recv() {
            fatal_evs.push(ev);
        }
        assert!(
            fatal_evs.iter().any(|ev| matches!(
                ev,
                DeviceEvent::PollFailed {
                    state: DeviceState::Error,
                    ..
                }
            )),
            "Fatal reconnect failure must emit DeviceState::Error, got {fatal_evs:?}"
        );
    }
}
