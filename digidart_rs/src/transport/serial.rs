//! Async RS-232 serial transport built on `tokio-serial`.
//!
//! Configures `38400` baud, 8N1, binary mode with no flow control and sends zero firmware
//! commands on [`SerialTransport::open`]. Implements 10-byte RS-232 binary framing, non-blocking
//! pre-write stale-byte purging, cancel-safe desync recovery with
//! `drain_timeout`, [`RetryPolicy`] safety enforcement, and `128`-channel `READ_DATA` (`0x00BB`)
//! spectrum chunking.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio_serial::{DataBits, FlowControl, Parity, SerialStream, StopBits};

use crate::error::{CommandOutcome, DigiDartError, merge_outcomes};
use crate::protocol::opcodes;
use crate::protocol::scaling::DEFAULT_MIN_GAIN;
use crate::transport::{
    ChannelRead, DigiDartModel, RawResponse, RetryPolicy, TransferFailure, TransferStage,
    Transport, TransportKind, decode_serial_spectrum_chunk_with_outcome, encode_serial_frame,
    needs_drain_before_retry, parse_exchange_response, should_retry,
};

const DEFAULT_BAUD_RATE: u32 = 38_400;
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_READ_PER_BYTE_TIMEOUT: Duration = Duration::from_millis(5);
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAX_RETRIES: usize = 2;
const DEFAULT_DRAIN_TIMEOUT: Duration = Duration::from_millis(100);

const DRAIN_BUFFER_BYTES: usize = 512;
const MAX_DRAIN_BYTES: usize = 0x0001_0000;
const MAX_CONSECUTIVE_INTERRUPTS: usize = 64;

const SERIAL_SPECTRUM_CHUNK: usize = opcodes::SERIAL_MAX_SPECTRUM_CHUNK as usize;
const SERIAL_SPECTRUM_RX_PAYLOAD_LEN: usize = SERIAL_SPECTRUM_CHUNK * 4;
const SERIAL_SPECTRUM_RX_TOTAL_LEN: usize = 2 + SERIAL_SPECTRUM_RX_PAYLOAD_LEN;

/// Configuration for [`SerialTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SerialConfig {
    /// Serial baud rate (default: `38_400`).
    pub baud_rate: u32,
    /// Quiet-window timeout used to drain stale RX bytes after desync or retry (default: `100 ms`).
    pub drain_timeout: Duration,
    /// Maximum total attempts per exchange when allowed by [`RetryPolicy`] (default: `2`).
    ///
    /// Values below `1` are treated as `1` so every operation attempts at least once.
    pub max_retries: usize,
    /// Minimum fine-gain index reported by `LIST_GAIN_FINE` (default: `88_437`).
    pub min_gain: u32,
    /// Hardware model variant (default: [`DigiDartModel::DigiDart`]).
    pub model: DigiDartModel,
    /// Additional read timeout per expected response byte (default: `5 ms/byte`).
    pub read_per_byte_timeout: Duration,
    /// Constant base read timeout per response (default: `10 s`).
    pub read_timeout: Duration,
    /// Constant write timeout per frame (default: `5 s`).
    pub write_timeout: Duration,
}

impl SerialConfig {
    /// Overrides the hardware model variant (default: [`DigiDartModel::DigiDart`]).
    #[must_use]
    pub const fn model(mut self, model: DigiDartModel) -> Self {
        self.model = model;
        self
    }
}

impl Default for SerialConfig {
    fn default() -> Self {
        Self {
            baud_rate: DEFAULT_BAUD_RATE,
            read_timeout: DEFAULT_READ_TIMEOUT,
            read_per_byte_timeout: DEFAULT_READ_PER_BYTE_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            max_retries: DEFAULT_MAX_RETRIES,
            drain_timeout: DEFAULT_DRAIN_TIMEOUT,
            model: DigiDartModel::DigiDart,
            min_gain: DEFAULT_MIN_GAIN,
        }
    }
}

/// Async RS-232 [`Transport`] backed by `tokio-serial` (or any async stream via [`Self::from_io`]).
pub struct SerialTransport<S = SerialStream> {
    config: SerialConfig,
    desynced: bool,
    io: S,
    purge_rx: fn(&mut S),
}

impl<S> fmt::Debug for SerialTransport<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SerialTransport")
            .field("config", &self.config)
            .field("desynced", &self.desynced)
            .finish_non_exhaustive()
    }
}

impl SerialTransport<SerialStream> {
    /// Opens an RS-232 serial port configured for 8N1 binary mode with no flow control.
    ///
    /// Must be called within an active Tokio runtime on Unix platforms. Sends zero firmware
    /// commands during open.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] if opening or configuring the serial port fails.
    pub fn open<P: AsRef<str>>(port_name: P, config: SerialConfig) -> Result<Self, DigiDartError> {
        let name = port_name.as_ref();
        let builder = tokio_serial::new(name, config.baud_rate)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None);
        let stream = SerialStream::open(&builder).map_err(|err| {
            DigiDartError::Transport(format!("failed to open serial port '{name}': {err}"))
        })?;
        tracing::debug!(
            port = name,
            baud_rate = config.baud_rate,
            model = ?config.model,
            "opened digiDART RS-232 serial transport (zero firmware traffic)"
        );
        Ok(Self {
            config,
            desynced: false,
            io: stream,
            purge_rx: purge_serial_stream,
        })
    }
}

impl<S> SerialTransport<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + Sync,
{
    /// Returns the active [`SerialConfig`].
    #[must_use]
    pub const fn config(&self) -> &SerialConfig {
        &self.config
    }

    /// Clears any OS-buffered RX bytes (on `SerialStream`) and drains already-buffered unread
    /// bytes without waiting for `drain_timeout`.
    fn drain_available_rx(&mut self) -> Result<(), DigiDartError> {
        (self.purge_rx)(&mut self.io);

        let mut buf = [0_u8; DRAIN_BUFFER_BYTES];
        let mut state = SerialDrainState::default();
        let mut cx = Context::from_waker(Waker::noop());

        while state.total_drained < MAX_DRAIN_BYTES {
            let mut read_buf = ReadBuf::new(&mut buf);
            let outcome = match Pin::new(&mut self.io).poll_read(&mut cx, &mut read_buf) {
                Poll::Ready(Ok(())) => Some(Ok(read_buf.filled().len())),
                Poll::Ready(Err(err)) => Some(Err(err)),
                Poll::Pending => None,
            };
            if !state.step(outcome, DrainKind::PreWrite) {
                break;
            }
        }

        state.finish(&mut self.desynced, DrainKind::PreWrite)
    }

