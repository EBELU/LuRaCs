//! Scriptable, cancel-safe in-memory [`Transport`] for deterministic offline testing.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::error::DigiDartError;
use crate::transport::{
    ChannelRead, DigiDartModel, RawResponse, RetryPolicy, Transport, TransportKind,
};

/// Recorded request passed to [`Transport::exchange`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedExchange {
    /// Expected payload byte count (excluding the 2-byte status header).
    pub expected_rx_payload_len: usize,
    /// Firmware opcode transmitted.
    pub opcode: u16,
    /// Encoded payload bytes transmitted.
    pub payload: Vec<u8>,
    /// Retry policy requested by the caller.
    pub retry: RetryPolicy,
}

/// Recorded request passed to [`Transport::read_channels`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedReadChannels {
    /// Number of channels requested.
    pub count: u32,
    /// First channel index requested.
    pub start_channel: u32,
}

/// Scripted behavior for a single [`MockTransport`] exchange call.
#[derive(Debug, Clone)]
pub enum MockExchangeStep {
    /// Waits for `delay` before returning `result`; dropping the future marks the mock desynced.
    Delayed {
        /// Artificial async wait before completing the exchange.
        delay: Duration,
        /// Outcome returned once `delay` elapses.
        result: Result<RawResponse, DigiDartError>,
    },
    /// Completes immediately with the supplied result.
    Immediate(Result<RawResponse, DigiDartError>),
}

#[derive(Debug, Default)]
struct MockState {
    channel_reads: VecDeque<Result<ChannelRead, DigiDartError>>,
    desync_drain_count: usize,
    desynced: bool,
    exchanges: VecDeque<MockExchangeStep>,
    recorded_channel_reads: Vec<RecordedReadChannels>,
    recorded_exchanges: Vec<RecordedExchange>,
}

impl MockState {
    fn lock(state: &Mutex<Self>) -> std::sync::MutexGuard<'_, Self> {
        state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Cloneable inspection and scripting handle sharing state with a [`MockTransport`].
#[derive(Debug, Clone)]
pub struct MockHandle {
    state: Arc<Mutex<MockState>>,
}

impl MockHandle {
    /// Clears recorded exchange and channel-read logs.
    pub fn clear_recordings(&self) {
        let mut guard = MockState::lock(&self.state);
        guard.recorded_exchanges.clear();
        guard.recorded_channel_reads.clear();
    }

    /// Returns how many times stale bytes were drained before an exchange after a desync.
    #[must_use]
    pub fn desync_drain_count(&self) -> usize {
        MockState::lock(&self.state).desync_drain_count
    }

    /// Returns `true` if a previously started future was dropped before completion.
    #[must_use]
    pub fn is_desynced(&self) -> bool {
        MockState::lock(&self.state).desynced
    }

    /// Enqueues a delayed exchange response (useful for cancellation/timeout tests).
    pub fn push_exchange_delayed(
        &self,
        delay: Duration,
        result: Result<RawResponse, DigiDartError>,
    ) {
        self.push_exchange_step(MockExchangeStep::Delayed { delay, result });
    }

    /// Enqueues an immediate transport or protocol error for the next exchange.
    pub fn push_exchange_err(&self, err: DigiDartError) {
        self.push_exchange_step(MockExchangeStep::Immediate(Err(err)));
    }

    /// Enqueues an immediate raw firmware response.
    pub fn push_exchange_raw(&self, macro_code: u8, micro_code: u8, payload: Vec<u8>) {
        self.push_exchange_step(MockExchangeStep::Immediate(Ok(RawResponse {
            macro_code,
            micro_code,
            payload,
        })));
    }

    /// Enqueues a scripted [`MockExchangeStep`].
    pub fn push_exchange_step(&self, step: MockExchangeStep) {
        MockState::lock(&self.state).exchanges.push_back(step);
    }

    /// Enqueues a scripted response for [`Transport::read_channels`] with `None` outcome.
    pub fn push_read_channels(&self, result: Result<Vec<u32>, DigiDartError>) {
        self.push_read_channels_with_outcome(result.map(|words| (words, None)));
    }

    /// Enqueues a scripted response for [`Transport::read_channels_with_outcome`].
    pub fn push_read_channels_with_outcome(&self, result: Result<ChannelRead, DigiDartError>) {
        MockState::lock(&self.state).channel_reads.push_back(result);
    }

    /// Returns a snapshot of all recorded channel read calls.
    #[must_use]
    pub fn recorded_channel_reads(&self) -> Vec<RecordedReadChannels> {
        MockState::lock(&self.state).recorded_channel_reads.clone()
    }

