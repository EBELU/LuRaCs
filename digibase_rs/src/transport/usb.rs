//! Async USB Bulk IN/OUT transport built on [`nusb`] for ORTEC `digiBASE` and `digiBASE-RH`.
//!
//! Implements device enumeration (`VID 0x0A2D`, `PID 0x000F` / `0x001F`), interface/endpoint
//! discovery, and both USB bulk framing modes:
//! - [`UsbFraming::SendCommandZlp`] (USB bulk command framing): appends a 0-byte
//!   Zero-Length Packet (ZLP) after OUT whenever `tx.len() % 64 == 0`, and synthesizes `[0x01]`
//!   when a [`UsbPipe::HighSpeed`] IN transfer returns 0 bytes.
//! - [`UsbFraming::UsbDialogPadByte`] (full-speed dialog framing): always uses Full-Speed
//!   pipes and appends a single `0x00` pad byte whenever `tx.len() % 64 == 0`.

use std::any::Any;
use std::fmt;
use std::time::Duration;

#[cfg(not(target_os = "android"))]
use nusb::MaybeFuture as _;
use nusb::descriptors::language_id;
use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{Device, Endpoint, Interface};

use crate::error::{DigiBaseError, Result};
#[cfg(not(target_os = "android"))]
use crate::transport::VID_ORTEC;
use crate::transport::{
    BoxFuture, DigiBaseUsbVariant, UsbDeviceInfo, UsbFraming, UsbPipe, UsbTransport,
};

const BULK_TRANSFER_TYPE_MASK: u8 = 0x03;
const BULK_TRANSFER_TYPE: u8 = 0x02;
const ENDPOINT_DIRECTION_IN_MASK: u8 = 0x80;
const SERIAL_DESCRIPTOR_TIMEOUT: Duration = Duration::from_secs(1);
const CANCEL_REAP_TIMEOUT: Duration = Duration::from_millis(100);

/// Default per-transfer USB timeout (`30 s`).
pub const DEFAULT_USB_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EndpointCandidate {
    address: u8,
    attributes: u8,
    max_packet_size: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BulkEndpointSet {
    fs_in: EndpointCandidate,
    fs_out: EndpointCandidate,
    hs_in: Option<EndpointCandidate>,
    hs_out: Option<EndpointCandidate>,
}

impl BulkEndpointSet {
    const fn has_high_speed_pair(&self) -> bool {
        self.hs_in.is_some() && self.hs_out.is_some()
    }
}

#[derive(Debug, Clone)]
struct InterfaceAltCandidate {
    alternate_setting: u8,
    endpoints: BulkEndpointSet,
    interface_number: u8,
}

struct OpenedBulkEndpoints {
    fs_in: Endpoint<Bulk, In>,
    fs_out: Endpoint<Bulk, Out>,
    hs_in: Option<Endpoint<Bulk, In>>,
    hs_out: Option<Endpoint<Bulk, Out>>,
}

/// Async USB Bulk transport for ORTEC `digiBASE` (`PID 0x000F`) and `digiBASE-RH` (`PID 0x001F`),
/// backed by [`nusb`].
pub struct NusbTransport {
    // Drop-order invariant (Rust drops struct fields strictly in declaration order):
    // 1. Bulk endpoints (`bulk_fs_in`, `bulk_fs_out`, `bulk_hs_in`, `bulk_hs_out`) cancel/release first.
    // 2. Claimed USB `claimed_interface` is released before closing the device handle.
    // 3. Underlying `nusb::Device` (`open_device`) closes the OS handle / Android `OwnedFd`.
    // 4. Optional external `owner_guard` (e.g. Android Kotlin `UsbDeviceConnection` wrapper)
    //    is dropped LAST so the OS file descriptor remains valid until `nusb::Device` is closed.
    bulk_fs_in: Endpoint<Bulk, In>,
    bulk_fs_out: Endpoint<Bulk, Out>,
    bulk_hs_in: Option<Endpoint<Bulk, In>>,
    bulk_hs_out: Option<Endpoint<Bulk, Out>>,
    claimed_interface: Interface,
    open_device: Device,
    owner_guard: Option<Box<dyn Any + Send + Sync>>,
    serial_number: Option<String>,
    timeout: Duration,
    variant: DigiBaseUsbVariant,
}

impl fmt::Debug for NusbTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let desc = self.open_device.device_descriptor();
        f.debug_struct("NusbTransport")
            .field(
                "bulk_fs_in",
                &format_args!("0x{:02X}", self.bulk_fs_in.endpoint_address()),
            )
            .field(
                "bulk_fs_out",
                &format_args!("0x{:02X}", self.bulk_fs_out.endpoint_address()),
            )
            .field(
                "bulk_hs_in",
                &self
                    .bulk_hs_in
                    .as_ref()
                    .map(|ep| format!("0x{:02X}", ep.endpoint_address())),
            )
            .field(
                "bulk_hs_out",
                &self
                    .bulk_hs_out
                    .as_ref()
                    .map(|ep| format!("0x{:02X}", ep.endpoint_address())),
            )
            .field(
                "claimed_interface",
                &self.claimed_interface.interface_number(),
            )
            .field(
                "open_device",
                &format_args!("0x{:04X}:0x{:04X}", desc.vendor_id(), desc.product_id()),
            )
            .field("owner_guard", &self.owner_guard.is_some())
            .field("serial_number", &self.serial_number)
            .field("timeout", &self.timeout)
            .field("variant", &self.variant)
            .finish()
    }
}