    /// Clears any OS-buffered RX bytes and drains stale RX bytes until the stream stays quiet
    /// for `config.drain_timeout` (or EOF).
    async fn drain_stale_rx(&mut self) -> Result<(), DigiDartError> {
        if self.config.drain_timeout.is_zero() {
            return self.drain_available_rx();
        }

        (self.purge_rx)(&mut self.io);

        let mut buf = [0_u8; DRAIN_BUFFER_BYTES];
        let mut state = SerialDrainState::default();

        while state.total_drained < MAX_DRAIN_BYTES {
            let outcome = tokio::time::timeout(self.config.drain_timeout, self.io.read(&mut buf))
                .await
                .ok();
            if !state.step(outcome, DrainKind::Desync) {
                break;
            }
        }

        state.finish(&mut self.desynced, DrainKind::Desync)
    }

    async fn finish_exchange_attempt<T>(
        &mut self,
        validated: Result<T, DigiDartError>,
        retry: RetryPolicy,
        attempt: usize,
        max_attempts: usize,
    ) -> Result<Option<T>, DigiDartError> {
        match validated {
            Ok(parsed) => {
                self.desynced = false;
                Ok(Some(parsed))
            }
            Err(err @ DigiDartError::Firmware(_)) => {
                // Firmware error status came in a valid framed response; wire stays synced.
                self.desynced = false;
                Err(err)
            }
            Err(err) => {
                if should_retry(retry, TransferStage::Read, true, attempt, max_attempts) {
                    tracing::warn!(
                        attempt = attempt.saturating_add(1),
                        error = %err,
                        "draining and retrying RS-232 exchange after framing error"
                    );
                    self.drain_stale_rx().await?;
                    return Ok(None);
                }
                Err(err)
            }
        }
    }

    /// Wraps an already-opened async stream (for example, `tokio::io::duplex` in tests).
    #[must_use]
    pub fn from_io(io: S, config: SerialConfig) -> Self {
        Self {
            config,
            desynced: false,
            io,
            purge_rx: noop_purge::<S>,
        }
    }

    #[cfg(test)]
    fn from_io_with_purge(io: S, config: SerialConfig, purge_rx: fn(&mut S)) -> Self {
        Self {
            config,
            desynced: false,
            io,
            purge_rx,
        }
    }

    /// Returns `true` if a prior serial operation failed or was cancelled before clean completion,
    /// meaning the next exchange will drain stale RX bytes for `drain_timeout` first.
    #[must_use]
    pub const fn is_desynced(&self) -> bool {
        self.desynced
    }

    async fn prepare_exchange(&mut self) -> Result<(), DigiDartError> {
        if self.desynced {
            self.drain_stale_rx().await?;
        } else {
            self.drain_available_rx()?;
        }
        // Mark desynced before awaiting serial I/O so dropping this future mid-flight triggers a
        // timed stale RX drain on the next operation.
        self.desynced = true;
        Ok(())
    }

    async fn raw_exchange<T, F>(
        &mut self,
        frame: &[u8],
        expected_total_rx_len: usize,
        retry: RetryPolicy,
        validate: F,
    ) -> Result<T, DigiDartError>
    where
        F: Fn(&[u8]) -> Result<T, DigiDartError>,
    {
        let max_attempts = self.config.max_retries.max(1);
        self.prepare_exchange().await?;

        let mut attempt = 0_usize;
        loop {
            let attempt_num = attempt.saturating_add(1);
            tracing::trace!(
                attempt = attempt_num,
                max_attempts,
                tx_len = frame.len(),
                expected_rx = expected_total_rx_len,
                "RS-232 serial exchange"
            );

            if !self
                .raw_exchange_write(frame, retry, attempt, max_attempts)
                .await?
            {
                attempt = attempt_num;
                continue;
            }

            let Some(raw) = self
                .raw_exchange_read(expected_total_rx_len, retry, attempt, max_attempts)
                .await?
            else {
                attempt = attempt_num;
                continue;
            };

            match self
                .finish_exchange_attempt(validate(&raw), retry, attempt, max_attempts)
                .await?
            {
                Some(parsed) => return Ok(parsed),
                None => attempt = attempt_num,
            }
        }
    }

    async fn raw_exchange_read(
        &mut self,
        expected_total_rx_len: usize,
        retry: RetryPolicy,
        attempt: usize,
        max_attempts: usize,
    ) -> Result<Option<Vec<u8>>, DigiDartError> {
        match self.read_response(expected_total_rx_len).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err((err, retryable)) => {
                if retryable
                    && should_retry(retry, TransferStage::Read, true, attempt, max_attempts)
                {
                    tracing::warn!(
                        attempt = attempt.saturating_add(1),
                        error = %err,
                        "draining and retrying RS-232 exchange after read failure"
                    );
                    self.drain_stale_rx().await?;
                    return Ok(None);
                }
                Err(err)
            }
        }
    }

    async fn raw_exchange_write(
        &mut self,
        frame: &[u8],
        retry: RetryPolicy,
        attempt: usize,
        max_attempts: usize,
    ) -> Result<bool, DigiDartError> {
        let Err(failure) = self.write_frame(frame).await else {
            return Ok(true);
        };
        if !failure.retryable
            || !should_retry(
                retry,
                TransferStage::Write,
                failure.bytes_sent,
                attempt,
                max_attempts,
            )
        {
            return Err(failure.err);
        }
        let attempt_num = attempt.saturating_add(1);
        if needs_drain_before_retry(TransferStage::Write, failure.bytes_sent) {
            tracing::warn!(
                attempt = attempt_num,
                error = %failure.err,
                "draining stale RX bytes before retrying RS-232 exchange after partial write"
            );
            self.drain_stale_rx().await?;
        } else {
            tracing::warn!(
                attempt = attempt_num,
                error = %failure.err,
                "retrying RS-232 exchange after write failure with zero bytes sent"
            );
        }
        Ok(false)
    }

    async fn read_response(
        &mut self,
        expected_len: usize,
    ) -> Result<Vec<u8>, (DigiDartError, bool)> {
        let mut buf = vec![0_u8; expected_len];
        let mut read = 0_usize;
        let timeout = read_timeout_for(&self.config, expected_len);

        let read_result = tokio::time::timeout(timeout, async {
            while let Some(slice) = buf.get_mut(read..) {
                if slice.is_empty() {
                    break;
                }
                let n = self.io.read(slice).await?;
                if n == 0 {
                    return Ok(false);
                }
                read = read.saturating_add(n);
            }
            Ok::<bool, io::Error>(true)
        })
        .await;

        match read_result {
            Ok(Ok(true)) => Ok(buf),
            Ok(Ok(false)) => Err((
                DigiDartError::Protocol(format!(
                    "serial short read (unexpected EOF): expected {expected_len} bytes, got {read}"
                )),
                false,
            )),
            Ok(Err(err)) => Err(map_io_error("read", &err)),
            Err(_elapsed) => Err((DigiDartError::Timeout, true)),
        }
    }

    async fn write_frame(&mut self, frame: &[u8]) -> Result<(), TransferFailure> {
        let mut written = 0_usize;
        let write_result = tokio::time::timeout(self.config.write_timeout, async {
            while let Some(pending) = frame.get(written..) {
                if pending.is_empty() {
                    break;
                }
                let n = self.io.write(pending).await?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "serial port accepted 0 bytes during write",
                    ));
                }
                written = written.saturating_add(n);
            }
            self.io.flush().await
        })
        .await;

        match write_result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => {
                let (mapped_err, retryable) = map_io_error("write", &err);
                Err(TransferFailure {
                    bytes_sent: written > 0,
                    err: mapped_err,
                    retryable,
                })
            }
            Err(_elapsed) => Err(TransferFailure {
                bytes_sent: written > 0,
                err: DigiDartError::Timeout,
                retryable: true,
            }),
        }
    }
}