    /// Returns a snapshot of all recorded exchange calls.
    #[must_use]
    pub fn recorded_exchanges(&self) -> Vec<RecordedExchange> {
        MockState::lock(&self.state).recorded_exchanges.clone()
    }
}

struct DesyncGuard {
    completed: bool,
    state: Arc<Mutex<MockState>>,
}

impl Drop for DesyncGuard {
    fn drop(&mut self) {
        if !self.completed
            && let Ok(mut guard) = self.state.lock()
        {
            guard.desynced = true;
        }
    }
}

/// Deterministic in-memory [`Transport`] supporting request recording and desync-drain tests.
#[derive(Debug, Clone)]
pub struct MockTransport {
    kind: TransportKind,
    model: DigiDartModel,
    serial_snapshot: Option<String>,
    state: Arc<Mutex<MockState>>,
}

impl MockTransport {
    /// Clears recorded exchange and channel-read logs.
    pub fn clear_recordings(&self) {
        let mut guard = MockState::lock(&self.state);
        guard.recorded_exchanges.clear();
        guard.recorded_channel_reads.clear();
    }

    /// Returns how many times stale bytes were drained before an exchange after a desync.
    #[must_use]
    pub fn desync_drain_count(&self) -> usize {
        MockState::lock(&self.state).desync_drain_count
    }

    /// Returns a cloneable [`MockHandle`] that stays usable after `self` is moved into a client.
    #[must_use]
    pub fn handle(&self) -> MockHandle {
        MockHandle {
            state: Arc::clone(&self.state),
        }
    }

    /// Returns `true` if a previously started future was dropped before completion.
    #[must_use]
    pub fn is_desynced(&self) -> bool {
        MockState::lock(&self.state).desynced
    }

    /// Creates a new empty mock transport for `kind` and `model`.
    #[must_use]
    pub fn new(kind: TransportKind, model: DigiDartModel) -> Self {
        Self {
            kind,
            model,
            serial_snapshot: None,
            state: Arc::new(Mutex::new(MockState::default())),
        }
    }

    /// Enqueues a delayed exchange response (useful for cancellation/timeout tests).
    pub fn push_exchange_delayed(
        &self,
        delay: Duration,
        result: Result<RawResponse, DigiDartError>,
    ) {
        self.push_exchange_step(MockExchangeStep::Delayed { delay, result });
    }

    /// Enqueues an immediate transport or protocol error for the next exchange.
    pub fn push_exchange_err(&self, err: DigiDartError) {
        self.push_exchange_step(MockExchangeStep::Immediate(Err(err)));
    }

    /// Enqueues an immediate raw firmware response.
    pub fn push_exchange_raw(&self, macro_code: u8, micro_code: u8, payload: Vec<u8>) {
        self.push_exchange_step(MockExchangeStep::Immediate(Ok(RawResponse {
            macro_code,
            micro_code,
            payload,
        })));
    }

    /// Enqueues a scripted [`MockExchangeStep`].
    pub fn push_exchange_step(&self, step: MockExchangeStep) {
        MockState::lock(&self.state).exchanges.push_back(step);
    }

    /// Enqueues a scripted response for [`Transport::read_channels`] with `None` outcome.
    pub fn push_read_channels(&self, result: Result<Vec<u32>, DigiDartError>) {
        self.push_read_channels_with_outcome(result.map(|words| (words, None)));
    }

    /// Enqueues a scripted response for [`Transport::read_channels_with_outcome`].
    pub fn push_read_channels_with_outcome(&self, result: Result<ChannelRead, DigiDartError>) {
        MockState::lock(&self.state).channel_reads.push_back(result);
    }

    /// Returns a snapshot of all recorded channel read calls.
    #[must_use]
    pub fn recorded_channel_reads(&self) -> Vec<RecordedReadChannels> {
        MockState::lock(&self.state).recorded_channel_reads.clone()
    }

    /// Returns a snapshot of all recorded exchange calls.
    #[must_use]
    pub fn recorded_exchanges(&self) -> Vec<RecordedExchange> {
        MockState::lock(&self.state).recorded_exchanges.clone()
    }

    /// Sets or clears the simulated transport-native serial number.
    pub fn set_serial_number(&mut self, serial: Option<String>) {
        self.serial_snapshot = serial;
    }
}

impl Transport for MockTransport {
    fn exchange(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_rx_payload_len: usize,
        retry: RetryPolicy,
    ) -> Pin<Box<dyn Future<Output = Result<RawResponse, DigiDartError>> + Send + '_>> {
        let payload_vec = payload.to_vec();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let step = {
                let mut guard = MockState::lock(&state);
                drain_if_desynced(&mut guard);
                guard.recorded_exchanges.push(RecordedExchange {
                    expected_rx_payload_len,
                    opcode,
                    payload: payload_vec,
                    retry,
                });
                guard.exchanges.pop_front().ok_or_else(|| {
                    DigiDartError::Transport(format!(
                        "mock exchange queue empty for opcode 0x{opcode:04X}"
                    ))
                })?
            };