impl NusbTransport {
    /// Builds an [`NusbTransport`] from an already-opened [`nusb::Device`] (for example,
    /// obtained via `nusb::Device::from_fd` on Android or `DeviceInfo::open` on desktop),
    /// selecting the bulk interface (preferring dual-pair endpoints for
    /// [`DigiBaseUsbVariant::RadiationHardened`]), claiming the interface, configuring the
    /// alternate setting, opening Full-Speed and optional High-Speed endpoints, and reading
    /// the USB serial descriptor if `serial_number` is `None`.
    ///
    /// If `close_guard` is provided (such as an Android `UsbDeviceConnection` RAII guard), it
    /// is stored so it is guaranteed to drop strictly after all USB endpoints, the claimed
    /// interface, and the underlying [`nusb::Device`].
    ///
    /// Sends zero firmware traffic.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Usb`] or [`DigiBaseError::Protocol`] if reading the active
    /// configuration, claiming the interface, or opening bulk endpoints fails.
    pub async fn from_device(
        device: Device,
        variant: DigiBaseUsbVariant,
        serial_number: Option<String>,
        timeout: Duration,
        close_guard: Option<Box<dyn Any + Send + Sync>>,
    ) -> Result<Self> {
        // Bind `owner_guard` before `open_device` so LIFO local drops on early `?` error or
        // mid-`.await` cancellation still release endpoints -> interface -> device -> owner_guard.
        let owner_guard = close_guard;
        let open_device = device;

        let (intf_number, alt_setting, endpoints) = find_bulk_interface(&open_device, variant)?;

        let claimed_interface = open_device
            .claim_interface(intf_number)
            .await
            .map_err(|err| {
                DigiBaseError::Usb(format!(
                    "failed to claim USB interface {intf_number}: {err}"
                ))
            })?;
        if claimed_interface.get_alt_setting() != alt_setting {
            claimed_interface
                .set_alt_setting(alt_setting)
                .await
                .map_err(|err| {
                    DigiBaseError::Usb(format!(
                        "failed to select USB alternate setting {alt_setting}: {err}"
                    ))
                })?;
        }

        let opened = open_bulk_endpoints(&claimed_interface, endpoints)?;

        let serial_number = match serial_number {
            Some(serial) => Some(serial),
            None => {
                fetch_serial_descriptor(&open_device, timeout.min(SERIAL_DESCRIPTOR_TIMEOUT)).await
            }
        };

        let desc = open_device.device_descriptor();
        tracing::debug!(
            vid = format_args!("0x{:04X}", desc.vendor_id()),
            pid = format_args!("0x{:04X}", desc.product_id()),
            variant = ?variant,
            interface = intf_number,
            alt_setting,
            fs_in = format_args!("0x{:02X}", opened.fs_in.endpoint_address()),
            fs_out = format_args!("0x{:02X}", opened.fs_out.endpoint_address()),
            hs_in = ?opened.hs_in.as_ref().map(|ep| format!("0x{:02X}", ep.endpoint_address())),
            hs_out = ?opened.hs_out.as_ref().map(|ep| format!("0x{:02X}", ep.endpoint_address())),
            serial_number = ?serial_number,
            "opened digiBASE USB transport"
        );

        Ok(Self {
            bulk_fs_in: opened.fs_in,
            bulk_fs_out: opened.fs_out,
            bulk_hs_in: opened.hs_in,
            bulk_hs_out: opened.hs_out,
            claimed_interface,
            open_device,
            owner_guard,
            serial_number,
            timeout,
            variant,
        })
    }

    /// Enumerates connected ORTEC `digiBASE` (`PID 0x000F`) and `digiBASE-RH` (`PID 0x001F`)
    /// USB devices without opening handles or sending any firmware traffic.
    ///
    /// On Android, USB bus enumeration is not available via `nusb`; this returns `Ok(Vec::new())`
    /// and callers should obtain a [`nusb::Device`] via `nusb::Device::from_fd` and construct
    /// the transport with [`Self::from_device`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Usb`] if OS USB enumeration fails.
    pub fn list_devices() -> Result<Vec<UsbDeviceInfo>> {
        #[cfg(not(target_os = "android"))]
        {
            let devices = nusb::list_devices()
                .wait()
                .map_err(|err| DigiBaseError::Usb(format!("USB enumeration failed: {err}")))?;
            Ok(devices.filter_map(|dev| to_usb_device_info(&dev)).collect())
        }
        #[cfg(target_os = "android")]
        {
            tracing::trace!("USB bus enumeration is unavailable on Android");
            Ok(Vec::new())
        }
    }