impl<S> Transport for SerialTransport<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + Sync,
{
    fn exchange(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_rx_payload_len: usize,
        retry: RetryPolicy,
    ) -> Pin<Box<dyn Future<Output = Result<RawResponse, DigiDartError>> + Send + '_>> {
        let payload_vec = payload.to_vec();
        Box::pin(async move {
            let expected_total =
                checked_serial_frame_lengths(payload_vec.len(), expected_rx_payload_len)?;
            let frame = encode_serial_frame(opcode, &payload_vec, expected_rx_payload_len);
            self.raw_exchange(&frame, expected_total, retry, |raw| {
                parse_exchange_response("RS-232", raw, expected_rx_payload_len)
            })
            .await
        })
    }

    fn kind(&self) -> TransportKind {
        TransportKind::Serial
    }

    fn model(&self) -> DigiDartModel {
        self.config.model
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
        Box::pin(async move {
            if count == 0 {
                return Ok((Vec::new(), None));
            }
            let _end = start_channel.checked_add(count).ok_or_else(|| {
                DigiDartError::InvalidParameter(format!(
                    "spectrum channel range overflows u32: start={start_channel}, count={count}"
                ))
            })?;

            // Grow incrementally rather than pre-allocating `count as usize` to avoid OOM panics
            // on large caller-supplied counts.
            let mut out = Vec::new();
            let mut outcome: Option<CommandOutcome> = None;
            let mut cursor = start_channel;
            let mut remaining = count;

            while remaining > 0 {
                let chunk_count = remaining.min(opcodes::SERIAL_MAX_SPECTRUM_CHUNK);
                let frame = encode_serial_frame(
                    opcodes::READ_DATA,
                    &cursor.to_be_bytes(),
                    SERIAL_SPECTRUM_RX_PAYLOAD_LEN,
                );
                let (words, chunk_outcome) = self
                    .raw_exchange(
                        &frame,
                        SERIAL_SPECTRUM_RX_TOTAL_LEN,
                        RetryPolicy::Idempotent,
                        |raw| decode_serial_spectrum_chunk_with_outcome(raw, chunk_count as usize),
                    )
                    .await?;
                outcome = Some(match outcome {
                    Some(prev) => merge_outcomes(prev, chunk_outcome),
                    None => chunk_outcome,
                });
                out.extend(words);
                cursor = cursor.saturating_add(chunk_count);
                remaining = remaining.saturating_sub(chunk_count);
            }
            Ok((out, outcome))
        })
    }
}

#[derive(Clone, Copy)]
enum DrainKind {
    Desync,
    PreWrite,
}

#[derive(Default)]
struct SerialDrainState {
    consecutive_interrupts: usize,
    quiesced: bool,
    total_drained: usize,
}

impl SerialDrainState {
    fn finish(self, desynced: &mut bool, kind: DrainKind) -> Result<(), DigiDartError> {
        if !self.quiesced {
            *desynced = true;
            return Err(self.flooded_error(kind));
        }
        if self.total_drained > 0 {
            self.log_drained(kind);
        }
        Ok(())
    }

    fn flooded_error(&self, kind: DrainKind) -> DigiDartError {
        let total_drained = self.total_drained;
        let label = match kind {
            DrainKind::Desync => {
                tracing::warn!(
                    bytes = total_drained,
                    "RS-232 RX stream did not quiesce during desync drain"
                );
                "desync drain"
            }
            DrainKind::PreWrite => {
                tracing::warn!(
                    bytes = total_drained,
                    "RS-232 RX stream did not quiesce during pre-write drain"
                );
                "pre-write drain"
            }
        };
        DigiDartError::Desync(format!(
            "RS-232 RX stream flooded past {total_drained} bytes during {label}"
        ))
    }

    fn handle_eintr(&mut self, err: &io::Error, kind: DrainKind) -> bool {
        self.consecutive_interrupts = self.consecutive_interrupts.saturating_add(1);
        if self.consecutive_interrupts < MAX_CONSECUTIVE_INTERRUPTS {
            return true;
        }
        match kind {
            DrainKind::Desync => tracing::debug!(
                error = %err,
                "too many consecutive EINTR results during RS-232 RX desync drain"
            ),
            DrainKind::PreWrite => tracing::debug!(
                error = %err,
                "too many consecutive EINTR results during pre-write RS-232 RX drain"
            ),
        }
        false
    }

    fn handle_error(&mut self, err: &io::Error, kind: DrainKind) {
        match kind {
            DrainKind::Desync => {
                tracing::debug!(error = %err, "stopped RS-232 RX desync drain on error");
            }
            DrainKind::PreWrite => {
                tracing::debug!(error = %err, "stopped non-blocking RS-232 RX drain on error");
            }
        }
        self.quiesced = true;
    }

    fn log_drained(&self, kind: DrainKind) {
        match kind {
            DrainKind::Desync => tracing::warn!(
                bytes = self.total_drained,
                "drained stale RS-232 RX bytes during desync recovery"
            ),
            DrainKind::PreWrite => tracing::warn!(
                bytes = self.total_drained,
                "purged stale buffered RS-232 RX bytes before write"
            ),
        }
    }

