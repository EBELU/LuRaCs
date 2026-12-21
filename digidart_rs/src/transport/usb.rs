//! Async USB Bulk IN/OUT transport built on `nusb`.
//!
//! Implements device discovery (`VID 0x0A2D`, `PID 0x0005` / `0x0021`), zero-traffic open
//! (no firmware commands sent during connect), USB bulk dialog framing with 64-byte padding,
//! cancel-safe desync recovery, [`RetryPolicy`] enforcement, and `8192`-channel `READ_DATA`
//! (`0x00BB`) chunking.

use std::any::Any;
use std::fmt;
use std::pin::Pin;
use std::time::Duration;

#[cfg(not(target_os = "android"))]
use nusb::MaybeFuture as _;
use nusb::descriptors::language_id;
use nusb::transfer::{Buffer, Bulk, Completion, In, Out, TransferError};
use nusb::{Device, Endpoint, Interface};

use crate::error::{CommandOutcome, DigiDartError, merge_outcomes};
use crate::protocol::opcodes;
use crate::protocol::scaling::DEFAULT_MIN_GAIN;
use crate::transport::{
    ChannelRead, DigiDartModel, RawResponse, RetryPolicy, TransferFailure, TransferStage,
    Transport, TransportKind, decode_usb_spectrum_chunk_with_outcome, encode_usb_frame,
    encode_usb_frame_raw_rx, needs_drain_before_retry, parse_exchange_response, should_retry,
};

/// ORTEC USB vendor ID (`0x0A2D`).
pub const ORTEC_VID: u16 = 0x0A2D;
/// USB product ID for classic ORTEC `digiDART` (`0x0005`).
pub const DIGIDART_PID: u16 = 0x0005;
/// USB product ID for ORTEC `digiDART-LF` (`0x0021`).
pub const DIGIDART_LF_PID: u16 = 0x0021;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_RETRIES: usize = 2;
const DEFAULT_DRAIN_TIMEOUT: Duration = Duration::from_millis(100);
const SERIAL_DESCRIPTOR_TIMEOUT: Duration = Duration::from_secs(1);

const BULK_TRANSFER_TYPE_MASK: u8 = 0x03;
const BULK_TRANSFER_TYPE: u8 = 0x02;
const ENDPOINT_DIRECTION_IN_MASK: u8 = 0x80;
const DRAIN_BUFFER_TARGET_BYTES: usize = 512;
const MAX_DRAIN_ITERATIONS: usize = 128;

/// Discovered ORTEC `digiDART` or `digiDART-LF` USB device summary.
#[derive(Clone)]
#[non_exhaustive]
pub struct UsbDeviceInfo {
    /// Hardware model variant inferred from [`Self::product_id`].
    pub model: DigiDartModel,
    /// USB product ID ([`DIGIDART_PID`] or [`DIGIDART_LF_PID`]).
    pub product_id: u16,
    /// Cached USB product string descriptor, if exposed by the OS without device I/O.
    pub product_string: Option<String>,
    #[cfg(not(target_os = "android"))]
    raw: nusb::DeviceInfo,
    /// Cached USB serial number string descriptor, if exposed by the OS without device I/O.
    pub serial_number: Option<String>,
    /// USB vendor ID ([`ORTEC_VID`]).
    pub vendor_id: u16,
}

impl fmt::Debug for UsbDeviceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsbDeviceInfo")
            .field("vendor_id", &format_args!("0x{:04X}", self.vendor_id))
            .field("product_id", &format_args!("0x{:04X}", self.product_id))
            .field("model", &self.model)
            .field("serial_number", &self.serial_number)
            .field("product_string", &self.product_string)
            .finish_non_exhaustive()
    }
}

/// Configuration for [`UsbTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct UsbConfig {
    /// Timeout used to drain stale Bulk IN bytes after a cancelled/desynced operation
    /// (default: `100 ms`).
    pub drain_timeout: Duration,
    /// Maximum total attempts per transfer when allowed by [`RetryPolicy`] (default: `2`).
    ///
    /// Values below `1` are treated as `1` so every operation attempts at least once.
    pub max_retries: usize,
    /// Minimum USB fine-gain index clamped by `SET_GAIN_FINE` (default: `88_437`).
    pub min_gain: u32,
    /// Per-transfer timeout (default: `30 s`).
    pub timeout: Duration,
}

impl Default for UsbConfig {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            max_retries: DEFAULT_MAX_RETRIES,
            drain_timeout: DEFAULT_DRAIN_TIMEOUT,
            min_gain: DEFAULT_MIN_GAIN,
        }
    }
}

/// Async USB Bulk IN/OUT [`Transport`] backed by `nusb`.
pub struct UsbTransport {
    // Drop-order invariant (Rust drops struct fields strictly in declaration order):
    // 1. Bulk endpoints (`bulk_in`, `bulk_out`) cancel/release transfers before releasing the interface.
    // 2. Claimed USB `claimed_interface` is released before closing the device handle.
    // 3. Underlying `nusb::Device` (`device`) closes the OS handle / Android `OwnedFd`.
    // 4. Optional external `teardown_guard` (e.g. Android Kotlin `UsbDeviceConnection` wrapper)
    //    is dropped LAST so the OS file descriptor remains valid until `nusb::Device` is closed.
    bulk_in: Endpoint<Bulk, In>,
    bulk_out: Endpoint<Bulk, Out>,
    claimed_interface: Interface,
    config: UsbConfig,
    desynced: bool,
    device: Device,
    in_max_packet_size: usize,
    model: DigiDartModel,
    serial_number: Option<String>,
    teardown_guard: Option<Box<dyn Any + Send + Sync>>,
}