    #[cfg(not(target_os = "android"))]
    async fn list_raw_devices() -> Result<Vec<(UsbDeviceInfo, nusb::DeviceInfo)>> {
        let devices = nusb::list_devices()
            .await
            .map_err(|err| DigiBaseError::Usb(format!("USB enumeration failed: {err}")))?;
        Ok(devices
            .filter_map(|dev| to_usb_device_info(&dev).map(|info| (info, dev)))
            .collect())
    }

    /// Opens the first discovered ORTEC `digiBASE` or `digiBASE-RH` USB device with zero
    /// firmware traffic.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceNotFound`] if no matching USB unit is connected, or
    /// [`DigiBaseError::Usb`] / [`DigiBaseError::Protocol`] if opening or claiming the bulk
    /// interface fails (or on Android, where USB bus enumeration is unavailable and
    /// [`Self::from_device`] should be used instead).
    pub async fn open_first(timeout: Duration) -> Result<Self> {
        #[cfg(not(target_os = "android"))]
        {
            let (info, raw) = Self::list_raw_devices()
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| {
                    DigiBaseError::DeviceNotFound(
                        "no ORTEC digiBASE or digiBASE-RH USB device found".to_owned(),
                    )
                })?;
            Self::open_raw_device(info, raw, timeout).await
        }
        #[cfg(target_os = "android")]
        {
            let _ = timeout;
            std::future::ready(Err(DigiBaseError::Usb(
                "USB bus enumeration is unavailable on Android; open a nusb::Device via from_fd and call NusbTransport::from_device".to_owned(),
            )))
            .await
        }
    }

    #[cfg(not(target_os = "android"))]
    async fn open_raw_device(
        info: UsbDeviceInfo,
        raw: nusb::DeviceInfo,
        timeout: Duration,
    ) -> Result<Self> {
        let device = raw
            .open()
            .await
            .map_err(|err| DigiBaseError::Usb(format!("failed to open USB device: {err}")))?;
        Self::from_device(device, info.variant, info.serial_number, timeout, None).await
    }

    /// Opens the ORTEC `digiBASE` or `digiBASE-RH` USB device whose serial number matches
    /// `serial`, sending zero firmware traffic.
    ///
    /// Checks OS-cached serial descriptors first, then falls back to fetching the standard USB
    /// serial string descriptor (bounded by `min(timeout, 1 s)`) for matching devices whose
    /// OS-cached serial is `None`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceNotFound`] if no matching serial is found, or
    /// [`DigiBaseError::Usb`] / [`DigiBaseError::Protocol`] if opening or claiming the bulk
    /// interface fails (or on Android, where USB bus enumeration is unavailable and
    /// [`Self::from_device`] should be used instead).
    pub async fn open_serial(serial: &str, timeout: Duration) -> Result<Self> {
        #[cfg(not(target_os = "android"))]
        {
            let devices = Self::list_raw_devices().await?;
            let mut uncached = Vec::new();
            for (info, raw) in devices {
                if info.serial_number.as_deref() == Some(serial) {
                    return Self::open_raw_device(info, raw, timeout).await;
                }
                if info.serial_number.is_none() {
                    uncached.push((info, raw));
                }
            }

            let desc_timeout = timeout.min(SERIAL_DESCRIPTOR_TIMEOUT);
            for (mut info, raw) in uncached {
                let Some(fetched) = Self::query_uncached_serial(&info, &raw, desc_timeout).await
                else {
                    continue;
                };
                if fetched == serial {
                    info.serial_number = Some(fetched);
                    return Self::open_raw_device(info, raw, timeout).await;
                }
            }

            Err(DigiBaseError::DeviceNotFound(format!(
                "USB digiBASE with serial `{serial}` not found"
            )))
        }
        #[cfg(target_os = "android")]
        {
            let _ = (serial, timeout);
            std::future::ready(Err(DigiBaseError::Usb(
                "USB bus enumeration is unavailable on Android; open a nusb::Device via from_fd and call NusbTransport::from_device".to_owned(),
            )))
            .await
        }
    }

    #[cfg(not(target_os = "android"))]
    async fn query_uncached_serial(
        info: &UsbDeviceInfo,
        raw: &nusb::DeviceInfo,
        desc_timeout: Duration,
    ) -> Option<String> {
        match tokio::time::timeout(desc_timeout, raw.get_serial_number_string().into_future()).await
        {
            Ok(Ok(serial)) => serial,
            Ok(Err(err)) => {
                tracing::debug!(
                    vid = format_args!("0x{:04X}", info.vendor_id),
                    pid = format_args!("0x{:04X}", info.product_id),
                    error = %err,
                    "failed to query uncached USB serial descriptor"
                );
                None
            }
            Err(_elapsed) => {
                tracing::debug!(
                    vid = format_args!("0x{:04X}", info.vendor_id),
                    pid = format_args!("0x{:04X}", info.product_id),
                    "timed out querying uncached USB serial descriptor"
                );
                None
            }
        }
    }

    async fn read_bulk(
        ep_in: &mut Endpoint<Bulk, In>,
        max_rx_len: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        Self::reap_pending_in(ep_in).await?;
        if max_rx_len == 0 {
            return Ok(Vec::new());
        }
        let transfer_len = round_up_in_transfer_len(max_rx_len, ep_in.max_packet_size())?;
        ep_in.submit(Buffer::new(transfer_len));
        match tokio::time::timeout(timeout, ep_in.next_complete()).await {
            Ok(completion) => match completion.status {
                Ok(()) => {
                    let actual = completion
                        .actual_len
                        .min(completion.buffer.len())
                        .min(max_rx_len);
                    Ok(completion
                        .buffer
                        .get(..actual)
                        .unwrap_or(&completion.buffer)
                        .to_vec())
                }
                Err(err) => {
                    if err == TransferError::Stall && ep_in.pending() == 0 {
                        if let Err(clear_err) = ep_in.clear_halt().await {
                            tracing::debug!(error = %clear_err, "clear_halt failed on Bulk IN");
                        }
                    }
                    Err(map_transfer_error("IN", err))
                }
            },
            Err(_elapsed) => {
                Self::reap_pending_in(ep_in).await?;
                Err(DigiBaseError::Timeout(timeout))
            }
        }
    }

    async fn reap_pending_in(ep_in: &mut Endpoint<Bulk, In>) -> Result<()> {
        if ep_in.pending() == 0 {
            return Ok(());
        }
        ep_in.cancel_all();
        let mut saw_stall = false;
        while ep_in.pending() > 0 {
            match tokio::time::timeout(CANCEL_REAP_TIMEOUT, ep_in.next_complete()).await {
                Ok(completion) => {
                    if completion.status == Err(TransferError::Stall) {
                        saw_stall = true;
                    }
                }
                Err(_elapsed) => {
                    let remaining = ep_in.pending();
                    tracing::warn!(
                        ep_in = format_args!("0x{:02X}", ep_in.endpoint_address()),
                        pending = remaining,
                        "timed out reaping pending USB Bulk IN transfer(s)"
                    );
                    return Err(DigiBaseError::Usb(format!(
                        "timed out reaping {remaining} pending USB Bulk IN transfer(s)"
                    )));
                }
            }
        }
        if saw_stall && ep_in.pending() == 0 {
            if let Err(clear_err) = ep_in.clear_halt().await {
                tracing::debug!(error = %clear_err, "clear_halt failed while reaping Bulk IN");
            }
        }
        Ok(())
    }

    async fn reap_pending_out(ep_out: &mut Endpoint<Bulk, Out>) -> Result<()> {
        if ep_out.pending() == 0 {
            return Ok(());
        }
        ep_out.cancel_all();
        let mut saw_stall = false;
        while ep_out.pending() > 0 {
            match tokio::time::timeout(CANCEL_REAP_TIMEOUT, ep_out.next_complete()).await {
                Ok(completion) => {
                    if completion.status == Err(TransferError::Stall) {
                        saw_stall = true;
                    }
                }
                Err(_elapsed) => {
                    let remaining = ep_out.pending();
                    tracing::warn!(
                        ep_out = format_args!("0x{:02X}", ep_out.endpoint_address()),
                        pending = remaining,
                        "timed out reaping pending USB Bulk OUT transfer(s)"
                    );
                    return Err(DigiBaseError::Usb(format!(
                        "timed out reaping {remaining} pending USB Bulk OUT transfer(s)"
                    )));
                }
            }
        }
        if saw_stall && ep_out.pending() == 0 {
            if let Err(clear_err) = ep_out.clear_halt().await {
                tracing::debug!(error = %clear_err, "clear_halt failed while reaping Bulk OUT");
            }
        }
        Ok(())
    }

    /// Updates the per-transfer timeout used for subsequent exchanges.
    pub const fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Returns the configured per-transfer timeout.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    async fn write_bulk(
        ep_out: &mut Endpoint<Bulk, Out>,
        data: Vec<u8>,
        timeout: Duration,
    ) -> Result<()> {
        Self::reap_pending_out(ep_out).await?;
        let expected_len = data.len();
        ep_out.submit(Buffer::from(data));
        match tokio::time::timeout(timeout, ep_out.next_complete()).await {
            Ok(completion) => match completion.status {
                Ok(()) => {
                    if completion.actual_len != expected_len {
                        return Err(DigiBaseError::Usb(format!(
                            "USB Bulk OUT short write: sent {} of {expected_len} bytes",
                            completion.actual_len
                        )));
                    }
                    Ok(())
                }
                Err(err) => {
                    if err == TransferError::Stall && ep_out.pending() == 0 {
                        if let Err(clear_err) = ep_out.clear_halt().await {
                            tracing::debug!(error = %clear_err, "clear_halt failed on Bulk OUT");
                        }
                    }
                    Err(map_transfer_error("OUT", err))
                }
            },
            Err(_elapsed) => {
                Self::reap_pending_out(ep_out).await?;
                Err(DigiBaseError::Timeout(timeout))
            }
        }
    }
}