    fn step(&mut self, outcome: Option<io::Result<usize>>, kind: DrainKind) -> bool {
        let Some(res) = outcome else {
            self.quiesced = true;
            return false;
        };
        match res {
            Ok(0) => {
                self.quiesced = true;
                false
            }
            Ok(n) => {
                self.consecutive_interrupts = 0;
                self.total_drained = self.total_drained.saturating_add(n);
                true
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => self.handle_eintr(&err, kind),
            Err(err) => {
                self.handle_error(&err, kind);
                false
            }
        }
    }
}

fn purge_serial_stream(stream: &mut SerialStream) {
    if let Err(err) = tokio_serial::SerialPort::clear(stream, tokio_serial::ClearBuffer::Input) {
        tracing::debug!(error = %err, "failed to clear OS serial input buffer");
    }
}

const fn noop_purge<S>(_stream: &mut S) {}

/// Validates that `tx_len = 10 + payload_len` and `rx_len = 2 + expected_rx_payload_len`
/// fit in the big-endian `u32` RS-232 framing header, returning `rx_len`.
fn checked_serial_frame_lengths(
    payload_len: usize,
    expected_rx_payload_len: usize,
) -> Result<usize, DigiDartError> {
    let _tx_len = payload_len
        .checked_add(10)
        .filter(|&n| u32::try_from(n).is_ok())
        .ok_or_else(|| {
            DigiDartError::InvalidParameter(format!(
                "RS-232 TX payload length {payload_len} exceeds u32 frame limit"
            ))
        })?;
    expected_rx_payload_len
        .checked_add(2)
        .filter(|&n| u32::try_from(n).is_ok())
        .ok_or_else(|| {
            DigiDartError::InvalidParameter(format!(
                "RS-232 expected RX payload length {expected_rx_payload_len} exceeds u32 frame limit"
            ))
        })
}

fn read_timeout_for(config: &SerialConfig, expected_len: usize) -> Duration {
    let byte_count = u32::try_from(expected_len).unwrap_or(u32::MAX);
    let per_byte = config.read_per_byte_timeout.saturating_mul(byte_count);
    config.read_timeout.saturating_add(per_byte)
}

fn map_io_error(op: &str, err: &io::Error) -> (DigiDartError, bool) {
    if err.kind() == io::ErrorKind::TimedOut {
        return (DigiDartError::Timeout, true);
    }
    let retryable = !matches!(
        err.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::NotConnected
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::InvalidInput
            | io::ErrorKind::PermissionDenied
    );
    (
        DigiDartError::Transport(format!("serial {op} failed: {err}")),
        retryable,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use super::*;

    #[derive(Debug, Default)]
    struct FaultState {
        always_flood_rx: bool,
        always_interrupt_rx: bool,
        eof_on_empty_rx: bool,
        read_calls: usize,
        read_errors: VecDeque<(usize, io::ErrorKind)>,
        reply_on_full_write: Option<Vec<u8>>,
        rx_max_chunk: Option<usize>,
        rx_queue: Vec<u8>,
        tx_log: Vec<u8>,
        write_actions: VecDeque<WriteAction>,
        write_calls: usize,
    }

    #[derive(Debug, Clone)]
    enum WriteAction {
        AcceptAll,
        ErrorBeforeWrite {
            err_kind: io::ErrorKind,
        },
        PartialThenError {
            bytes: usize,
            err_kind: io::ErrorKind,
            inject_rx_on_error: Vec<u8>,
        },
    }

    #[derive(Clone)]
    struct FaultyStream {
        state: Arc<Mutex<FaultState>>,
    }

    impl FaultyStream {
        fn new(state: Arc<Mutex<FaultState>>) -> Self {
            Self { state }
        }

        fn poll_read_locked(guard: &mut FaultState, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            guard.read_calls = guard.read_calls.saturating_add(1);
            if guard.always_interrupt_rx {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "injected persistent EINTR",
                )));
            }
            if let Some(&(target_call, err_kind)) = guard.read_errors.front()
                && guard.read_calls == target_call
            {
                guard.read_errors.pop_front();
                return Poll::Ready(Err(io::Error::new(err_kind, "injected read error")));
            }
            if guard.always_flood_rx {
                let n = buf.remaining().min(512);
                let fill = vec![0xFF_u8; n];
                buf.put_slice(&fill);
                return Poll::Ready(Ok(()));
            }
            if !guard.rx_queue.is_empty() {
                let cap = guard.rx_max_chunk.unwrap_or_else(|| buf.remaining());
                let n = buf.remaining().min(guard.rx_queue.len()).min(cap);
                if let Some(chunk) = guard.rx_queue.get(..n) {
                    buf.put_slice(chunk);
                }
                guard.rx_queue.drain(..n);
                return Poll::Ready(Ok(()));
            }
            if guard.eof_on_empty_rx {
                return Poll::Ready(Ok(()));
            }
            Poll::Pending
        }