impl fmt::Debug for UsbTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let desc = self.device.device_descriptor();
        f.debug_struct("UsbTransport")
            .field("vid", &format_args!("0x{:04X}", desc.vendor_id()))
            .field("pid", &format_args!("0x{:04X}", desc.product_id()))
            .field("interface", &self.claimed_interface.interface_number())
            .field(
                "ep_in",
                &format_args!("0x{:02X}", self.bulk_in.endpoint_address()),
            )
            .field(
                "ep_out",
                &format_args!("0x{:02X}", self.bulk_out.endpoint_address()),
            )
            .field("in_max_packet_size", &self.in_max_packet_size)
            .field("model", &self.model)
            .field("serial_number", &self.serial_number)
            .field("config", &self.config)
            .field("desynced", &self.desynced)
            .field("has_close_guard", &self.teardown_guard.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EndpointCandidate {
    address: u8,
    attributes: u8,
    max_packet_size: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BulkEndpointSet {
    full_speed_in: EndpointCandidate,
    full_speed_out: EndpointCandidate,
    high_speed_in: Option<EndpointCandidate>,
    high_speed_out: Option<EndpointCandidate>,
}

#[derive(Debug, Default)]
struct DrainTracker {
    quiesced: bool,
    total_drained: usize,
}

impl DrainTracker {
    fn finish(self) -> Result<usize, DigiDartError> {
        if !self.quiesced {
            return Err(DigiDartError::Desync(format!(
                "USB Bulk IN endpoint flooded past {} bytes during drain",
                self.total_drained
            )));
        }
        Ok(self.total_drained)
    }

    const fn mark_quiesced(&mut self) {
        self.quiesced = true;
    }

    const fn record_bytes(&mut self, len: usize) {
        self.total_drained = self.total_drained.saturating_add(len);
    }
}

impl UsbTransport {
    async fn clear_in_halt_if_idle(&mut self, context: &str) {
        if self.bulk_in.pending() == 0
            && let Err(clear_err) = self.bulk_in.clear_halt().await
        {
            tracing::debug!(
                error = %clear_err,
                context,
                "failed to clear USB Bulk IN halt"
            );
        }
    }

    async fn clear_out_halt_if_idle(&mut self, context: &str) {
        if self.bulk_out.pending() == 0
            && let Err(clear_err) = self.bulk_out.clear_halt().await
        {
            tracing::debug!(
                error = %clear_err,
                context,
                "failed to clear USB Bulk OUT halt"
            );
        }
    }

    /// Returns the active [`UsbConfig`].
    #[must_use]
    pub const fn config(&self) -> &UsbConfig {
        &self.config
    }

    async fn drain_in_once(
        &mut self,
        drain_len: usize,
        tracker: &mut DrainTracker,
    ) -> Result<bool, DigiDartError> {
        self.bulk_in.submit(Buffer::new(drain_len));
        let Ok(completion) =
            tokio::time::timeout(self.config.drain_timeout, self.bulk_in.next_complete()).await
        else {
            self.reap_pending_in().await?;
            tracker.mark_quiesced();
            return Ok(false);
        };
        match completion.status {
            Ok(()) if completion.actual_len > 0 => {
                tracker.record_bytes(completion.actual_len);
                Ok(true)
            }
            Ok(()) => {
                tracker.mark_quiesced();
                Ok(false)
            }
            Err(err) => {
                if err == TransferError::Stall {
                    self.clear_in_halt_if_idle("during drain").await;
                }
                tracing::debug!(error = %err, "stopped USB Bulk IN drain on transfer error");
                tracker.mark_quiesced();
                Ok(false)
            }
        }
    }

    async fn drain_stale_in(&mut self) -> Result<(), DigiDartError> {
        self.reap_pending_out().await?;
        self.reap_pending_in().await?;

        let drain_len = usb_in_transfer_len(DRAIN_BUFFER_TARGET_BYTES, self.in_max_packet_size)
            .unwrap_or(self.in_max_packet_size);
        let mut tracker = DrainTracker::default();

        for _ in 0..MAX_DRAIN_ITERATIONS {
            if !self.drain_in_once(drain_len, &mut tracker).await? {
                break;
            }
        }

        self.finish_drain(tracker)
    }

    fn finish_drain(&mut self, tracker: DrainTracker) -> Result<(), DigiDartError> {
        let total_drained = match tracker.finish() {
            Ok(bytes) => bytes,
            Err(err) => {
                self.desynced = true;
                tracing::warn!(error = %err, "USB Bulk IN endpoint did not quiesce during drain");
                return Err(err);
            }
        };

        if total_drained > 0 {
            tracing::warn!(
                bytes = total_drained,
                "drained stale USB Bulk IN bytes during desync recovery"
            );
        }
        Ok(())
    }

    /// Builds a [`UsbTransport`] from an already-opened [`nusb::Device`] (for example,
    /// obtained via `nusb::Device::from_fd` on Android or `DeviceInfo::open` on desktop),
    /// claiming its bulk interface, discovering Bulk IN/OUT endpoints, and reading the USB
    /// serial string descriptor if `serial_number` is `None`.
    ///
    /// If `close_guard` is provided (such as an Android `UsbDeviceConnection` RAII guard), it
    /// is stored as the final struct field so it is guaranteed to drop strictly after all USB
    /// endpoints, the claimed interface, and the underlying [`nusb::Device`].
    ///
    /// Sends zero firmware commands.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] or [`DigiDartError::Protocol`] if reading the
    /// active configuration, claiming the interface, or locating/opening bulk endpoints fails.
    pub async fn from_device(
        device: Device,
        model: DigiDartModel,
        serial_number: Option<String>,
        config: UsbConfig,
        close_guard: Option<Box<dyn Any + Send + Sync>>,
    ) -> Result<Self, DigiDartError> {
        // Bind `guard` before `open_device` so LIFO local drops on early `?` error or
        // mid-`.await` cancellation still release endpoints -> interface -> device -> guard.
        let guard = close_guard;
        let open_device = device;

        let (intf_number, alt_setting, endpoints) = find_bulk_interface(&open_device)?;
        if endpoints.full_speed_in.max_packet_size == 0 {
            return Err(DigiDartError::Protocol(
                "USB Bulk IN endpoint reported zero max_packet_size".into(),
            ));
        }

        let claimed_interface = open_device
            .claim_interface(intf_number)
            .await
            .map_err(|err| {
                DigiDartError::Transport(format!(
                    "failed to claim USB interface {intf_number}: {err}"
                ))
            })?;
        if claimed_interface.get_alt_setting() != alt_setting {
            claimed_interface
                .set_alt_setting(alt_setting)
                .await
                .map_err(|err| {
                    DigiDartError::Transport(format!(
                        "failed to select USB alternate setting {alt_setting}: {err}"
                    ))
                })?;
        }

        let bulk_in = claimed_interface
            .endpoint::<Bulk, In>(endpoints.full_speed_in.address)
            .map_err(|err| {
                DigiDartError::Transport(format!(
                    "failed to open Bulk IN endpoint 0x{:02X}: {err}",
                    endpoints.full_speed_in.address
                ))
            })?;
        let bulk_out = claimed_interface
            .endpoint::<Bulk, Out>(endpoints.full_speed_out.address)
            .map_err(|err| {
                DigiDartError::Transport(format!(
                    "failed to open Bulk OUT endpoint 0x{:02X}: {err}",
                    endpoints.full_speed_out.address
                ))
            })?;
        let in_max_packet_size = bulk_in.max_packet_size();
        if in_max_packet_size == 0 {
            return Err(DigiDartError::Protocol(
                "opened USB Bulk IN endpoint reported zero max_packet_size".into(),
            ));
        }

        let serial_number = match serial_number {
            Some(serial) => Some(serial),
            None => {
                fetch_serial_descriptor(&open_device, serial_descriptor_timeout(config.timeout))
                    .await
            }
        };

        let desc = open_device.device_descriptor();
        tracing::debug!(
            vid = format_args!("0x{:04X}", desc.vendor_id()),
            pid = format_args!("0x{:04X}", desc.product_id()),
            model = ?model,
            interface = intf_number,
            alt_setting,
            ep_in = format_args!("0x{:02X}", endpoints.full_speed_in.address),
            ep_out = format_args!("0x{:02X}", endpoints.full_speed_out.address),
            ep_in_hs = ?endpoints.high_speed_in.map(|ep| ep.address),
            ep_out_hs = ?endpoints.high_speed_out.map(|ep| ep.address),
            in_max_packet_size,
            serial_number = ?serial_number,
            "opened digiDART USB transport (zero firmware traffic)"
        );

        Ok(Self {
            bulk_in,
            bulk_out,
            claimed_interface,
            config,
            desynced: false,
            device: open_device,
            in_max_packet_size,
            model,
            serial_number,
            teardown_guard: guard,
        })
    }

    async fn handle_write_completion(
        &mut self,
        completion: Completion,
        expected_len: usize,
    ) -> Result<(), TransferFailure> {
        match completion.status {
            Ok(()) => {
                if completion.actual_len == expected_len {
                    return Ok(());
                }
                Err(TransferFailure {
                    bytes_sent: out_bytes_sent(completion.actual_len, true),
                    err: DigiDartError::Transport(format!(
                        "USB short write: sent {} of {expected_len} bytes",
                        completion.actual_len,
                    )),
                    retryable: true,
                })
            }
            Err(err) => {
                if err == TransferError::Stall {
                    self.clear_out_halt_if_idle("after write error").await;
                }
                let (mapped_err, retryable) = map_transfer_error("OUT", err);
                Err(TransferFailure {
                    bytes_sent: out_bytes_sent(completion.actual_len, false),
                    err: mapped_err,
                    retryable,
                })
            }
        }
    }

    async fn handle_write_timeout(&mut self) -> TransferFailure {
        let completions = match self.reap_pending_out().await {
            Ok(done) => done,
            Err(desync_err) => {
                return TransferFailure {
                    bytes_sent: true,
                    err: desync_err,
                    retryable: false,
                };
            }
        };
        if completions
            .iter()
            .any(|completion| completion.status == Err(TransferError::Stall))
        {
            self.clear_out_halt_if_idle("after timeout").await;
        }
        let summary: Vec<(usize, bool)> = completions
            .iter()
            .map(|completion| (completion.actual_len, completion.status.is_ok()))
            .collect();
        TransferFailure {
            bytes_sent: out_timeout_bytes_sent(&summary),
            err: DigiDartError::Timeout,
            retryable: true,
        }
    }

    /// Returns `true` if a prior USB operation failed or was cancelled before clean completion,
    /// meaning the next exchange will drain stale Bulk IN bytes first.
    #[must_use]
    pub const fn is_desynced(&self) -> bool {
        self.desynced
    }

    /// Enumerates connected ORTEC `digiDART` (`PID 0x0005`) and `digiDART-LF` (`PID 0x0021`)
    /// USB devices without opening handles or sending any firmware commands.
    ///
    /// On Android, USB bus enumeration is not available via `nusb`; this returns `Ok(Vec::new())`
    /// and callers should obtain a [`nusb::Device`] via `nusb::Device::from_fd` and construct
    /// the transport with [`Self::from_device`].
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] if USB enumeration fails.
    #[cfg(not(target_os = "android"))]
    pub fn list_devices() -> Result<Vec<UsbDeviceInfo>, DigiDartError> {
        let devices = nusb::list_devices()
            .wait()
            .map_err(|err| DigiDartError::Transport(format!("USB enumeration failed: {err}")))?;
        Ok(collect_matching_devices(devices))
    }

    /// Enumerates connected ORTEC `digiDART` (`PID 0x0005`) and `digiDART-LF` (`PID 0x0021`)
    /// USB devices without opening handles or sending any firmware commands.
    ///
    /// On Android, USB bus enumeration is not available via `nusb`; this returns `Ok(Vec::new())`
    /// and callers should obtain a [`nusb::Device`] via `nusb::Device::from_fd` and construct
    /// the transport with [`Self::from_device`].
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] if USB enumeration fails.
    #[cfg(target_os = "android")]
    pub const fn list_devices() -> Result<Vec<UsbDeviceInfo>, DigiDartError> {
        Ok(Vec::new())
    }

    #[cfg(not(target_os = "android"))]
    async fn list_devices_async() -> Result<Vec<UsbDeviceInfo>, DigiDartError> {
        let devices = nusb::list_devices()
            .await
            .map_err(|err| DigiDartError::Transport(format!("USB enumeration failed: {err}")))?;
        Ok(collect_matching_devices(devices))
    }

    /// Opens the `digiDART` or `digiDART-LF` USB device matching `serial` with zero firmware
    /// traffic.
    ///
    /// Matches cached OS serial descriptors first, then falls back to fetching the standard USB
    /// serial string descriptor (bounded by `min(config.timeout, 1 s)`) only for matching devices
    /// whose OS-cached serial is `None`. Sends zero firmware commands.
    ///
    /// # Errors
    /// Returns [`DigiDartError::DeviceNotFound`] if no matching serial is found, or a
    /// transport/protocol error if opening or claiming the interface fails (or on Android, where
    /// USB bus enumeration is unavailable and [`Self::from_device`] should be used instead).
    pub async fn open_by_serial(serial: &str, config: UsbConfig) -> Result<Self, DigiDartError> {
        #[cfg(not(target_os = "android"))]
        {
            let devices = Self::list_devices_async().await?;
            if let Some(info) = devices
                .iter()
                .find(|dev| dev.serial_number.as_deref() == Some(serial))
                .cloned()
            {
                return Self::open_device(info, config).await;
            }

            let desc_timeout = serial_descriptor_timeout(config.timeout);
            for mut info in devices {
                if info.serial_number.is_none()
                    && let Some(fetched) = query_uncached_serial(&info, desc_timeout).await
                    && fetched == serial
                {
                    info.serial_number = Some(fetched);
                    return Self::open_device(info, config).await;
                }
            }

            Err(DigiDartError::DeviceNotFound)
        }
        #[cfg(target_os = "android")]
        {
            let _ = (serial, config);
            std::future::ready(Err(DigiDartError::Transport(
                "USB bus enumeration is unavailable on Android; open a nusb::Device via from_fd and call UsbTransport::from_device".into(),
            )))
            .await
        }
    }

    /// Opens the specified [`UsbDeviceInfo`], claims its bulk interface, discovers Bulk IN/OUT
    /// endpoints, and reads the USB serial string descriptor if not already cached.
    ///
    /// Sends zero firmware commands.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] or [`DigiDartError::Protocol`] if opening the
    /// device, claiming the interface, or locating bulk endpoints fails (or on Android, where
    /// USB bus enumeration is unavailable and [`Self::from_device`] should be used instead).
    pub async fn open_device(
        info: UsbDeviceInfo,
        config: UsbConfig,
    ) -> Result<Self, DigiDartError> {
        #[cfg(not(target_os = "android"))]
        {
            let device = info.raw.open().await.map_err(|err| {
                DigiDartError::Transport(format!("failed to open USB device: {err}"))
            })?;
            Self::from_device(device, info.model, info.serial_number, config, None).await
        }
        #[cfg(target_os = "android")]
        {
            drop(info);
            let _ = config;
            std::future::ready(Err(DigiDartError::Transport(
                "USB bus enumeration is unavailable on Android; open a nusb::Device via from_fd and call UsbTransport::from_device".into(),
            )))
            .await
        }
    }

    /// Opens the first discovered `digiDART` or `digiDART-LF` USB device with zero firmware
    /// traffic.
    ///
    /// # Errors
    /// Returns [`DigiDartError::DeviceNotFound`] if no matching device is connected, or a
    /// transport/protocol error if opening or claiming the interface fails (or on Android, where
    /// USB bus enumeration is unavailable and [`Self::from_device`] should be used instead).
    pub async fn open_first(config: UsbConfig) -> Result<Self, DigiDartError> {
        #[cfg(not(target_os = "android"))]
        {
            let info = Self::list_devices_async()
                .await?
                .into_iter()
                .next()
                .ok_or(DigiDartError::DeviceNotFound)?;
            Self::open_device(info, config).await
        }
        #[cfg(target_os = "android")]
        {
            let _ = config;
            std::future::ready(Err(DigiDartError::Transport(
                "USB bus enumeration is unavailable on Android; open a nusb::Device via from_fd and call UsbTransport::from_device".into(),
            )))
            .await
        }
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
        let in_transfer_len = usb_in_transfer_len(expected_total_rx_len, self.in_max_packet_size)?;
        let max_attempts = self.config.max_retries.max(1);

        if self.desynced || self.bulk_out.pending() > 0 || self.bulk_in.pending() > 0 {
            self.drain_stale_in().await?;
        }
        // Mark desynced before awaiting USB I/O so dropping this future mid-flight triggers a
        // stale Bulk IN drain on the next operation.
        self.desynced = true;

        let mut attempt = 0_usize;
        loop {
            let attempt_num = attempt.saturating_add(1);
            tracing::trace!(
                attempt = attempt_num,
                max_attempts,
                tx_len = frame.len(),
                expected_rx = expected_total_rx_len,
                request_rx = in_transfer_len,
                "USB Bulk OUT/IN exchange"
            );

            if !self
                .raw_exchange_write(frame, retry, attempt, max_attempts)
                .await?
            {
                attempt = attempt_num;
                continue;
            }

            let Some(raw) = self
                .raw_exchange_read(
                    in_transfer_len,
                    expected_total_rx_len,
                    retry,
                    attempt,
                    max_attempts,
                )
                .await?
            else {
                attempt = attempt_num;
                continue;
            };

            match validate(&raw) {
                Ok(parsed) => {
                    self.desynced = false;
                    return Ok(parsed);
                }
                Err(err @ DigiDartError::Firmware(_)) => {
                    // Firmware error status came in a valid framed response; wire stays synced.
                    self.desynced = false;
                    return Err(err);
                }
                Err(err) => {
                    if should_retry(retry, TransferStage::Read, true, attempt, max_attempts) {
                        tracing::warn!(
                            attempt = attempt_num,
                            error = %err,
                            "draining and retrying USB exchange after framing error"
                        );
                        self.drain_stale_in().await?;
                        attempt = attempt_num;
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }

    async fn raw_exchange_read(
        &mut self,
        in_transfer_len: usize,
        expected_total_rx_len: usize,
        retry: RetryPolicy,
        attempt: usize,
        max_attempts: usize,
    ) -> Result<Option<Vec<u8>>, DigiDartError> {
        let attempt_num = attempt.saturating_add(1);
        let raw = match self.read_response(in_transfer_len).await {
            Ok(bytes) => bytes,
            Err((err, retryable)) => {
                if retryable
                    && should_retry(retry, TransferStage::Read, true, attempt, max_attempts)
                {
                    tracing::warn!(
                        attempt = attempt_num,
                        error = %err,
                        "draining and retrying USB exchange after Bulk IN failure"
                    );
                    self.drain_stale_in().await?;
                    return Ok(None);
                }
                return Err(err);
            }
        };

        if raw.len() > expected_total_rx_len {
            let err = DigiDartError::Protocol(format!(
                "USB unexpected trailing bytes: expected at most {expected_total_rx_len} bytes, got {}",
                raw.len()
            ));
            if should_retry(retry, TransferStage::Read, true, attempt, max_attempts) {
                tracing::warn!(
                    attempt = attempt_num,
                    error = %err,
                    "draining and retrying USB exchange after oversized response"
                );
                self.drain_stale_in().await?;
                return Ok(None);
            }
            return Err(err);
        }

        Ok(Some(raw))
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
                "draining stale Bulk IN before retrying USB exchange after partial/unconfirmed Bulk OUT"
            );
            self.drain_stale_in().await?;
        } else {
            tracing::warn!(
                attempt = attempt_num,
                error = %failure.err,
                "retrying USB exchange after Bulk OUT failure with zero bytes sent"
            );
        }
        Ok(false)
    }

    async fn read_response(
        &mut self,
        request_len: usize,
    ) -> Result<Vec<u8>, (DigiDartError, bool)> {
        self.bulk_in.submit(Buffer::new(request_len));
        match tokio::time::timeout(self.config.timeout, self.bulk_in.next_complete()).await {
            Ok(completion) => match completion.status {
                Ok(()) => {
                    let actual = completion.actual_len.min(completion.buffer.len());
                    Ok(completion.buffer.get(..actual).unwrap_or(&[]).to_vec())
                }
                Err(err) => {
                    if err == TransferError::Stall
                        && self.bulk_in.pending() == 0
                        && let Err(clear_err) = self.bulk_in.clear_halt().await
                    {
                        tracing::debug!(
                            error = %clear_err,
                            "failed to clear USB Bulk IN halt after read error"
                        );
                    }
                    Err(map_transfer_error("IN", err))
                }
            },
            Err(_elapsed) => {
                if let Err(desync_err) = self.reap_pending_in().await {
                    return Err((desync_err, false));
                }
                Err((DigiDartError::Timeout, true))
            }
        }
    }

    async fn reap_pending_in(&mut self) -> Result<Vec<Completion>, DigiDartError> {
        if self.bulk_in.pending() == 0 {
            return Ok(Vec::new());
        }
        self.bulk_in.cancel_all();
        let mut completions = Vec::with_capacity(self.bulk_in.pending());
        while self.bulk_in.pending() > 0 {
            match tokio::time::timeout(self.config.drain_timeout, self.bulk_in.next_complete())
                .await
            {
                Ok(completion) => completions.push(completion),
                Err(_elapsed) => {
                    let remaining = self.bulk_in.pending();
                    self.desynced = true;
                    tracing::warn!(
                        pending = remaining,
                        "timed out reaping cancelled USB Bulk IN transfer"
                    );
                    return Err(DigiDartError::Desync(format!(
                        "timed out reaping {remaining} cancelled USB Bulk IN transfer(s)"
                    )));
                }
            }
        }
        Ok(completions)
    }

    async fn reap_pending_out(&mut self) -> Result<Vec<Completion>, DigiDartError> {
        if self.bulk_out.pending() == 0 {
            return Ok(Vec::new());
        }
        self.bulk_out.cancel_all();
        let mut completions = Vec::with_capacity(self.bulk_out.pending());
        while self.bulk_out.pending() > 0 {
            match tokio::time::timeout(self.config.drain_timeout, self.bulk_out.next_complete())
                .await
            {
                Ok(completion) => completions.push(completion),
                Err(_elapsed) => {
                    let remaining = self.bulk_out.pending();
                    self.desynced = true;
                    tracing::warn!(
                        pending = remaining,
                        "timed out reaping cancelled USB Bulk OUT transfer"
                    );
                    return Err(DigiDartError::Desync(format!(
                        "timed out reaping {remaining} cancelled USB Bulk OUT transfer(s)"
                    )));
                }
            }
        }
        Ok(completions)
    }

    async fn write_frame(&mut self, frame: &[u8]) -> Result<(), TransferFailure> {
        self.bulk_out.submit(Buffer::from(frame.to_vec()));
        match tokio::time::timeout(self.config.timeout, self.bulk_out.next_complete()).await {
            Ok(completion) => self.handle_write_completion(completion, frame.len()).await,
            Err(_elapsed) => Err(self.handle_write_timeout().await),
        }
    }
}

impl Transport for UsbTransport {
    fn exchange(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_rx_payload_len: usize,
        retry: RetryPolicy,
    ) -> Pin<Box<dyn Future<Output = Result<RawResponse, DigiDartError>> + Send + '_>> {
        let payload_vec = payload.to_vec();
        Box::pin(async move {
            let expected_total = expected_rx_payload_len
                .checked_add(2)
                .filter(|&n| u16::try_from(n).is_ok())
                .ok_or_else(|| {
                    DigiDartError::InvalidParameter(format!(
                        "USB expected response payload length {expected_rx_payload_len} exceeds u16 frame limit"
                    ))
                })?;
            let frame = encode_usb_frame(opcode, &payload_vec, expected_rx_payload_len);
            self.raw_exchange(&frame, expected_total, retry, |raw| {
                parse_exchange_response("USB", raw, expected_rx_payload_len)
            })
            .await
        })
    }

    fn kind(&self) -> TransportKind {
        TransportKind::Usb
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
        Box::pin(async move {
            let chunks = plan_usb_chunks(start_channel, count)?;
            if chunks.is_empty() {
                return Ok((Vec::new(), None));
            }

            // Grow incrementally rather than pre-allocating `count as usize` to avoid OOM aborts
            // on large caller-supplied counts.
            let mut out = Vec::new();
            let mut outcome: Option<CommandOutcome> = None;
            for (chunk_start, chunk_count) in chunks {
                let expected_total = usize::try_from(chunk_count)
                    .ok()
                    .and_then(|count_usize| count_usize.checked_mul(4))
                    .and_then(|n| n.checked_add(4))
                    .filter(|&n| u16::try_from(n).is_ok())
                    .ok_or_else(|| {
                        DigiDartError::InvalidParameter(format!(
                            "USB spectrum chunk length overflows u16 for count={chunk_count}"
                        ))
                    })?;

                let mut payload = [0_u8; 8];
                payload[..4].copy_from_slice(&chunk_start.to_be_bytes());
                payload[4..].copy_from_slice(&chunk_count.to_be_bytes());
                let frame = encode_usb_frame_raw_rx(opcodes::READ_DATA, &payload, expected_total);

                let (words, chunk_outcome) = self
                    .raw_exchange(&frame, expected_total, RetryPolicy::Idempotent, |raw| {
                        decode_usb_spectrum_chunk_with_outcome(raw, chunk_count as usize)
                    })
                    .await?;
                outcome = merge_opt_outcomes(outcome, chunk_outcome);
                out.extend(words);
            }
            Ok((out, outcome))
        })
    }

    fn transport_serial_number(&self) -> Option<&str> {
        self.serial_number.as_deref()
    }
}

/// Maps an ORTEC USB product ID to its [`DigiDartModel`], rejecting other instruments.
#[cfg(any(not(target_os = "android"), test))]
#[must_use]
pub(crate) const fn pid_to_model(product_id: u16) -> Option<DigiDartModel> {
    match product_id {
        DIGIDART_PID => Some(DigiDartModel::DigiDart),
        DIGIDART_LF_PID => Some(DigiDartModel::DigiDartLf),
        _ => None,
    }
}

/// Selects the first Bulk IN/OUT pair (full-speed) and optional second pair (high-speed)
/// from the claimed USB interface descriptors.
fn select_bulk_endpoints(endpoints: &[EndpointCandidate]) -> Option<BulkEndpointSet> {
    let mut full_speed_in = None;
    let mut full_speed_out = None;
    let mut high_speed_in = None;
    let mut high_speed_out = None;

    for &ep in endpoints {
        if (ep.attributes & BULK_TRANSFER_TYPE_MASK) != BULK_TRANSFER_TYPE {
            continue;
        }
        if (ep.address & ENDPOINT_DIRECTION_IN_MASK) != 0 {
            if full_speed_in.is_none() {
                full_speed_in = Some(ep);
            } else if high_speed_in.is_none() {
                high_speed_in = Some(ep);
            }
        } else if full_speed_out.is_none() {
            full_speed_out = Some(ep);
        } else if high_speed_out.is_none() {
            high_speed_out = Some(ep);
        }
    }

    Some(BulkEndpointSet {
        full_speed_in: full_speed_in?,
        full_speed_out: full_speed_out?,
        high_speed_in,
        high_speed_out,
    })
}

/// Splits `[start_channel, start_channel + count)` into `<= USB_MAX_SPECTRUM_CHUNK` chunks.
fn plan_usb_chunks(start_channel: u32, count: u32) -> Result<Vec<(u32, u32)>, DigiDartError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let _end = start_channel.checked_add(count).ok_or_else(|| {
        DigiDartError::InvalidParameter(format!(
            "spectrum channel range overflows u32: start={start_channel}, count={count}"
        ))
    })?;

    let max_chunk = opcodes::USB_MAX_SPECTRUM_CHUNK;
    let mut chunks = Vec::with_capacity((count.div_ceil(max_chunk)) as usize);
    let mut cursor = start_channel;
    let mut remaining = count;
    while remaining > 0 {
        let len = remaining.min(max_chunk);
        chunks.push((cursor, len));
        cursor = cursor.saturating_add(len);
        remaining = remaining.saturating_sub(len);
    }
    Ok(chunks)
}