impl UsbTransport for NusbTransport {
    fn exchange<'fut>(
        &'fut mut self,
        pipe: UsbPipe,
        framing: UsbFraming,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        Box::pin(async move {
            let timeout = self.timeout;
            let effective_pipe = match framing {
                UsbFraming::UsbDialogPadByte => UsbPipe::FullSpeed,
                UsbFraming::SendCommandZlp => pipe,
            };

            let (ep_out, ep_in) = match effective_pipe {
                UsbPipe::FullSpeed => (&mut self.bulk_fs_out, &mut self.bulk_fs_in),
                UsbPipe::HighSpeed => (
                    self.bulk_hs_out.as_mut().unwrap_or(&mut self.bulk_fs_out),
                    self.bulk_hs_in.as_mut().unwrap_or(&mut self.bulk_fs_in),
                ),
            };

            // Reap any leftover URBs from an externally cancelled future before issuing new I/O.
            Self::reap_pending_out(ep_out).await?;
            Self::reap_pending_in(ep_in).await?;

            match framing {
                UsbFraming::SendCommandZlp => {
                    let send_zlp = needs_64_byte_boundary_framing(tx.len());
                    tracing::trace!(
                        pipe = ?effective_pipe,
                        ep_out = format_args!("0x{:02X}", ep_out.endpoint_address()),
                        ep_in = format_args!("0x{:02X}", ep_in.endpoint_address()),
                        tx_len = tx.len(),
                        send_zlp,
                        max_rx_len,
                        "USB SendCommandZlp exchange"
                    );
                    Self::write_bulk(ep_out, tx.to_vec(), timeout).await?;
                    if send_zlp {
                        tracing::trace!(
                            ep_out = format_args!("0x{:02X}", ep_out.endpoint_address()),
                            "sending 0-byte USB ZLP after 64-byte-aligned payload"
                        );
                        Self::write_bulk(ep_out, Vec::new(), timeout).await?;
                    }
                    let mut rx = Self::read_bulk(ep_in, max_rx_len, timeout).await?;
                    if effective_pipe == UsbPipe::HighSpeed && rx.is_empty() && max_rx_len > 0 {
                        tracing::trace!(
                            "synthesizing [0x01] ack for 0-byte High-Speed Bulk IN reply"
                        );
                        rx.push(0x01);
                    }
                    tracing::trace!(rx_len = rx.len(), "USB SendCommandZlp completed");
                    Ok(rx)
                }
                UsbFraming::UsbDialogPadByte => {
                    let padded = build_usb_dialog_tx(tx);
                    let was_padded = padded.len() != tx.len();
                    tracing::trace!(
                        ep_out = format_args!("0x{:02X}", ep_out.endpoint_address()),
                        ep_in = format_args!("0x{:02X}", ep_in.endpoint_address()),
                        tx_len = tx.len(),
                        wire_tx_len = padded.len(),
                        was_padded,
                        max_rx_len,
                        "USB UsbDialogPadByte exchange"
                    );
                    Self::write_bulk(ep_out, padded, timeout).await?;
                    let rx = Self::read_bulk(ep_in, max_rx_len, timeout).await?;
                    tracing::trace!(rx_len = rx.len(), "USB UsbDialogPadByte completed");
                    Ok(rx)
                }
            }
        })
    }

    fn serial_number(&self) -> Option<&str> {
        self.serial_number.as_deref()
    }

    fn variant(&self) -> DigiBaseUsbVariant {
        self.variant
    }
}

