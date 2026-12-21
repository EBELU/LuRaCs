//! Async USB Bulk IN/OUT transport built on [`nusb`] for ORTEC `Detective-X` and legacy
//! `Detective`-family spectrometers.
//!
//! Implements device enumeration across all 7 `VID 0x0A2D` Detective-family PIDs
//! (`0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`, `0x003F`), interface/endpoint
//! discovery for Full-Speed and High-Speed bulk pairs, cancellation-safe pending-URB reaping with
//! stall recovery, and variant-specific wire framing:
//! - **Full-Speed command channel (`fs_dialog`, Pipe 1 OUT / Pipe 0 IN):**
//!   - `Detective-X` (`PID 0x003F`): prepends `dev_seg = 0x01` and appends a `0x00` pad byte
//!     (`tx.len() + 2` bytes, with an extra `0x00` if `(tx.len() + 2) % 64 == 0` so transfers
//!     never end on a 64-byte boundary without a short packet).
//!   - Legacy `Detective`-family (all other 6 PIDs): 0-byte prefix, appending a single `0x00` pad
//!     byte whenever `tx.len() > 0 && (tx.len() & 0x3F) == 0`.
//! - **High-Speed data channel (`hs_dialog`, Pipe 3 OUT / Pipe 2 IN):**
//!   - `Detective` (`PID 0x0010`): unsupported (`Error::UnsupportedFeature`).
//!   - `Detective-X` (`PID 0x003F`): prepends `dev_seg = 0x01` (`9` B OUT), reads the 4-byte
//!     little-endian payload-length header on Pipe 2, reads the payload bytes, and performs a
//!     1-byte dummy read on Pipe 2 to drain the hardware ZLP whenever
//!     `actual_rx > 0 && actual_rx % hs_in_mps == 0`.
//!   - Legacy High-Speed `Detective`-family: writes `tx` verbatim (`8` B OUT) and reads
//!     `max_rx_len + 1` bytes on Pipe 2 so any trailing ZLP is consumed in a single URB.

use std::any::Any;
use std::fmt;
use std::time::Duration;

#[cfg(not(target_os = "android"))]
use nusb::MaybeFuture as _;
use nusb::descriptors::language_id;
use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{Device, Endpoint, Interface};

use crate::error::{DetectiveXError, Result};
#[cfg(not(target_os = "android"))]
use crate::transport::VID_ORTEC;
use crate::transport::{BoxFuture, DetectiveUsbVariant, UsbDeviceInfo, UsbTransport};

pub use crate::transport::{
    DEV_SEG_DETECTIVE_X, frame_fs_dialog_tx, frame_hs_dialog_tx, needs_hs_zlp_drain,
};

const BULK_TRANSFER_TYPE_MASK: u8 = 0x03;
const BULK_TRANSFER_TYPE: u8 = 0x02;
const ENDPOINT_DIRECTION_IN_MASK: u8 = 0x80;
const SERIAL_DESCRIPTOR_TIMEOUT: Duration = Duration::from_secs(1);
const CANCEL_REAP_TIMEOUT: Duration = Duration::from_millis(100);
const HS_HEADER_LEN: usize = 4;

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

/// Async USB Bulk transport for ORTEC `Detective-X` and legacy `Detective`-family spectrometers,
/// backed by [`nusb`].
pub struct NusbTransport {
    // Drop-order invariant (Rust drops struct fields strictly in declaration order, which is
    // simultaneously alphabetical):
    // 1. Bulk endpoints (`bulk_fs_*`, `bulk_hs_*`) cancel/release transfers first.
    // 2. `claimed_interface` is released before closing the device handle.
    // 3. `open_device` (`nusb::Device`) closes the OS handle / Android `OwnedFd`.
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
    variant: DetectiveUsbVariant,
}