/// Rounds `expected_total_len` up to a nonzero multiple of `max_packet_size`, as required by
/// `nusb::Endpoint::submit` on Bulk IN endpoints.
fn usb_in_transfer_len(
    expected_total_len: usize,
    max_packet_size: usize,
) -> Result<usize, DigiDartError> {
    if expected_total_len == 0 {
        return Err(DigiDartError::Protocol(
            "USB Bulk IN transfer length must be nonzero".into(),
        ));
    }
    if max_packet_size == 0 {
        return Err(DigiDartError::Protocol(
            "USB Bulk IN endpoint max_packet_size must be nonzero".into(),
        ));
    }
    let rem = expected_total_len.checked_rem(max_packet_size).unwrap_or(0);
    if rem == 0 {
        Ok(expected_total_len)
    } else {
        expected_total_len
            .checked_add(max_packet_size.saturating_sub(rem))
            .ok_or_else(|| DigiDartError::Protocol("USB Bulk IN transfer length overflow".into()))
    }
}

/// Returns `true` when an OUT completion indicates bytes may have been transmitted.
const fn out_bytes_sent(actual_len: usize, status_ok: bool) -> bool {
    status_ok || actual_len > 0
}

/// Returns `true` when reaped OUT completions after a timeout indicate bytes may have been sent.
fn out_timeout_bytes_sent(completions: &[(usize, bool)]) -> bool {
    completions.is_empty()
        || completions
            .iter()
            .any(|&(actual_len, status_ok)| out_bytes_sent(actual_len, status_ok))
}