/// Selects Pipe 0/1 (1st Bulk IN/OUT = Full-Speed) and optional Pipe 2/3 (2nd Bulk IN/OUT =
/// High-Speed).
fn select_bulk_endpoints(endpoints: &[EndpointCandidate]) -> Option<BulkEndpointSet> {
    let mut fs_in = None;
    let mut fs_out = None;
    let mut hs_in = None;
    let mut hs_out = None;

    for &ep in endpoints {
        if (ep.attributes & BULK_TRANSFER_TYPE_MASK) != BULK_TRANSFER_TYPE {
            continue;
        }
        if (ep.address & ENDPOINT_DIRECTION_IN_MASK) != 0 {
            if fs_in.is_none() {
                fs_in = Some(ep);
            } else if hs_in.is_none() {
                hs_in = Some(ep);
            }
        } else if fs_out.is_none() {
            fs_out = Some(ep);
        } else if hs_out.is_none() {
            hs_out = Some(ep);
        }
    }

    Some(BulkEndpointSet {
        fs_in: fs_in?,
        fs_out: fs_out?,
        hs_in,
        hs_out,
    })
}

/// Returns `true` when `tx_len` is a non-zero multiple of 64 bytes (`(tx_len & 0x3F) == 0`).
#[must_use]
const fn needs_64_byte_boundary_framing(tx_len: usize) -> bool {
    tx_len > 0 && tx_len.trailing_zeros() >= 6
}