        fn poll_write_locked(guard: &mut FaultState, buf: &[u8]) -> Poll<io::Result<usize>> {
            guard.write_calls = guard.write_calls.saturating_add(1);
            let action = guard
                .write_actions
                .pop_front()
                .unwrap_or(WriteAction::AcceptAll);
            match action {
                WriteAction::AcceptAll => {
                    guard.tx_log.extend_from_slice(buf);
                    if let Some(reply) = guard.reply_on_full_write.take() {
                        guard.rx_queue.extend_from_slice(&reply);
                    }
                    Poll::Ready(Ok(buf.len()))
                }
                WriteAction::PartialThenError {
                    bytes,
                    err_kind,
                    inject_rx_on_error,
                } => {
                    let take = bytes.min(buf.len());
                    if let Some(prefix) = buf.get(..take) {
                        guard.tx_log.extend_from_slice(prefix);
                    }
                    guard.rx_queue.extend_from_slice(&inject_rx_on_error);
                    guard
                        .write_actions
                        .push_front(WriteAction::ErrorBeforeWrite { err_kind });
                    Poll::Ready(Ok(take))
                }
                WriteAction::ErrorBeforeWrite { err_kind } => {
                    Poll::Ready(Err(io::Error::new(err_kind, "injected write error")))
                }
            }
        }
    }

    impl AsyncRead for FaultyStream {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Self::poll_read_locked(&mut self.state.lock().expect("fault mutex poisoned"), buf)
        }
    }

    impl AsyncWrite for FaultyStream {
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Self::poll_write_locked(&mut self.state.lock().expect("fault mutex poisoned"), buf)
        }
    }

    fn fast_config() -> SerialConfig {
        SerialConfig {
            read_timeout: Duration::from_millis(80),
            read_per_byte_timeout: Duration::from_millis(1),
            write_timeout: Duration::from_millis(80),
            max_retries: 2,
            drain_timeout: Duration::from_millis(40),
            ..SerialConfig::default()
        }
    }

    #[tokio::test]
    async fn serial_exchange_frames_header_and_parses_response() {
        let (client, mut peer) = tokio::io::duplex(1024);
        let mut transport = SerialTransport::from_io(client, fast_config());
        assert_eq!(transport.kind(), TransportKind::Serial);
        assert_eq!(transport.model(), DigiDartModel::DigiDart);
        assert_eq!(transport.transport_serial_number(), None);

        let peer_task = tokio::spawn(async move {
            let mut req = [0_u8; 14];
            peer.read_exact(&mut req).await.unwrap();
            assert_eq!(
                req,
                [
                    0x00, 0x00, 0x00, 14, // tx_len_be = 14
                    0x00, 0x00, 0x00, 6, // rx_len_be = 6
                    0x10, 0x00, // opcode 0x0010 LE
                    0x11, 0x22, 0x33, 0x44, // payload
                ]
            );
            peer.write_all(&[0x00, 0x00, 0x00, 0x00, 0x01, 0x00])
                .await
                .unwrap();
        });

        let resp = transport
            .exchange(
                0x0010,
                &[0x11, 0x22, 0x33, 0x44],
                4,
                RetryPolicy::Idempotent,
            )
            .await
            .unwrap();
        peer_task.await.unwrap();

        assert_eq!(
            resp,
            RawResponse {
                macro_code: 0x00,
                micro_code: 0x00,
                payload: vec![0x00, 0x00, 0x01, 0x00],
            }
        );
        assert!(!transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_read_channels_chunks_by_128_via_opcode_0x00bb() {
        let (client, mut peer) = tokio::io::duplex(4096);
        let mut transport = SerialTransport::from_io(client, fast_config());

        let peer_task = tokio::spawn(async move {
            for (chunk_idx, expected_start) in [10_u32, 138_u32].into_iter().enumerate() {
                let mut req = [0_u8; 14];
                peer.read_exact(&mut req).await.unwrap();
                assert_eq!(&req[0..4], &14_u32.to_be_bytes());
                assert_eq!(&req[4..8], &514_u32.to_be_bytes());
                assert_eq!(&req[8..10], &opcodes::READ_DATA.to_le_bytes());
                assert_eq!(&req[10..14], &expected_start.to_be_bytes());

                let mut resp = Vec::with_capacity(514);
                resp.extend_from_slice(&[0x00, 0x00]);
                for i in 0_u32..128 {
                    let mut word = u32::try_from(chunk_idx).unwrap_or(0) * 1_000 + i + 1;
                    if i == 5 {
                        word |= 0x8000_0000;
                    }
                    resp.extend_from_slice(&word.to_be_bytes());
                }
                peer.write_all(&resp).await.unwrap();
            }
        });

        let channels = transport.read_channels(10, 200).await.unwrap();
        peer_task.await.unwrap();

        assert_eq!(channels.len(), 200);
        for i in 0_u32..128 {
            let mut expected = i + 1;
            if i == 5 {
                expected |= 0x8000_0000;
            }
            assert_eq!(channels.get(i as usize).copied(), Some(expected));
        }
        for i in 0_u32..72 {
            let mut expected = 1_000 + i + 1;
            if i == 5 {
                expected |= 0x8000_0000;
            }
            assert_eq!(channels.get((128 + i) as usize).copied(), Some(expected));
        }
        assert!(!transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_read_channels_zero_count_and_overflow() {
        let (client, _peer) = tokio::io::duplex(256);
        let mut transport = SerialTransport::from_io(client, fast_config());

        assert_eq!(
            transport.read_channels(0, 0).await.unwrap(),
            Vec::<u32>::new()
        );
        assert_eq!(
            transport.read_channels(u32::MAX, 0).await.unwrap(),
            Vec::<u32>::new()
        );
        assert!(matches!(
            transport.read_channels(u32::MAX - 5, 10).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
    }

    #[tokio::test]
    async fn serial_read_channels_firmware_error_keeps_wire_synced() {
        let (client, mut peer) = tokio::io::duplex(4096);
        let mut transport = SerialTransport::from_io(client, fast_config());

        let peer_task = tokio::spawn(async move {
            let mut req1 = [0_u8; 14];
            peer.read_exact(&mut req1).await.unwrap();
            let mut resp1 = vec![0x00, 0x00];
            resp1.resize(514, 0x00);
            peer.write_all(&resp1).await.unwrap();

            let mut req2 = [0_u8; 14];
            peer.read_exact(&mut req2).await.unwrap();
            let mut resp2 = vec![0x83, 0x89];
            resp2.resize(514, 0x00);
            peer.write_all(&resp2).await.unwrap();
        });

        let err = transport.read_channels(0, 256).await.unwrap_err();
        peer_task.await.unwrap();
        assert!(
            matches!(
                &err,
                DigiDartError::Firmware(fw)
                    if fw.kind == crate::error::FirmwareErrorKind::HardwareFailure
            ),
            "expected Firmware error, got {err:?}"
        );
        assert!(!transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_desync_drains_stale_bytes_after_cancelled_exchange() {
        use tokio::sync::Notify;

        let (client, mut peer) = tokio::io::duplex(1024);
        let cfg = SerialConfig {
            drain_timeout: Duration::from_millis(80),
            ..fast_config()
        };
        let mut transport = SerialTransport::from_io(client, cfg);

        let req1_received = Arc::new(Notify::new());
        let req1_cancelled = Arc::new(Notify::new());
        let stale_sent = Arc::new(Notify::new());
        let p_req1_received = Arc::clone(&req1_received);
        let p_req1_cancelled = Arc::clone(&req1_cancelled);
        let p_stale_sent = Arc::clone(&stale_sent);

        let peer_task = tokio::spawn(async move {
            // Read request 1, synchronize cancellation, then inject stale bytes.
            let mut req1 = [0_u8; 10];
            peer.read_exact(&mut req1).await.unwrap();
            assert_eq!(&req1[8..10], &0x007D_u16.to_le_bytes());

            p_req1_received.notify_one();
            p_req1_cancelled.notified().await;
            peer.write_all(&[0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE])
                .await
                .unwrap();
            p_stale_sent.notify_one();

            // Read request 2 and reply with its own response.
            let mut req2 = [0_u8; 10];
            peer.read_exact(&mut req2).await.unwrap();
            assert_eq!(&req2[8..10], &0x009A_u16.to_le_bytes());
            peer.write_all(&[0x00, 0x00, 0x12, 0x34, 0x56, 0x78])
                .await
                .unwrap();
        });

        let unexpected = tokio::select! {
            res = transport.exchange(0x007D, &[], 4, RetryPolicy::Idempotent) => Some(res),
            () = req1_received.notified() => None,
        };
        assert!(
            unexpected.is_none(),
            "first exchange must be cancelled, got {unexpected:?}"
        );
        assert!(transport.is_desynced());
        req1_cancelled.notify_one();
        stale_sent.notified().await;

        let second = transport
            .exchange(0x009A, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap();
        peer_task.await.unwrap();

        assert_eq!(second.payload, vec![0x12, 0x34, 0x56, 0x78]);
        assert!(!transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_pre_write_drains_buffered_stale_bytes_without_waiting_drain_timeout() {
        let (client, mut peer) = tokio::io::duplex(1024);
        let cfg = SerialConfig {
            drain_timeout: Duration::from_secs(5),
            ..fast_config()
        };
        let mut transport = SerialTransport::from_io(client, cfg);

        // Pre-populate stale bytes before the very first exchange (`desynced == false`).
        peer.write_all(&[0xAA, 0xBB, 0xCC, 0xDD]).await.unwrap();
        tokio::task::yield_now().await;

        let peer_task = tokio::spawn(async move {
            let mut req = [0_u8; 10];
            peer.read_exact(&mut req).await.unwrap();
            assert_eq!(&req[8..10], &0x007D_u16.to_le_bytes());
            peer.write_all(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x2A])
                .await
                .unwrap();
        });

        let start = Instant::now();
        let resp = transport
            .exchange(0x007D, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap();
        peer_task.await.unwrap();

        assert_eq!(resp.payload, vec![0x00, 0x00, 0x00, 0x2A]);
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "non-desynced pre-write drain must not wait for drain_timeout"
        );
    }

    #[tokio::test]
    async fn serial_timeout_maps_to_timeout_error() {
        use tokio::sync::Notify;

        let (client, mut peer) = tokio::io::duplex(1024);
        let cfg = SerialConfig {
            read_timeout: Duration::from_millis(50),
            read_per_byte_timeout: Duration::from_millis(1),
            max_retries: 1,
            ..fast_config()
        };
        let mut transport = SerialTransport::from_io(client, cfg);

        let release_peer = Arc::new(Notify::new());
        let p_release = Arc::clone(&release_peer);
        let peer_task = tokio::spawn(async move {
            let mut req = [0_u8; 10];
            peer.read_exact(&mut req).await.unwrap();
            p_release.notified().await;
        });

        let err = transport
            .exchange(0x007D, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap_err();
        release_peer.notify_one();
        assert_eq!(err, DigiDartError::Timeout);
        assert!(transport.is_desynced());
        peer_task.await.unwrap();
    }

    #[tokio::test]
    async fn serial_short_read_and_eof_return_protocol_error() {
        // Partial frame then EOF
        let (client, mut peer) = tokio::io::duplex(1024);
        let mut transport = SerialTransport::from_io(client, fast_config());

        let peer_task = tokio::spawn(async move {
            let mut req = [0_u8; 10];
            peer.read_exact(&mut req).await.unwrap();
            peer.write_all(&[0x00, 0x00, 0x01]).await.unwrap();
            drop(peer);
        });

        let err = transport
            .exchange(0x007D, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap_err();
        peer_task.await.unwrap();
        assert!(
            matches!(&err, DigiDartError::Protocol(msg) if msg.contains("EOF") || msg.contains("short read")),
            "expected EOF/short-read Protocol error, got {err:?}"
        );

        // Immediate EOF (0 bytes)
        let (client2, mut peer2) = tokio::io::duplex(1024);
        let mut transport2 = SerialTransport::from_io(client2, fast_config());
        let peer_task2 = tokio::spawn(async move {
            let mut req = [0_u8; 10];
            peer2.read_exact(&mut req).await.unwrap();
            drop(peer2);
        });
        let err2 = transport2
            .exchange(0x00A5, &[], 0, RetryPolicy::Idempotent)
            .await
            .unwrap_err();
        peer_task2.await.unwrap();
        assert!(matches!(err2, DigiDartError::Protocol(_)));
    }

    #[tokio::test]
    async fn serial_write_only_never_resends_after_partial_write() {
        let state = Arc::new(Mutex::new(FaultState::default()));
        state
            .lock()
            .unwrap()
            .write_actions
            .push_back(WriteAction::PartialThenError {
                bytes: 4,
                err_kind: io::ErrorKind::Interrupted,
                inject_rx_on_error: Vec::new(),
            });
        let mut transport =
            SerialTransport::from_io(FaultyStream::new(Arc::clone(&state)), fast_config());

        let err = transport
            .exchange(0x00A5, &[], 0, RetryPolicy::WriteOnly)
            .await
            .unwrap_err();
        assert!(matches!(err, DigiDartError::Transport(_)));
        let guard = state.lock().unwrap();
        assert_eq!(
            guard.tx_log.len(),
            4,
            "WriteOnly must never resend after partial TX"
        );
        assert_eq!(guard.write_calls, 2);
        assert!(transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_write_only_retries_once_when_zero_bytes_sent() {
        let state = Arc::new(Mutex::new(FaultState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard
                .write_actions
                .push_back(WriteAction::ErrorBeforeWrite {
                    err_kind: io::ErrorKind::Interrupted,
                });
            guard.reply_on_full_write = Some(vec![0x00, 0x00]);
        }
        let mut transport =
            SerialTransport::from_io(FaultyStream::new(Arc::clone(&state)), fast_config());

        let resp = transport
            .exchange(0x00A5, &[], 0, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        assert_eq!(resp.macro_code, 0);
        assert_eq!(state.lock().unwrap().write_calls, 2);
        assert!(!transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_never_retry_policy_stops_after_first_zero_byte_error() {
        let state = Arc::new(Mutex::new(FaultState::default()));
        state
            .lock()
            .unwrap()
            .write_actions
            .push_back(WriteAction::ErrorBeforeWrite {
                err_kind: io::ErrorKind::Interrupted,
            });
        let mut transport =
            SerialTransport::from_io(FaultyStream::new(Arc::clone(&state)), fast_config());

        let err = transport
            .exchange(0x00B6, &[], 0, RetryPolicy::Never)
            .await
            .unwrap_err();
        assert!(matches!(err, DigiDartError::Transport(_)));
        assert_eq!(state.lock().unwrap().write_calls, 1);
    }

    #[tokio::test]
    async fn serial_idempotent_drains_stale_bytes_before_retry_on_read_timeout() {
        let (client, mut peer) = tokio::io::duplex(1024);
        let cfg = SerialConfig {
            read_timeout: Duration::from_millis(50),
            read_per_byte_timeout: Duration::from_millis(1),
            max_retries: 2,
            drain_timeout: Duration::from_millis(200),
            ..fast_config()
        };
        let mut transport = SerialTransport::from_io(client, cfg);

        let peer_task = tokio::spawn(async move {
            // Attempt 1: delay longer than read_timeout (56ms) yet well inside drain_timeout.
            let mut req1 = [0_u8; 10];
            peer.read_exact(&mut req1).await.unwrap();
            tokio::time::sleep(Duration::from_millis(120)).await;
            peer.write_all(&[0x99, 0x88, 0x77, 0x66, 0x55, 0x44])
                .await
                .unwrap();

            // Attempt 2: respond with valid frame.
            let mut req2 = [0_u8; 10];
            peer.read_exact(&mut req2).await.unwrap();
            assert_eq!(req2, req1);
            peer.write_all(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x7F])
                .await
                .unwrap();
        });

        let resp = transport
            .exchange(0x007D, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap();
        peer_task.await.unwrap();
        assert_eq!(resp.payload, vec![0x00, 0x00, 0x00, 0x7F]);
        assert!(!transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_idempotent_drains_stale_bytes_after_partial_write_before_retry() {
        let state = Arc::new(Mutex::new(FaultState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard
                .write_actions
                .push_back(WriteAction::PartialThenError {
                    bytes: 4,
                    err_kind: io::ErrorKind::Interrupted,
                    inject_rx_on_error: vec![0xDE, 0xAD, 0xBE, 0xEF],
                });
            guard.reply_on_full_write = Some(vec![0x00, 0x00, 0x11, 0x22]);
        }
        let cfg = SerialConfig {
            drain_timeout: Duration::from_millis(5),
            ..fast_config()
        };
        let mut transport = SerialTransport::from_io(FaultyStream::new(Arc::clone(&state)), cfg);

        let resp = transport
            .exchange(0x007D, &[], 2, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(resp.payload, vec![0x11, 0x22]);
        let guard = state.lock().unwrap();
        assert_eq!(guard.write_calls, 3); // partial + injected error + full retry
        assert_eq!(guard.tx_log.len(), 14); // 4 partial + 10 retry
        assert_eq!(guard.rx_queue, Vec::<u8>::new());
        drop(guard);
        assert!(!transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_read_channels_huge_count_does_not_oom_panic() {
        let state = Arc::new(Mutex::new(FaultState {
            eof_on_empty_rx: true,
            ..FaultState::default()
        }));
        let mut transport = SerialTransport::from_io(FaultyStream::new(state), fast_config());

        let err = transport.read_channels(0, u32::MAX).await.unwrap_err();
        assert!(matches!(err, DigiDartError::Protocol(_)));
    }

    #[tokio::test]
    async fn serial_drain_errors_when_stream_floods() {
        let state = Arc::new(Mutex::new(FaultState {
            always_flood_rx: true,
            ..FaultState::default()
        }));
        let mut transport = SerialTransport::from_io(FaultyStream::new(state), fast_config());

        let err = transport
            .exchange(0x007D, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap_err();
        assert!(matches!(err, DigiDartError::Desync(_)));
        assert!(transport.is_desynced());

        // Also verify desynced timed drain triggers Desync when > 64 KiB floods.
        let err2 = transport
            .exchange(0x007D, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap_err();
        assert!(matches!(err2, DigiDartError::Desync(_)));
        assert!(transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_drain_trickled_2byte_reads_succeeds() {
        // Pre-write non-blocking drain: 257 x 2-byte reads = 514 bytes (> 128 read calls).
        let state = Arc::new(Mutex::new(FaultState {
            rx_queue: vec![0xAA_u8; 514],
            rx_max_chunk: Some(2),
            reply_on_full_write: Some(vec![0x00, 0x00, 0x12, 0x34]),
            ..FaultState::default()
        }));
        let mut transport =
            SerialTransport::from_io(FaultyStream::new(Arc::clone(&state)), fast_config());
        let resp = transport
            .exchange(0x007D, &[], 2, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(resp.payload, vec![0x12, 0x34]);
        assert!(state.lock().unwrap().read_calls > 257);

        // Desynced timed drain: another 257 x 2-byte reads = 514 bytes.
        {
            let mut guard = state.lock().unwrap();
            guard.rx_queue = vec![0xBB_u8; 514];
            guard.read_calls = 0;
            guard.reply_on_full_write = Some(vec![0x00, 0x00, 0x56, 0x78]);
        }
        transport.desynced = true;
        let resp2 = transport
            .exchange(0x007D, &[], 2, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(resp2.payload, vec![0x56, 0x78]);
        assert!(state.lock().unwrap().read_calls > 257);
        assert!(!transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_drain_continues_past_interrupted_error() {
        // Pre-write non-blocking drain sees [2 bytes, EINTR, 2 bytes, Pending].
        let state = Arc::new(Mutex::new(FaultState {
            rx_queue: vec![0xDE, 0xAD, 0xBE, 0xEF],
            rx_max_chunk: Some(2),
            reply_on_full_write: Some(vec![0x00, 0x00, 0x12, 0x34]),
            ..FaultState::default()
        }));
        state
            .lock()
            .unwrap()
            .read_errors
            .push_back((2, io::ErrorKind::Interrupted));

        let mut transport =
            SerialTransport::from_io(FaultyStream::new(Arc::clone(&state)), fast_config());
        let resp = transport
            .exchange(0x007D, &[], 2, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(resp.payload, vec![0x12, 0x34]);

        // Desynced timed drain also continues past EINTR.
        {
            let mut guard = state.lock().unwrap();
            guard.rx_queue = vec![0xCA, 0xFE, 0xBA, 0xBE];
            guard.read_calls = 0;
            guard.read_errors.clear();
            guard.read_errors.push_back((2, io::ErrorKind::Interrupted));
            guard.reply_on_full_write = Some(vec![0x00, 0x00, 0x56, 0x78]);
        }
        transport.desynced = true;
        let resp2 = transport
            .exchange(0x007D, &[], 2, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(resp2.payload, vec![0x56, 0x78]);
        assert!(!transport.is_desynced());

        // Persistent EINTR loop is bounded instead of spinning forever.
        let eintr_state = Arc::new(Mutex::new(FaultState {
            always_interrupt_rx: true,
            ..FaultState::default()
        }));
        let mut eintr_transport =
            SerialTransport::from_io(FaultyStream::new(Arc::clone(&eintr_state)), fast_config());
        let err = eintr_transport
            .exchange(0x007D, &[], 2, RetryPolicy::Idempotent)
            .await
            .unwrap_err();
        assert!(matches!(err, DigiDartError::Desync(_)));
        assert_eq!(
            eintr_state.lock().unwrap().read_calls,
            MAX_CONSECUTIVE_INTERRUPTS
        );
        assert!(eintr_transport.is_desynced());
    }

    #[tokio::test]
    async fn serial_purge_hook_called_on_pre_write_and_desync_drain() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static PURGE_CALLS: AtomicUsize = AtomicUsize::new(0);

        fn count_purge(_stream: &mut FaultyStream) {
            PURGE_CALLS.fetch_add(1, Ordering::SeqCst);
        }

        PURGE_CALLS.store(0, Ordering::SeqCst);
        let state = Arc::new(Mutex::new(FaultState {
            reply_on_full_write: Some(vec![0x00, 0x00]),
            ..FaultState::default()
        }));
        let mut transport = SerialTransport::from_io_with_purge(
            FaultyStream::new(Arc::clone(&state)),
            fast_config(),
            count_purge,
        );

        transport
            .exchange(0x00A5, &[], 0, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(PURGE_CALLS.load(Ordering::SeqCst), 1);

        state.lock().unwrap().reply_on_full_write = Some(vec![0x00, 0x00]);
        transport.desynced = true;
        transport
            .exchange(0x00A5, &[], 0, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(PURGE_CALLS.load(Ordering::SeqCst), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serial_purge_serial_stream_clears_os_input_buffer() {
        let (mut master, mut slave) = SerialStream::pair().unwrap();
        slave.write_all(&[0xDE, 0xAD, 0xBE, 0xEF]).await.unwrap();
        slave.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(15)).await;

        purge_serial_stream(&mut master);

        let mut buf = [0_u8; 8];
        let res = tokio::time::timeout(Duration::from_millis(20), master.read(&mut buf)).await;
        assert!(
            res.is_err(),
            "expected stale PTY input bytes to be cleared by ClearBuffer::Input"
        );
    }

    #[tokio::test]
    async fn serial_write_only_does_not_retry_after_read_timeout() {
        let (client, mut peer) = tokio::io::duplex(1024);
        let cfg = SerialConfig {
            read_timeout: Duration::from_millis(50),
            read_per_byte_timeout: Duration::from_millis(1),
            max_retries: 2,
            ..fast_config()
        };
        let mut transport = SerialTransport::from_io(client, cfg);

        let peer_task = tokio::spawn(async move {
            let mut req1 = [0_u8; 10];
            peer.read_exact(&mut req1).await.unwrap();
            let mut req2 = [0_u8; 10];
            let second =
                tokio::time::timeout(Duration::from_millis(150), peer.read(&mut req2)).await;
            assert!(
                matches!(second, Err(_) | Ok(Ok(0))),
                "WriteOnly must never resend after read timeout, got {second:?}"
            );
        });

        let err = transport
            .exchange(0x00A5, &[], 0, RetryPolicy::WriteOnly)
            .await
            .unwrap_err();
        assert_eq!(err, DigiDartError::Timeout);
        assert!(transport.is_desynced());
        peer_task.await.unwrap();
    }

    #[tokio::test]
    async fn serial_write_only_does_not_retry_after_read_error() {
        let state = Arc::new(Mutex::new(FaultState::default()));
        // read_calls == 1 is the pre-write non-blocking drain (returns Pending),
        // read_calls == 2 is the actual response read after full TX.
        state
            .lock()
            .unwrap()
            .read_errors
            .push_back((2, io::ErrorKind::Interrupted));

        let mut transport =
            SerialTransport::from_io(FaultyStream::new(Arc::clone(&state)), fast_config());
        let err = transport
            .exchange(0x00A5, &[], 0, RetryPolicy::WriteOnly)
            .await
            .unwrap_err();
        assert!(matches!(err, DigiDartError::Transport(_)));
        assert_eq!(state.lock().unwrap().write_calls, 1);
        assert!(transport.is_desynced());
    }

    #[test]
    fn serial_config_model_builder() {
        let cfg = SerialConfig::default().model(DigiDartModel::DigiDartLf);
        assert_eq!(cfg.model, DigiDartModel::DigiDartLf);
        assert_eq!(cfg.baud_rate, 38_400);
    }

    #[test]
    fn serial_read_timeout_formula_and_frame_bounds() {
        let cfg = SerialConfig::default();
        assert_eq!(
            read_timeout_for(&cfg, 6),
            Duration::from_secs(10) + Duration::from_millis(30)
        );
        assert_eq!(
            read_timeout_for(&cfg, 514),
            Duration::from_secs(10) + Duration::from_millis(2_570)
        );
        assert_eq!(
            read_timeout_for(&cfg, usize::MAX),
            Duration::from_secs(10)
                .saturating_add(Duration::from_millis(5).saturating_mul(u32::MAX))
        );

        assert_eq!(checked_serial_frame_lengths(4, 6).unwrap(), 8);
        assert!(matches!(
            checked_serial_frame_lengths(u32::MAX as usize, 0),
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            checked_serial_frame_lengths(0, u32::MAX as usize),
            Err(DigiDartError::InvalidParameter(_))
        ));

        assert!(matches!(
            parse_exchange_response("RS-232", &[0x00], 0),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            parse_exchange_response("RS-232", &[0x00, 0x00, 0x01], 2),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            parse_exchange_response("RS-232", &[0x00, 0x00, 0x01, 0x02, 0x03], 2),
            Err(DigiDartError::Protocol(_))
        ));
    }

    #[test]
    fn serial_open_nonexistent_port_returns_transport_error() {
        let err =
            SerialTransport::open("/dev/nonexistent-digidart-tty-000", SerialConfig::default())
                .unwrap_err();
        assert!(matches!(err, DigiDartError::Transport(_)));
    }

    #[test]
    fn serial_config_defaults_and_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        let cfg = SerialConfig::default();
        assert_eq!(cfg.baud_rate, 38_400);
        assert_eq!(cfg.read_timeout, Duration::from_secs(10));
        assert_eq!(cfg.read_per_byte_timeout, Duration::from_millis(5));
        assert_eq!(cfg.write_timeout, Duration::from_secs(5));
        assert_eq!(cfg.max_retries, 2);
        assert_eq!(cfg.drain_timeout, Duration::from_millis(100));
        assert_eq!(cfg.model, DigiDartModel::DigiDart);
        assert_eq!(cfg.min_gain, 88_437);

        assert_send_sync::<SerialTransport>();
        assert_send_sync::<SerialConfig>();
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serial_config_serde_round_trip() {
        let cfg = SerialConfig {
            baud_rate: 115_200,
            read_timeout: Duration::from_secs(4),
            read_per_byte_timeout: Duration::from_millis(2),
            write_timeout: Duration::from_secs(3),
            max_retries: 3,
            drain_timeout: Duration::from_millis(50),
            model: DigiDartModel::DigiDartLf,
            min_gain: 90_000,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let decoded: SerialConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, cfg);
    }
}