/// Bounds USB serial string descriptor fetches so connect cannot block for the full I/O timeout.
fn serial_descriptor_timeout(config_timeout: Duration) -> Duration {
    config_timeout.min(SERIAL_DESCRIPTOR_TIMEOUT)
}

fn map_transfer_error(direction: &str, err: TransferError) -> (DigiDartError, bool) {
    match err {
        TransferError::Cancelled => (DigiDartError::Cancelled, true),
        TransferError::Stall => (
            DigiDartError::Transport(format!("USB {direction} endpoint stalled")),
            true,
        ),
        TransferError::Disconnected => (
            DigiDartError::Transport("USB device disconnected".into()),
            false,
        ),
        TransferError::Fault => (
            DigiDartError::Transport(format!(
                "USB {direction} hardware fault or protocol violation"
            )),
            true,
        ),
        TransferError::InvalidArgument => (
            DigiDartError::InvalidParameter(format!("invalid USB {direction} transfer argument")),
            false,
        ),
        TransferError::Unknown(code) => (
            DigiDartError::Transport(format!(
                "USB {direction} transfer failed (OS code 0x{code:08X})"
            )),
            true,
        ),
    }
}

fn find_bulk_interface(device: &Device) -> Result<(u8, u8, BulkEndpointSet), DigiDartError> {
    let config = device.active_configuration().map_err(|err| {
        DigiDartError::Transport(format!("failed to read active USB configuration: {err}"))
    })?;

    for intf in config.interface_alt_settings() {
        let candidates: Vec<EndpointCandidate> = intf
            .endpoints()
            .map(|ep| EndpointCandidate {
                address: ep.address(),
                attributes: ep.attributes(),
                max_packet_size: ep.max_packet_size(),
            })
            .collect();
        if let Some(endpoints) = select_bulk_endpoints(&candidates) {
            return Ok((intf.interface_number(), intf.alternate_setting(), endpoints));
        }
    }

    Err(DigiDartError::Protocol(
        "no USB interface exposes both Bulk IN and Bulk OUT endpoints".into(),
    ))
}