/// Prepares the Bulk OUT buffer for [`UsbFraming::UsbDialogPadByte`], appending a single `0x00`
/// pad byte whenever `tx.len()` is a non-zero multiple of 64 bytes.
fn build_usb_dialog_tx(tx: &[u8]) -> Vec<u8> {
    if needs_64_byte_boundary_framing(tx.len()) {
        let mut padded = Vec::with_capacity(tx.len().saturating_add(1));
        padded.extend_from_slice(tx);
        padded.push(0x00);
        padded
    } else {
        tx.to_vec()
    }
}

/// Rounds `max_rx_len` up to a non-zero multiple of `max_packet_size`, as required by
/// `nusb::Endpoint::submit` for Bulk IN transfers.
fn round_up_in_transfer_len(max_rx_len: usize, max_packet_size: usize) -> Result<usize> {
    let Some(rem) = max_rx_len.checked_rem(max_packet_size) else {
        return Err(DigiBaseError::Protocol(
            "USB Bulk IN endpoint reported zero max_packet_size".to_owned(),
        ));
    };
    if rem == 0 {
        Ok(max_rx_len)
    } else {
        max_rx_len
            .checked_add(max_packet_size.saturating_sub(rem))
            .ok_or_else(|| {
                DigiBaseError::Protocol("USB Bulk IN transfer length overflow".to_owned())
            })
    }
}

/// Chooses the best interface/alternate-setting candidate for `variant`:
/// - On `RadiationHardened`, prefers a candidate exposing `>= 2` Bulk IN/OUT pairs (preferring
///   interface 0 among those) before falling back to a single-pair alt setting.
/// - On `Standard`, prefers interface 0 with a Bulk IN/OUT pair before falling back to any other
///   interface.
fn pick_bulk_interface(
    candidates: &[InterfaceAltCandidate],
    variant: DigiBaseUsbVariant,
) -> Option<(u8, u8, BulkEndpointSet)> {
    let find_best = |require_hs: bool| -> Option<(u8, u8, BulkEndpointSet)> {
        let mut fallback = None;
        for cand in candidates {
            if require_hs && !cand.endpoints.has_high_speed_pair() {
                continue;
            }
            let entry = (
                cand.interface_number,
                cand.alternate_setting,
                cand.endpoints,
            );
            if cand.interface_number == 0 {
                return Some(entry);
            }
            if fallback.is_none() {
                fallback = Some(entry);
            }
        }
        fallback
    };

    if variant == DigiBaseUsbVariant::RadiationHardened {
        if let Some(dual) = find_best(true) {
            return Some(dual);
        }
    }
    find_best(false)
}

fn open_bulk_endpoints(
    claimed_interface: &Interface,
    endpoints: BulkEndpointSet,
) -> Result<OpenedBulkEndpoints> {
    let fs_in = claimed_interface
        .endpoint::<Bulk, In>(endpoints.fs_in.address)
        .map_err(|err| {
            DigiBaseError::Usb(format!(
                "failed to open Full-Speed Bulk IN endpoint 0x{:02X}: {err}",
                endpoints.fs_in.address
            ))
        })?;
    let fs_out = claimed_interface
        .endpoint::<Bulk, Out>(endpoints.fs_out.address)
        .map_err(|err| {
            DigiBaseError::Usb(format!(
                "failed to open Full-Speed Bulk OUT endpoint 0x{:02X}: {err}",
                endpoints.fs_out.address
            ))
        })?;
    let hs_in =
        match endpoints.hs_in {
            Some(ep) => Some(claimed_interface.endpoint::<Bulk, In>(ep.address).map_err(
                |err| {
                    DigiBaseError::Usb(format!(
                        "failed to open High-Speed Bulk IN endpoint 0x{:02X}: {err}",
                        ep.address
                    ))
                },
            )?),
            None => None,
        };
    let hs_out = match endpoints.hs_out {
        Some(ep) => Some(
            claimed_interface
                .endpoint::<Bulk, Out>(ep.address)
                .map_err(|err| {
                    DigiBaseError::Usb(format!(
                        "failed to open High-Speed Bulk OUT endpoint 0x{:02X}: {err}",
                        ep.address
                    ))
                })?,
        ),
        None => None,
    };
    Ok(OpenedBulkEndpoints {
        fs_in,
        fs_out,
        hs_in,
        hs_out,
    })
}

fn find_bulk_interface(
    device: &Device,
    variant: DigiBaseUsbVariant,
) -> Result<(u8, u8, BulkEndpointSet)> {
    let config = device.active_configuration().map_err(|err| {
        DigiBaseError::Usb(format!("failed to read active USB configuration: {err}"))
    })?;

    let mut candidates = Vec::new();
    for intf in config.interface_alt_settings() {
        let ep_candidates: Vec<EndpointCandidate> = intf
            .endpoints()
            .map(|ep| EndpointCandidate {
                address: ep.address(),
                attributes: ep.attributes(),
                max_packet_size: ep.max_packet_size(),
            })
            .collect();
        if let Some(endpoints) = select_bulk_endpoints(&ep_candidates) {
            candidates.push(InterfaceAltCandidate {
                alternate_setting: intf.alternate_setting(),
                endpoints,
                interface_number: intf.interface_number(),
            });
        }
    }

    pick_bulk_interface(&candidates, variant).ok_or_else(|| {
        DigiBaseError::Protocol(
            "no USB interface exposes both Bulk IN and Bulk OUT endpoints".to_owned(),
        )
    })
}