            let mut desync_guard = DesyncGuard {
                completed: false,
                state: Arc::clone(&state),
            };
            let result = match step {
                MockExchangeStep::Immediate(res) => res,
                MockExchangeStep::Delayed { delay, result } => {
                    tokio::time::sleep(delay).await;
                    result
                }
            };
            desync_guard.completed = true;
            result
        })
    }

    fn kind(&self) -> TransportKind {
        self.kind
    }

    fn model(&self) -> DigiDartModel {
        self.model
    }

    fn read_channels(
        &mut self,
        start_channel: u32,
        count: u32,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u32>, DigiDartError>> + Send + '_>> {
        let fut = self.read_channels_with_outcome(start_channel, count);
        Box::pin(async move { fut.await.map(|(words, _)| words) })
    }

    fn read_channels_with_outcome(
        &mut self,
        start_channel: u32,
        count: u32,
    ) -> Pin<Box<dyn Future<Output = Result<ChannelRead, DigiDartError>> + Send + '_>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let mut guard = MockState::lock(&state);
            drain_if_desynced(&mut guard);
            guard.recorded_channel_reads.push(RecordedReadChannels {
                count,
                start_channel,
            });
            guard
                .channel_reads
                .pop_front()
                .ok_or_else(|| {
                    DigiDartError::Transport(format!(
                        "mock channel read queue empty for start={start_channel}, count={count}"
                    ))
                })
                .and_then(|res| res)
        })
    }

    fn transport_serial_number(&self) -> Option<&str> {
        self.serial_snapshot.as_deref()
    }
}

fn drain_if_desynced(state: &mut MockState) {
    if state.desynced {
        state.desync_drain_count = state.desync_drain_count.saturating_add(1);
        state.desynced = false;
        tracing::warn!(
            drain_count = state.desync_drain_count,
            "mock transport drained stale bytes after cancelled exchange"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_transport_records_exchanges_and_channel_reads() {
        let mut mock = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        mock.push_exchange_raw(0, 0, vec![0x00, 0x00, 0x01, 0x02]);
        mock.push_read_channels(Ok(vec![1, 2, 3]));

        let resp = mock
            .exchange(0x007D, &[0xAA, 0xBB], 4, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(resp.payload, vec![0x00, 0x00, 0x01, 0x02]);
        assert_eq!(mock.read_channels(128, 3).await.unwrap(), vec![1, 2, 3]);

        assert_eq!(
            mock.recorded_exchanges(),
            vec![RecordedExchange {
                opcode: 0x007D,
                payload: vec![0xAA, 0xBB],
                expected_rx_payload_len: 4,
                retry: RetryPolicy::Idempotent,
            }]
        );
        assert_eq!(
            mock.recorded_channel_reads(),
            vec![RecordedReadChannels {
                start_channel: 128,
                count: 3,
            }]
        );
        mock.clear_recordings();
        assert_eq!(mock.recorded_exchanges(), Vec::new());
        assert_eq!(mock.recorded_channel_reads(), Vec::new());
    }

    #[tokio::test]
    async fn mock_transport_returns_scripted_errors_and_empty_queue_error() {
        let mut mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        mock.push_exchange_err(DigiDartError::Timeout);
        assert_eq!(
            mock.exchange(0x00A5, &[], 0, RetryPolicy::WriteOnly)
                .await
                .unwrap_err(),
            DigiDartError::Timeout
        );
        assert!(matches!(
            mock.exchange(0x00A5, &[], 0, RetryPolicy::WriteOnly).await,
            Err(DigiDartError::Transport(_))
        ));
    }

    #[tokio::test]
    async fn mock_transport_desync_drain_after_dropped_future() {
        let mut mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        mock.push_exchange_delayed(
            Duration::from_secs(60),
            Ok(RawResponse {
                macro_code: 0,
                micro_code: 0,
                payload: vec![0, 0, 0, 1],
            }),
        );
        mock.push_exchange_raw(0, 0, vec![0, 0, 0, 42]);

        let timed_out = tokio::time::timeout(
            Duration::from_millis(15),
            mock.exchange(0x007D, &[], 4, RetryPolicy::Idempotent),
        )
        .await;
        assert!(
            timed_out.is_err(),
            "delayed exchange must time out and drop"
        );
        assert!(handle.is_desynced());
        assert_eq!(handle.desync_drain_count(), 0);

        let next = mock
            .exchange(0x009A, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(next.payload, vec![0, 0, 0, 42]);
        assert!(!handle.is_desynced());
        assert_eq!(handle.desync_drain_count(), 1);
    }
}