#[cfg(not(target_os = "android"))]
fn collect_matching_devices(devices: impl Iterator<Item = nusb::DeviceInfo>) -> Vec<UsbDeviceInfo> {
    let mut matched = Vec::new();
    for dev in devices {
        if dev.vendor_id() != ORTEC_VID {
            continue;
        }
        let product_id = dev.product_id();
        let Some(model) = pid_to_model(product_id) else {
            continue;
        };
        let vendor_id = dev.vendor_id();
        let product_string = dev.product_string().map(ToOwned::to_owned);
        let serial_number = dev.serial_number().map(ToOwned::to_owned);
        matched.push(UsbDeviceInfo {
            model,
            product_id,
            product_string,
            raw: dev,
            serial_number,
            vendor_id,
        });
    }
    matched
}

#[cfg(not(target_os = "android"))]
async fn query_uncached_serial(info: &UsbDeviceInfo, timeout: Duration) -> Option<String> {
    match tokio::time::timeout(timeout, info.raw.get_serial_number_string().into_future()).await {
        Ok(Ok(fetched)) => fetched,
        Ok(Err(err)) => {
            tracing::debug!(
                vid = format_args!("0x{:04X}", info.vendor_id),
                pid = format_args!("0x{:04X}", info.product_id),
                error = %err,
                "failed to query uncached USB serial string descriptor during discovery"
            );
            None
        }
        Err(_elapsed) => {
            tracing::debug!(
                vid = format_args!("0x{:04X}", info.vendor_id),
                pid = format_args!("0x{:04X}", info.product_id),
                "timed out querying uncached USB serial string descriptor during discovery"
            );
            None
        }
    }
}