#[cfg(not(target_os = "android"))]
fn to_usb_device_info(dev: &nusb::DeviceInfo) -> Option<UsbDeviceInfo> {
    if dev.vendor_id() != VID_ORTEC {
        return None;
    }
    let variant = DigiBaseUsbVariant::from_pid(dev.product_id())?;
    Some(UsbDeviceInfo {
        product_id: dev.product_id(),
        product_string: dev.product_string().map(ToOwned::to_owned),
        serial_number: dev.serial_number().map(ToOwned::to_owned),
        variant,
        vendor_id: dev.vendor_id(),
    })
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

fn map_transfer_error(direction: &str, err: TransferError) -> DigiBaseError {
    match err {
        TransferError::Cancelled => {
            DigiBaseError::Usb(format!("USB {direction} transfer cancelled"))
        }
        TransferError::Stall => DigiBaseError::Usb(format!("USB {direction} endpoint stalled")),
        TransferError::Disconnected => DigiBaseError::Usb("USB device disconnected".to_owned()),
        TransferError::Fault => DigiBaseError::Usb(format!(
            "USB {direction} hardware fault or protocol violation"
        )),
        TransferError::InvalidArgument => DigiBaseError::invalid_parameter(
            "usb_transfer",
            format!("invalid USB {direction} transfer argument"),
        ),
        TransferError::Unknown(code) => DigiBaseError::Usb(format!(
            "USB {direction} transfer failed (OS code 0x{code:08X})"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_bulk_endpoints_discovers_fs_and_optional_hs_pairs() {
        // Dual-pipe layout matching digiBASE-RH (interrupt endpoint ignored).
        let candidates = [
            EndpointCandidate {
                address: 0x83,
                attributes: 0x03, // Interrupt — ignored
                max_packet_size: 16,
            },
            EndpointCandidate {
                address: 0x81,
                attributes: 0x02, // Bulk IN #1 (FS)
                max_packet_size: 64,
            },
            EndpointCandidate {
                address: 0x01,
                attributes: 0x02, // Bulk OUT #1 (FS)
                max_packet_size: 64,
            },
            EndpointCandidate {
                address: 0x86,
                attributes: 0x02, // Bulk IN #2 (HS)
                max_packet_size: 512,
            },
            EndpointCandidate {
                address: 0x02,
                attributes: 0x02, // Bulk OUT #2 (HS)
                max_packet_size: 512,
            },
        ];
        let eps = select_bulk_endpoints(&candidates).expect("expected bulk endpoints");
        assert_eq!(eps.fs_in.address, 0x81);
        assert_eq!(eps.fs_out.address, 0x01);
        assert_eq!(eps.hs_in.unwrap().address, 0x86);
        assert_eq!(eps.hs_out.unwrap().address, 0x02);

        // Single-pipe layout matching Standard digiBASE.
        let single_pair = &candidates[1..3];
        let fs_only = select_bulk_endpoints(single_pair).expect("expected FS pair");
        assert_eq!(fs_only.fs_in.address, 0x81);
        assert_eq!(fs_only.fs_out.address, 0x01);
        assert!(fs_only.hs_in.is_none());
        assert!(fs_only.hs_out.is_none());

        // Missing Bulk OUT -> None.
        assert!(select_bulk_endpoints(&candidates[0..2]).is_none());
    }

    #[test]
    fn framing_64_byte_boundary_rules_match_protocol() {
        assert!(!needs_64_byte_boundary_framing(0));
        assert!(!needs_64_byte_boundary_framing(1));
        assert!(!needs_64_byte_boundary_framing(63));
        assert!(needs_64_byte_boundary_framing(64));
        assert!(!needs_64_byte_boundary_framing(65));
        assert!(needs_64_byte_boundary_framing(128));
        assert!(!needs_64_byte_boundary_framing(81)); // SetHardwareState

        let unaligned = vec![0x06, 0x00, 0x02, 0x00];
        assert_eq!(build_usb_dialog_tx(&unaligned), unaligned);

        let aligned_64 = vec![0xAA; 64];
        let padded = build_usb_dialog_tx(&aligned_64);
        assert_eq!(padded.len(), 65);
        assert_eq!(padded.get(..64), Some(aligned_64.as_slice()));
        assert_eq!(padded.get(64).copied(), Some(0x00));
    }

    #[test]
    fn pick_bulk_interface_prefers_dual_pair_alt_setting_for_rh() {
        let single_eps = BulkEndpointSet {
            fs_in: EndpointCandidate {
                address: 0x81,
                attributes: 0x02,
                max_packet_size: 64,
            },
            fs_out: EndpointCandidate {
                address: 0x01,
                attributes: 0x02,
                max_packet_size: 64,
            },
            hs_in: None,
            hs_out: None,
        };
        let dual_eps = BulkEndpointSet {
            hs_in: Some(EndpointCandidate {
                address: 0x86,
                attributes: 0x02,
                max_packet_size: 512,
            }),
            hs_out: Some(EndpointCandidate {
                address: 0x02,
                attributes: 0x02,
                max_packet_size: 512,
            }),
            ..single_eps
        };

        let alts = [
            InterfaceAltCandidate {
                interface_number: 0,
                alternate_setting: 0,
                endpoints: single_eps,
            },
            InterfaceAltCandidate {
                interface_number: 0,
                alternate_setting: 1,
                endpoints: dual_eps,
            },
        ];

        // RH prefers alt setting 1 with both FS and HS pairs.
        let (intf, alt, eps) =
            pick_bulk_interface(&alts, DigiBaseUsbVariant::RadiationHardened).unwrap();
        assert_eq!((intf, alt), (0, 1));
        assert!(eps.has_high_speed_pair());

        // Standard takes interface 0 alt 0 directly.
        let (std_intf, std_alt, _) =
            pick_bulk_interface(&alts, DigiBaseUsbVariant::Standard).unwrap();
        assert_eq!((std_intf, std_alt), (0, 0));

        // RH falls back to single-pair alt setting if no dual-pair alt setting exists.
        let (fb_intf, fb_alt, fb_eps) =
            pick_bulk_interface(&alts[..1], DigiBaseUsbVariant::RadiationHardened).unwrap();
        assert_eq!((fb_intf, fb_alt), (0, 0));
        assert!(!fb_eps.has_high_speed_pair());
    }

    #[test]
    fn round_up_in_transfer_len_aligns_to_max_packet_size() {
        assert_eq!(round_up_in_transfer_len(1, 64).unwrap(), 64);
        assert_eq!(round_up_in_transfer_len(64, 64).unwrap(), 64);
        assert_eq!(round_up_in_transfer_len(81, 64).unwrap(), 128);
        assert_eq!(round_up_in_transfer_len(4097, 512).unwrap(), 4608);
        drop(round_up_in_transfer_len(81, 0).unwrap_err());
    }

    #[test]
    fn from_device_signature_send_sync_and_close_guard_drop_order() {
        use std::future::Future;
        use std::sync::{Arc, Mutex};

        fn assert_send_sync<T: Send + Sync>() {}

        fn assert_from_device_future_send<F, Fut>(_f: F)
        where
            F: Fn(
                Device,
                DigiBaseUsbVariant,
                Option<String>,
                Duration,
                Option<Box<dyn Any + Send + Sync>>,
            ) -> Fut,
            Fut: Future<Output = Result<NusbTransport>> + Send,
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

        // Mirrors NusbTransport field declaration order:
        // bulk_fs/hs endpoints -> claimed_interface -> open_device -> owner_guard.
        struct DropOrderMirror {
            bulk_fs_in: DropTag,
            bulk_fs_out: DropTag,
            bulk_hs_in: Option<DropTag>,
            bulk_hs_out: Option<DropTag>,
            claimed_interface: DropTag,
            open_device: DropTag,
            owner_guard: Option<Box<dyn Any + Send + Sync>>,
        }

        impl DropOrderMirror {
            const fn is_armed(&self) -> bool {
                !self.bulk_fs_in.label.is_empty()
                    && !self.bulk_fs_out.label.is_empty()
                    && self.bulk_hs_in.is_some()
                    && self.bulk_hs_out.is_some()
                    && !self.claimed_interface.label.is_empty()
                    && !self.open_device.label.is_empty()
                    && self.owner_guard.is_some()
            }
        }

        assert_send_sync::<NusbTransport>();
        assert_from_device_future_send(NusbTransport::from_device);

        let log = Arc::new(Mutex::new(Vec::new()));
        {
            let mirror = DropOrderMirror {
                bulk_fs_in: DropTag {
                    label: "fs_in",
                    log: Arc::clone(&log),
                },
                bulk_fs_out: DropTag {
                    label: "fs_out",
                    log: Arc::clone(&log),
                },
                bulk_hs_in: Some(DropTag {
                    label: "hs_in",
                    log: Arc::clone(&log),
                }),
                bulk_hs_out: Some(DropTag {
                    label: "hs_out",
                    log: Arc::clone(&log),
                }),
                claimed_interface: DropTag {
                    label: "interface",
                    log: Arc::clone(&log),
                },
                open_device: DropTag {
                    label: "device",
                    log: Arc::clone(&log),
                },
                owner_guard: Some(Box::new(DropTag {
                    label: "close_guard",
                    log: Arc::clone(&log),
                })),
            };
            assert!(mirror.is_armed());
        }
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                "fs_in",
                "fs_out",
                "hs_in",
                "hs_out",
                "interface",
                "device",
                "close_guard"
            ]
        );
    }
}