impl fmt::Debug for NusbTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
                &format_args!(
                    "pid=0x{:04X}",
                    self.open_device.device_descriptor().product_id()
                ),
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
    /// selecting the bulk interface (preferring dual-pair Full-Speed + High-Speed endpoints
    /// for variants where [`DetectiveUsbVariant::uses_high_speed_get_data`] is `true`),
    /// claiming the interface, configuring the alternate setting, opening FS/HS bulk
    /// endpoints, and reading the USB serial descriptor if `serial_number` is `None`.
    ///
    /// If `close_guard` is provided (such as an Android `UsbDeviceConnection` RAII guard), it
    /// is stored as the final struct field so it is guaranteed to drop strictly after all USB
    /// endpoints, the claimed interface, and the underlying [`nusb::Device`].
    ///
    /// Sends zero firmware traffic.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Usb`] or [`DetectiveXError::Protocol`] if reading the active
    /// configuration, claiming the interface, or opening bulk endpoints fails.
    pub async fn from_device(
        device: Device,
        variant: DetectiveUsbVariant,
        serial_number: Option<String>,
        timeout: Duration,
        close_guard: Option<Box<dyn Any + Send + Sync>>,
    ) -> Result<Self> {
        // Rebind `close_guard` before `device` under distinct names so LIFO local drops on
        // early `?` error or mid-`.await` cancellation release interface -> device -> guard.
        let owner_guard = close_guard;
        let open_device = device;

        let (intf_number, alt_setting, endpoints) = find_bulk_interface(&open_device, variant)?;

        let claimed_interface = open_device
            .claim_interface(intf_number)
            .await
            .map_err(|err| {
                DetectiveXError::Usb(format!(
                    "failed to claim USB interface {intf_number}: {err}"
                ))
            })?;
        if claimed_interface.get_alt_setting() != alt_setting {
            claimed_interface
                .set_alt_setting(alt_setting)
                .await
                .map_err(|err| {
                    DetectiveXError::Usb(format!(
                        "failed to select USB alternate setting {alt_setting}: {err}"
                    ))
                })?;
        }

        let bulk_fs_in = claimed_interface
            .endpoint::<Bulk, In>(endpoints.fs_in.address)
            .map_err(|err| {
                DetectiveXError::Usb(format!(
                    "failed to open Full-Speed Bulk IN endpoint 0x{:02X}: {err}",
                    endpoints.fs_in.address
                ))
            })?;
        let bulk_fs_out = claimed_interface
            .endpoint::<Bulk, Out>(endpoints.fs_out.address)
            .map_err(|err| {
                DetectiveXError::Usb(format!(
                    "failed to open Full-Speed Bulk OUT endpoint 0x{:02X}: {err}",
                    endpoints.fs_out.address
                ))
            })?;

        let bulk_hs_in = match endpoints.hs_in {
            Some(ep) => Some(claimed_interface.endpoint::<Bulk, In>(ep.address).map_err(
                |err| {
                    DetectiveXError::Usb(format!(
                        "failed to open High-Speed Bulk IN endpoint 0x{:02X}: {err}",
                        ep.address
                    ))
                },
            )?),
            None => None,
        };
        let bulk_hs_out = match endpoints.hs_out {
            Some(ep) => Some(
                claimed_interface
                    .endpoint::<Bulk, Out>(ep.address)
                    .map_err(|err| {
                        DetectiveXError::Usb(format!(
                            "failed to open High-Speed Bulk OUT endpoint 0x{:02X}: {err}",
                            ep.address
                        ))
                    })?,
            ),
            None => None,
        };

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
            fs_in = format_args!("0x{:02X}", bulk_fs_in.endpoint_address()),
            fs_out = format_args!("0x{:02X}", bulk_fs_out.endpoint_address()),
            hs_in = ?bulk_hs_in.as_ref().map(|ep| format!("0x{:02X}", ep.endpoint_address())),
            hs_out = ?bulk_hs_out.as_ref().map(|ep| format!("0x{:02X}", ep.endpoint_address())),
            serial_number = ?serial_number,
            "opened Detective-family USB transport"
        );

        Ok(Self {
            bulk_fs_in,
            bulk_fs_out,
            bulk_hs_in,
            bulk_hs_out,
            claimed_interface,
            open_device,
            owner_guard,
            serial_number,
            timeout,
            variant,
        })
    }

    /// Enumerates connected ORTEC `Detective-X` and `Detective`-family USB devices
    /// (`VID 0x0A2D`, all 7 supported PIDs) without opening handles or sending firmware traffic.
    ///
    /// On Android, USB bus enumeration is not available via `nusb`; this returns `Ok(Vec::new())`
    /// and callers should obtain a [`nusb::Device`] via `nusb::Device::from_fd` and construct
    /// the transport with [`Self::from_device`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Usb`] if OS USB enumeration fails.
    pub fn list_devices() -> Result<Vec<UsbDeviceInfo>> {
        #[cfg(not(target_os = "android"))]
        {
            let devices = nusb::list_devices()
                .wait()
                .map_err(|err| DetectiveXError::Usb(format!("USB enumeration failed: {err}")))?;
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
            .map_err(|err| DetectiveXError::Usb(format!("USB enumeration failed: {err}")))?;
        Ok(devices
            .filter_map(|dev| to_usb_device_info(&dev).map(|info| (info, dev)))
            .collect())
    }

    /// Opens the first discovered ORTEC `Detective-X` or `Detective`-family USB device with
    /// zero firmware traffic.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::DeviceNotFound`] if no matching USB unit is connected, or
    /// [`DetectiveXError::Usb`] / [`DetectiveXError::Protocol`] if opening or claiming the bulk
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
                    DetectiveXError::DeviceNotFound(
                        "no ORTEC Detective-X or Detective-family USB device found".to_owned(),
                    )
                })?;
            Self::open_raw_device(info, raw, timeout).await
        }
        #[cfg(target_os = "android")]
        {
            let _ = timeout;
            std::future::ready(Err(DetectiveXError::Usb(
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
            .map_err(|err| DetectiveXError::Usb(format!("failed to open USB device: {err}")))?;
        Self::from_device(device, info.variant, info.serial_number, timeout, None).await
    }

    /// Opens the ORTEC `Detective-X` or `Detective`-family USB device whose serial number
    /// matches `serial`, sending zero firmware traffic.
    ///
    /// Checks OS-cached serial descriptors first, then falls back to fetching the standard USB
    /// serial string descriptor (bounded by `min(timeout, 1 s)`) for matching devices whose
    /// OS-cached serial is `None`.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::DeviceNotFound`] if no matching serial is found, or
    /// [`DetectiveXError::Usb`] / [`DetectiveXError::Protocol`] if opening or claiming the bulk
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
                if Self::query_uncached_serial(&info, &raw, desc_timeout)
                    .await
                    .as_deref()
                    == Some(serial)
                {
                    info.serial_number = Some(serial.to_owned());
                    return Self::open_raw_device(info, raw, timeout).await;
                }
            }

            Err(DetectiveXError::DeviceNotFound(format!(
                "USB Detective-family device with serial `{serial}` not found"
            )))
        }
        #[cfg(target_os = "android")]
        {
            let _ = (serial, timeout);
            std::future::ready(Err(DetectiveXError::Usb(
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
        match tokio::time::timeout(desc_timeout, raw.get_serial_number_string()).await {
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
                Err(DetectiveXError::Timeout(timeout))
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
                    return Err(DetectiveXError::Usb(format!(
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
                    return Err(DetectiveXError::Usb(format!(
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
                        return Err(DetectiveXError::Usb(format!(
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
                Err(DetectiveXError::Timeout(timeout))
            }
        }
    }
}

impl UsbTransport for NusbTransport {
    fn fs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        expected_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        Box::pin(async move {
            let timeout = self.timeout;
            let framed = frame_fs_dialog_tx(self.variant, tx);

            Self::reap_pending_out(&mut self.bulk_fs_out).await?;
            Self::reap_pending_in(&mut self.bulk_fs_in).await?;

            tracing::trace!(
                variant = ?self.variant,
                ep_out = format_args!("0x{:02X}", self.bulk_fs_out.endpoint_address()),
                ep_in = format_args!("0x{:02X}", self.bulk_fs_in.endpoint_address()),
                tx_len = tx.len(),
                wire_tx_len = framed.len(),
                expected_rx_len,
                "USB Full-Speed dialog"
            );

            Self::write_bulk(&mut self.bulk_fs_out, framed, timeout).await?;
            let rx = Self::read_bulk(&mut self.bulk_fs_in, expected_rx_len, timeout).await?;
            tracing::trace!(rx_len = rx.len(), "USB Full-Speed dialog completed");
            Ok(rx)
        })
    }

    fn hs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        Box::pin(async move {
            if !self.variant.uses_high_speed_get_data() {
                return Err(DetectiveXError::UnsupportedFeature {
                    model: self.variant.model_name(),
                    feature: "High-Speed bulk data channel",
                });
            }

            let timeout = self.timeout;
            let variant = self.variant;
            let (Some(hs_out), Some(hs_in)) = (self.bulk_hs_out.as_mut(), self.bulk_hs_in.as_mut())
            else {
                return Err(DetectiveXError::Protocol(
                    "USB device did not expose High-Speed Bulk IN/OUT endpoints (Pipes 2/3)"
                        .to_owned(),
                ));
            };

            Self::reap_pending_out(hs_out).await?;
            Self::reap_pending_in(hs_in).await?;

            let framed = frame_hs_dialog_tx(variant, tx);
            tracing::trace!(
                variant = ?variant,
                ep_out = format_args!("0x{:02X}", hs_out.endpoint_address()),
                ep_in = format_args!("0x{:02X}", hs_in.endpoint_address()),
                tx_len = tx.len(),
                wire_tx_len = framed.len(),
                max_rx_len,
                "USB High-Speed dialog"
            );

            Self::write_bulk(hs_out, framed, timeout).await?;

            if variant.uses_detective_x_framing() {
                let header = Self::read_bulk(hs_in, HS_HEADER_LEN, timeout).await?;
                let dw_data_len = decode_detective_x_hs_header(&header, max_rx_len)?;
                if dw_data_len == 0 {
                    return Ok(Vec::new());
                }

                let payload = Self::read_bulk(hs_in, dw_data_len, timeout).await?;
                let actual_rx = payload.len();
                let hs_mps = hs_in.max_packet_size();
                if should_drain_hs_zlp(actual_rx, dw_data_len, hs_mps) {
                    tracing::trace!(
                        actual_rx,
                        hs_mps,
                        "performing 1-byte dummy read on HS Pipe 2 to drain hardware ZLP"
                    );
                    drop(Self::read_bulk(hs_in, 1, timeout).await?);
                }
                tracing::trace!(
                    dw_data_len,
                    actual_rx,
                    "Detective-X High-Speed dialog completed"
                );
                Ok(payload)
            } else {
                if max_rx_len == 0 {
                    return Ok(Vec::new());
                }
                // Request max_rx_len + 1 bytes so any trailing ZLP is consumed within one URB.
                let over_read_len = max_rx_len.checked_add(1).ok_or_else(|| {
                    DetectiveXError::Protocol(
                        "High-Speed Bulk IN over-read length overflow".to_owned(),
                    )
                })?;
                let mut payload = Self::read_bulk(hs_in, over_read_len, timeout).await?;
                if payload.len() > max_rx_len {
                    payload.truncate(max_rx_len);
                }
                tracing::trace!(
                    rx_len = payload.len(),
                    "legacy High-Speed dialog completed"
                );
                Ok(payload)
            }
        })
    }

    fn raw_fs_read(&mut self, max_rx_len: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
        Box::pin(async move {
            let timeout = self.timeout;
            tracing::trace!(
                ep_in = format_args!("0x{:02X}", self.bulk_fs_in.endpoint_address()),
                max_rx_len,
                "USB raw Full-Speed Bulk IN read"
            );
            Self::read_bulk(&mut self.bulk_fs_in, max_rx_len, timeout).await
        })
    }

    fn raw_fs_write<'fut>(&'fut mut self, tx: &'fut [u8]) -> BoxFuture<'fut, Result<()>> {
        Box::pin(async move {
            let timeout = self.timeout;
            tracing::trace!(
                ep_out = format_args!("0x{:02X}", self.bulk_fs_out.endpoint_address()),
                tx_len = tx.len(),
                "USB raw Full-Speed Bulk OUT write"
            );
            Self::write_bulk(&mut self.bulk_fs_out, tx.to_vec(), timeout).await
        })
    }

    fn serial_number(&self) -> Option<&str> {
        self.serial_number.as_deref()
    }

    fn variant(&self) -> DetectiveUsbVariant {
        self.variant
    }
}

/// Validates and decodes the 4-byte little-endian payload-length header returned by
/// Detective-X High-Speed Bulk IN transfers, rejecting lengths exceeding `max_rx_len`.
fn decode_detective_x_hs_header(header: &[u8], max_rx_len: usize) -> Result<usize> {
    let [b0, b1, b2, b3, ..] = header else {
        return Err(DetectiveXError::Protocol(format!(
            "Detective-X HS length header short read: got {} of {HS_HEADER_LEN} bytes",
            header.len()
        )));
    };
    let dw_data_len = u32::from_le_bytes([*b0, *b1, *b2, *b3]) as usize;
    if dw_data_len > max_rx_len {
        return Err(DetectiveXError::Protocol(format!(
            "Detective-X HS header length {dw_data_len} exceeds max_rx_len {max_rx_len}"
        )));
    }
    Ok(dw_data_len)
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

fn find_bulk_interface(
    device: &Device,
    variant: DetectiveUsbVariant,
) -> Result<(u8, u8, BulkEndpointSet)> {
    let config = device.active_configuration().map_err(|err| {
        DetectiveXError::Usb(format!("failed to read active USB configuration: {err}"))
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
                interface_number: intf.interface_number(),
                alternate_setting: intf.alternate_setting(),
                endpoints,
            });
        }
    }

    pick_bulk_interface(&candidates, variant).ok_or_else(|| {
        DetectiveXError::Protocol(
            "no USB interface exposes both Bulk IN and Bulk OUT endpoints".to_owned(),
        )
    })
}

fn map_transfer_error(direction: &str, err: TransferError) -> DetectiveXError {
    match err {
        TransferError::Cancelled => {
            DetectiveXError::Usb(format!("USB {direction} transfer cancelled"))
        }
        TransferError::Stall => DetectiveXError::Usb(format!("USB {direction} endpoint stalled")),
        TransferError::Disconnected => DetectiveXError::Usb("USB device disconnected".to_owned()),
        TransferError::Fault => DetectiveXError::Usb(format!(
            "USB {direction} hardware fault or protocol violation"
        )),
        TransferError::InvalidArgument => DetectiveXError::invalid_parameter(
            "usb_transfer",
            format!("invalid USB {direction} transfer argument"),
        ),
        TransferError::Unknown(code) => DetectiveXError::Usb(format!(
            "USB {direction} transfer failed (OS code 0x{code:08X})"
        )),
    }
}

/// Chooses the best interface/alternate-setting candidate for `variant`:
/// - For variants where [`DetectiveUsbVariant::uses_high_speed_get_data`] is `true`, prefers
///   a candidate exposing `>= 2` Bulk IN/OUT pairs (Pipe 0/1 FS + Pipe 2/3 HS, preferring
///   interface 0 among those) before falling back to a single-pair alt setting.
/// - For [`DetectiveUsbVariant::Detective`] (`PID 0x0010`), prefers interface 0 with a Bulk
///   IN/OUT pair before falling back to any other interface.
fn pick_bulk_interface(
    candidates: &[InterfaceAltCandidate],
    variant: DetectiveUsbVariant,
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

    if variant.uses_high_speed_get_data() {
        if let Some(dual) = find_best(true) {
            return Some(dual);
        }
    }
    find_best(false)
}

/// Rounds `max_rx_len` up to a non-zero multiple of `max_packet_size`, as required by
/// `nusb::Endpoint::submit` for Bulk IN transfers.
fn round_up_in_transfer_len(max_rx_len: usize, max_packet_size: usize) -> Result<usize> {
    let Some(rem) = max_rx_len.checked_rem(max_packet_size) else {
        return Err(DetectiveXError::Protocol(
            "USB Bulk IN endpoint reported zero max_packet_size".to_owned(),
        ));
    };
    if rem == 0 {
        Ok(max_rx_len)
    } else {
        let pad = max_packet_size.saturating_sub(rem);
        max_rx_len.checked_add(pad).ok_or_else(|| {
            DetectiveXError::Protocol("USB Bulk IN transfer length overflow".to_owned())
        })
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

/// Returns `true` when a Detective-X High-Speed Bulk IN read must issue a 1-byte dummy read to
/// drain a trailing hardware ZLP: only when the full `dw_data_len` bytes were received AND landed
/// on an exact multiple of `hs_mps`. If `actual_rx < dw_data_len`, the host controller already
/// terminated the URB on a short packet / ZLP, so issuing a second read would hang.
const fn should_drain_hs_zlp(actual_rx: usize, dw_data_len: usize, hs_mps: usize) -> bool {
    actual_rx == dw_data_len && needs_hs_zlp_drain(actual_rx, hs_mps)
}

#[cfg(not(target_os = "android"))]
fn to_usb_device_info(dev: &nusb::DeviceInfo) -> Option<UsbDeviceInfo> {
    if dev.vendor_id() != VID_ORTEC {
        return None;
    }
    let variant = DetectiveUsbVariant::from_pid(dev.product_id())?;
    Some(UsbDeviceInfo {
        variant,
        vendor_id: dev.vendor_id(),
        product_id: dev.product_id(),
        serial_number: dev.serial_number().map(ToOwned::to_owned),
        product_string: dev.product_string().map(ToOwned::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_bulk_endpoints_discovers_fs_and_optional_hs_pairs() {
        let candidates = [
            EndpointCandidate {
                address: 0x83,
                attributes: 0x03, // Interrupt — ignored
                max_packet_size: 16,
            },
            EndpointCandidate {
                address: 0x81,
                attributes: 0x02, // Bulk IN #1 (Pipe 0 FS)
                max_packet_size: 64,
            },
            EndpointCandidate {
                address: 0x01,
                attributes: 0x02, // Bulk OUT #1 (Pipe 1 FS)
                max_packet_size: 64,
            },
            EndpointCandidate {
                address: 0x86,
                attributes: 0x02, // Bulk IN #2 (Pipe 2 HS)
                max_packet_size: 512,
            },
            EndpointCandidate {
                address: 0x02,
                attributes: 0x02, // Bulk OUT #2 (Pipe 3 HS)
                max_packet_size: 512,
            },
        ];

        let eps = select_bulk_endpoints(&candidates).expect("expected bulk endpoints");
        assert_eq!(eps.fs_in.address, 0x81);
        assert_eq!(eps.fs_out.address, 0x01);
        assert_eq!(eps.hs_in.unwrap().address, 0x86);
        assert_eq!(eps.hs_out.unwrap().address, 0x02);
        assert!(eps.has_high_speed_pair());

        let fs_only = select_bulk_endpoints(&candidates[1..3]).expect("expected FS pair");
        assert!(!fs_only.has_high_speed_pair());

        // Missing Bulk OUT -> None.
        assert!(select_bulk_endpoints(&candidates[0..2]).is_none());
    }

    #[test]
    fn pick_bulk_interface_prefers_dual_pair_for_hs_variants_and_falls_back_cleanly() {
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

        let candidates = [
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

        // All HS variants (including DetectiveX, DetectiveXBoard, MicroDetective, etc.) select alt 1.
        for variant in [
            DetectiveUsbVariant::DetectiveX,
            DetectiveUsbVariant::DetectiveXBoard,
            DetectiveUsbVariant::MicroDetective,
            DetectiveUsbVariant::Detective200,
            DetectiveUsbVariant::Ldm,
            DetectiveUsbVariant::Idm200,
        ] {
            let (intf, alt, eps) = pick_bulk_interface(&candidates, variant).unwrap();
            assert_eq!((intf, alt), (0, 1));
            assert!(eps.has_high_speed_pair());
        }

        // Original Detective (PID 0x0010, FS-only) accepts interface 0 alt 0 immediately.
        let (det_intf, det_alt, det_eps) =
            pick_bulk_interface(&candidates, DetectiveUsbVariant::Detective).unwrap();
        assert_eq!((det_intf, det_alt), (0, 0));
        assert!(!det_eps.has_high_speed_pair());

        // HS variant falls back cleanly to single-pair interface if no dual-pair alt exists.
        let single_only = [candidates[0].clone()];
        let (fb_intf, fb_alt, fb_eps) =
            pick_bulk_interface(&single_only, DetectiveUsbVariant::DetectiveX).unwrap();
        assert_eq!((fb_intf, fb_alt), (0, 0));
        assert!(!fb_eps.has_high_speed_pair());
    }

    #[test]
    fn round_up_in_transfer_len_handles_boundaries_and_errors() {
        assert_eq!(round_up_in_transfer_len(0, 64).unwrap(), 0);
        assert_eq!(round_up_in_transfer_len(1, 64).unwrap(), 64);
        assert_eq!(round_up_in_transfer_len(64, 64).unwrap(), 64);
        assert_eq!(round_up_in_transfer_len(65, 64).unwrap(), 128);
        assert_eq!(round_up_in_transfer_len(0x8001, 512).unwrap(), 33_280);
        assert!(matches!(
            round_up_in_transfer_len(16, 0),
            Err(DetectiveXError::Protocol(_))
        ));
        assert!(matches!(
            round_up_in_transfer_len(usize::MAX, 64),
            Err(DetectiveXError::Protocol(_))
        ));
    }

    #[test]
    fn decode_detective_x_hs_header_validates_short_and_corrupt_lengths() {
        assert_eq!(
            decode_detective_x_hs_header(&[0, 0, 0, 0], 1024).unwrap(),
            0
        );
        assert_eq!(
            decode_detective_x_hs_header(&0x8000_u32.to_le_bytes(), 0x8000).unwrap(),
            0x8000
        );
        // Header exceeding caller's max_rx_len fails immediately with DetectiveXError::Protocol.
        assert!(matches!(
            decode_detective_x_hs_header(&8_193_u32.to_le_bytes(), 8_192),
            Err(DetectiveXError::Protocol(_))
        ));
        assert!(matches!(
            decode_detective_x_hs_header(&100_000_u32.to_le_bytes(), 8_192),
            Err(DetectiveXError::Protocol(_))
        ));
        // Short header fails with DetectiveXError::Protocol.
        assert!(matches!(
            decode_detective_x_hs_header(&[0x04, 0x00, 0x00], 1024),
            Err(DetectiveXError::Protocol(_))
        ));

        // ZLP drain only triggers when full dw_data_len arrived on an exact MPS boundary.
        assert!(should_drain_hs_zlp(512, 512, 512));
        assert!(should_drain_hs_zlp(0x8000, 0x8000, 512));
        // Packet-aligned short read (< dw_data_len) already consumed hardware ZLP -> no drain!
        assert!(!should_drain_hs_zlp(512, 1024, 512));
        assert!(!should_drain_hs_zlp(0, 0, 512));
    }

    #[test]
    fn fs_framing_helpers_match_detective_x_and_legacy_framing() {
        // Detective-X FS dialog: 4 B command -> 6 B [0x01, cmd..., 0x00]
        let cmd4 = [0x83, 0x00, 0x06, 0x00];
        assert_eq!(
            frame_fs_dialog_tx(DetectiveUsbVariant::DetectiveX, &cmd4),
            vec![0x01, 0x83, 0x00, 0x06, 0x00, 0x00]
        );
        // Detective-X FS dialog: 63 B -> 65 B [0x01, payload[63], 0x00]
        let cmd63 = vec![0xAA; 63];
        let framed63 = frame_fs_dialog_tx(DetectiveUsbVariant::DetectiveX, &cmd63);
        assert_eq!(framed63.len(), 65);
        assert_eq!(framed63.first().copied(), Some(0x01));
        assert_eq!(framed63.get(64).copied(), Some(0x00));
        // Detective-X FS dialog edge case: 62 B -> 65 B (never 64 B!)
        let cmd62 = vec![0xBB; 62];
        let framed62 = frame_fs_dialog_tx(DetectiveUsbVariant::DetectiveX, &cmd62);
        assert_eq!(framed62.len(), 65);
        assert_eq!(framed62.first().copied(), Some(0x01));
        assert_eq!(framed62.get(63..65), Some([0x00, 0x00].as_slice()));
        assert_ne!(framed62.len() % 64, 0);

        // Legacy Detective FS dialog: 0-byte prefix; pads only on non-zero multiples of 64.
        assert_eq!(
            frame_fs_dialog_tx(DetectiveUsbVariant::DetectiveXBoard, &cmd4),
            cmd4.to_vec()
        );
        let cmd64 = vec![0xCC; 64];
        let framed64 = frame_fs_dialog_tx(DetectiveUsbVariant::MicroDetective, &cmd64);
        assert_eq!(framed64.len(), 65);
        assert_eq!(framed64.get(64).copied(), Some(0x00));
    }

    #[test]
    fn hs_framing_and_zlp_helpers_match_wire_rules() {
        // HS dialog TX framing: 9 B on Detective-X (dev_seg + 8 B), 8 B on legacy variants.
        let hs_req = [0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00];
        let dx_hs = frame_hs_dialog_tx(DetectiveUsbVariant::DetectiveX, &hs_req);
        assert_eq!(dx_hs.len(), 9);
        assert_eq!(dx_hs.first().copied(), Some(0x01));
        assert_eq!(dx_hs.get(1..), Some(hs_req.as_slice()));
        assert_eq!(
            frame_hs_dialog_tx(DetectiveUsbVariant::DetectiveXBoard, &hs_req),
            hs_req.to_vec()
        );

        // HS ZLP drain condition.
        assert!(!needs_hs_zlp_drain(0, 512));
        assert!(!needs_hs_zlp_drain(4, 512));
        assert!(!needs_hs_zlp_drain(511, 512));
        assert!(needs_hs_zlp_drain(512, 512));
        assert!(needs_hs_zlp_drain(0x8000, 512));
        assert!(!needs_hs_zlp_drain(512, 0));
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
                DetectiveUsbVariant,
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

        assert_eq!(DEFAULT_USB_TIMEOUT, Duration::from_secs(30));
        assert_send_sync::<NusbTransport>();
        assert_from_device_future_send(NusbTransport::from_device);
        let _ = NusbTransport::list_devices;
        let _ = NusbTransport::open_first;
        let _ = NusbTransport::open_serial;
        let _ = NusbTransport::timeout;
        let _ = NusbTransport::set_timeout;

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