async fn fetch_serial_descriptor(device: &Device, timeout: Duration) -> Option<String> {
    let idx = device.device_descriptor().serial_number_string_index()?;
    match device
        .get_string_descriptor(idx, language_id::US_ENGLISH, timeout)
        .await
    {
        Ok(serial) => Some(serial),
        Err(err) => {
            tracing::debug!(error = %err, "failed to read USB serial string descriptor");
            None
        }
    }
}

const fn merge_opt_outcomes(
    first: Option<CommandOutcome>,
    second: Option<CommandOutcome>,
) -> Option<CommandOutcome> {
    match (first, second) {
        (Some(first_outcome), Some(second_outcome)) => {
            Some(merge_outcomes(first_outcome, second_outcome))
        }
        (Some(first_outcome), None) => Some(first_outcome),
        (None, Some(second_outcome)) => Some(second_outcome),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_to_model_maps_digidart_and_lf_and_rejects_others() {
        assert_eq!(ORTEC_VID, 0x0A2D);
        assert_eq!(DIGIDART_PID, 0x0005);
        assert_eq!(DIGIDART_LF_PID, 0x0021);
        assert_eq!(pid_to_model(0x0005), Some(DigiDartModel::DigiDart));
        assert_eq!(pid_to_model(0x0021), Some(DigiDartModel::DigiDartLf));
        assert_eq!(pid_to_model(0x000B), None);
        assert_eq!(pid_to_model(0x0000), None);
    }

    #[test]
    fn select_bulk_endpoints_picks_first_in_and_out_bulk_only() {
        let descriptors = [
            EndpointCandidate {
                address: 0x81,
                attributes: 0x03, // Interrupt IN (must be ignored)
                max_packet_size: 16,
            },
            EndpointCandidate {
                address: 0x01,
                attributes: 0x03, // Interrupt OUT (must be ignored)
                max_packet_size: 16,
            },
            EndpointCandidate {
                address: 0x82,
                attributes: 0x02, // 1st Bulk IN -> full-speed
                max_packet_size: 64,
            },
            EndpointCandidate {
                address: 0x02,
                attributes: 0x02, // 1st Bulk OUT -> full-speed
                max_packet_size: 64,
            },
            EndpointCandidate {
                address: 0x86,
                attributes: 0x02, // 2nd Bulk IN -> high-speed (optional)
                max_packet_size: 512,
            },
            EndpointCandidate {
                address: 0x06,
                attributes: 0x02, // 2nd Bulk OUT -> high-speed (optional)
                max_packet_size: 512,
            },
        ];

        let selected = select_bulk_endpoints(&descriptors).expect("must find bulk IN/OUT pair");
        assert_eq!(selected.full_speed_in.address, 0x82);
        assert_eq!(selected.full_speed_in.max_packet_size, 64);
        assert_eq!(selected.full_speed_out.address, 0x02);
        assert_eq!(selected.full_speed_out.max_packet_size, 64);
        assert_eq!(selected.high_speed_in.map(|ep| ep.address), Some(0x86));
        assert_eq!(selected.high_speed_out.map(|ep| ep.address), Some(0x06));

        // Missing bulk OUT must return None
        assert_eq!(select_bulk_endpoints(&descriptors[..3]), None);
        // Missing bulk IN must return None
        assert_eq!(
            select_bulk_endpoints(&[descriptors[0], descriptors[3]]),
            None
        );
    }

    #[test]
    fn usb_chunk_plan_splits_16384_channels_into_two_8192_chunks() {
        assert_eq!(
            plan_usb_chunks(0, 0x4000).unwrap(),
            vec![(0, 8_192), (8_192, 8_192)]
        );
        assert_eq!(plan_usb_chunks(0, 0).unwrap(), Vec::<(u32, u32)>::new());
    }

    #[test]
    fn usb_chunk_plan_handles_unaligned_range() {
        assert_eq!(
            plan_usb_chunks(100, 9_000).unwrap(),
            vec![(100, 8_192), (8_292, 808)]
        );
        assert!(matches!(
            plan_usb_chunks(u32::MAX, 2),
            Err(DigiDartError::InvalidParameter(_))
        ));
    }

    #[test]
    fn usb_short_read_returns_protocol_error() {
        assert!(matches!(
            parse_exchange_response("USB", &[], 0),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            parse_exchange_response("USB", &[0x00], 0),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            parse_exchange_response("USB", &[0x00, 0x00, 0x01, 0x02], 4),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            parse_exchange_response("USB", &[0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05], 4),
            Err(DigiDartError::Protocol(_))
        ));
    }

    #[test]
    fn usb_exchange_response_extracts_status_and_payload() {
        let resp =
            parse_exchange_response("USB", &[0x00, 0x30, 0xDE, 0xAD, 0xBE, 0xEF], 4).unwrap();
        assert_eq!(
            resp,
            RawResponse {
                macro_code: 0x00,
                micro_code: 0x30,
                payload: vec![0xDE, 0xAD, 0xBE, 0xEF],
            }
        );

        let empty = parse_exchange_response("USB", &[0x01, 0x00], 0).unwrap();
        assert_eq!(
            empty,
            RawResponse {
                macro_code: 0x01,
                micro_code: 0x00,
                payload: Vec::new(),
            }
        );
    }

    #[test]
    fn usb_in_transfer_len_rounds_up_to_max_packet_size() {
        assert_eq!(usb_in_transfer_len(2, 64).unwrap(), 64);
        assert_eq!(usb_in_transfer_len(64, 64).unwrap(), 64);
        assert_eq!(usb_in_transfer_len(65, 64).unwrap(), 128);
        assert_eq!(usb_in_transfer_len(0x8004, 64).unwrap(), 32_832);
        assert_eq!(usb_in_transfer_len(0x8004, 512).unwrap(), 33_280);
        assert!(matches!(
            usb_in_transfer_len(0, 64),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            usb_in_transfer_len(64, 0),
            Err(DigiDartError::Protocol(_))
        ));
    }

    #[test]
    fn usb_64_byte_padding_boundary_frame() {
        let mut payload = vec![0x41_u8; 59];
        payload.push(0x00);
        let frame = encode_usb_frame(0x004F, &payload, 0);
        assert_eq!(frame.len(), 65);
        assert_eq!(frame.get(..4), Some(&[0x4F, 0x00, 0x02, 0x00][..]));
        assert_eq!(frame.get(63), Some(&0x00));
        assert_eq!(frame.get(64), Some(&0x00));
    }

    #[test]
    fn retry_policy_decision_helper() {
        // Idempotent retries both write and read failures while attempts remain,
        // regardless of bytes_sent, and drains stale IN whenever bytes may have left.
        assert!(should_retry(
            RetryPolicy::Idempotent,
            TransferStage::Write,
            false,
            0,
            2
        ));
        assert!(should_retry(
            RetryPolicy::Idempotent,
            TransferStage::Write,
            true,
            0,
            2
        ));
        assert!(should_retry(
            RetryPolicy::Idempotent,
            TransferStage::Read,
            true,
            0,
            2
        ));
        assert!(!should_retry(
            RetryPolicy::Idempotent,
            TransferStage::Write,
            false,
            1,
            2
        ));
        assert!(!should_retry(
            RetryPolicy::Idempotent,
            TransferStage::Read,
            true,
            1,
            2
        ));

        // WriteOnly retries only when write failed with zero bytes sent.
        assert!(should_retry(
            RetryPolicy::WriteOnly,
            TransferStage::Write,
            false,
            0,
            2
        ));
        assert!(!should_retry(
            RetryPolicy::WriteOnly,
            TransferStage::Write,
            true,
            0,
            2
        ));
        assert!(!should_retry(
            RetryPolicy::WriteOnly,
            TransferStage::Read,
            false,
            0,
            2
        ));
        assert!(!should_retry(
            RetryPolicy::WriteOnly,
            TransferStage::Read,
            true,
            0,
            2
        ));
        assert!(!should_retry(
            RetryPolicy::WriteOnly,
            TransferStage::Write,
            false,
            1,
            2
        ));

        // Never never retries
        assert!(!should_retry(
            RetryPolicy::Never,
            TransferStage::Write,
            false,
            0,
            3
        ));
        assert!(!should_retry(
            RetryPolicy::Never,
            TransferStage::Read,
            true,
            0,
            3
        ));

        // Drain-before-retry predicate
        assert!(!needs_drain_before_retry(TransferStage::Write, false));
        assert!(needs_drain_before_retry(TransferStage::Write, true));
        assert!(needs_drain_before_retry(TransferStage::Read, false));
        assert!(needs_drain_before_retry(TransferStage::Read, true));
    }

    #[test]
    fn out_bytes_sent_and_timeout_helpers() {
        assert!(!out_bytes_sent(0, false));
        assert!(out_bytes_sent(1, false));
        assert!(out_bytes_sent(0, true));
        assert!(out_bytes_sent(12, true));

        assert!(out_timeout_bytes_sent(&[]));
        assert!(!out_timeout_bytes_sent(&[(0, false)]));
        assert!(out_timeout_bytes_sent(&[(4, false)]));
        assert!(out_timeout_bytes_sent(&[(0, true)]));
        assert!(out_timeout_bytes_sent(&[(0, false), (1, false)]));
    }

    #[test]
    fn drain_tracker_quiesced_vs_flooded() {
        // Immediate 0-byte / stall / timeout quiesces cleanly.
        let mut clean = DrainTracker::default();
        clean.mark_quiesced();
        assert_eq!(clean.finish().unwrap(), 0);

        // Draining stale packets followed by quiesce returns total drained bytes.
        let mut partial = DrainTracker::default();
        partial.record_bytes(512);
        partial.record_bytes(256);
        partial.mark_quiesced();
        assert_eq!(partial.finish().unwrap(), 768);

        // Exhausting MAX_DRAIN_ITERATIONS without quiescing returns Desync.
        let mut flooded = DrainTracker::default();
        for _ in 0..MAX_DRAIN_ITERATIONS {
            flooded.record_bytes(DRAIN_BUFFER_TARGET_BYTES);
        }
        let err = flooded.finish().unwrap_err();
        assert!(matches!(err, DigiDartError::Desync(_)));
    }

    #[test]
    fn serial_descriptor_timeout_is_bounded() {
        assert_eq!(
            serial_descriptor_timeout(Duration::from_secs(30)),
            Duration::from_secs(1)
        );
        assert_eq!(
            serial_descriptor_timeout(Duration::from_millis(250)),
            Duration::from_millis(250)
        );
    }

    #[test]
    fn merge_opt_outcomes_preserves_none_for_compressed_only_chunks() {
        let first = crate::error::classify_status(0, 0x20).unwrap();
        let second = crate::error::classify_status(3, 0x10).unwrap();
        assert_eq!(merge_opt_outcomes(None, None), None);
        assert_eq!(merge_opt_outcomes(Some(first), None), Some(first));
        assert_eq!(merge_opt_outcomes(None, Some(second)), Some(second));
        let merged = merge_opt_outcomes(Some(first), Some(second)).unwrap();
        assert_eq!(merged.warnings.raw(), 0x30);
        assert_eq!(
            merged.power_up_alert,
            Some(crate::error::PowerUpAlert::BatteryDataLost)
        );
    }

    #[test]
    fn usb_config_defaults_and_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        let cfg = UsbConfig::default();
        assert_eq!(cfg.timeout, Duration::from_secs(30));
        assert_eq!(cfg.max_retries, 2);
        assert_eq!(cfg.drain_timeout, Duration::from_millis(100));
        assert_eq!(cfg.min_gain, 88_437);

        assert_send_sync::<UsbTransport>();
        assert_send_sync::<UsbDeviceInfo>();
        assert_send_sync::<UsbConfig>();
    }

    #[test]
    fn from_device_signature_and_close_guard_drop_order() {
        use std::sync::{Arc, Mutex};

        fn assert_from_device_future_send<F, Fut>(_f: F)
        where
            F: Fn(
                Device,
                DigiDartModel,
                Option<String>,
                UsbConfig,
                Option<Box<dyn Any + Send + Sync>>,
            ) -> Fut,
            Fut: Future<Output = Result<UsbTransport, DigiDartError>> + Send,
        {
        }

        struct DropTag {
            label: &'static str,
            log: Arc<Mutex<Vec<&'static str>>>,
        }
        impl Drop for DropTag {
            fn drop(&mut self) {
                self.log.lock().unwrap().push(self.label);
            }
        }

        // Mirrors UsbTransport field declaration order:
        // bulk_in -> bulk_out -> claimed_interface -> device -> teardown_guard.
        struct DropOrderMirror {
            _bulk_in: DropTag,
            _bulk_out: DropTag,
            _claimed_interface: DropTag,
            _device: DropTag,
            _teardown_guard: Option<Box<dyn Any + Send + Sync>>,
        }

        assert_from_device_future_send(UsbTransport::from_device);

        let log = Arc::new(Mutex::new(Vec::new()));
        {
            let _mirror = DropOrderMirror {
                _bulk_in: DropTag {
                    label: "ep_in",
                    log: Arc::clone(&log),
                },
                _bulk_out: DropTag {
                    label: "ep_out",
                    log: Arc::clone(&log),
                },
                _claimed_interface: DropTag {
                    label: "interface",
                    log: Arc::clone(&log),
                },
                _device: DropTag {
                    label: "device",
                    log: Arc::clone(&log),
                },
                _teardown_guard: Some(Box::new(DropTag {
                    label: "close_guard",
                    log: Arc::clone(&log),
                })),
            };
        }
        assert_eq!(
            *log.lock().unwrap(),
            vec!["ep_in", "ep_out", "interface", "device", "close_guard"]
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn usb_config_serde_round_trip() {
        let cfg = UsbConfig {
            timeout: Duration::from_secs(12),
            max_retries: 4,
            drain_timeout: Duration::from_millis(250),
            min_gain: 90_000,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let decoded: UsbConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, cfg);
    }
}
