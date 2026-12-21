//! Native async USB bulk transport link backed by `nusb`.
//!
//! Uses a fail-fast [`ReconnectPolicy::never`] policy; automatic reconnection is
//! reserved for wireless and network transports.

#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
#[cfg(not(target_os = "android"))]
use nusb::DeviceInfo;
use nusb::transfer::{Bulk, In, Out};
use nusb::{Device, Endpoint, Interface};
use tokio::sync::Mutex as AsyncMutex;

use super::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

const DEFAULT_USB_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const USB_CANCEL_REAP_TIMEOUT: Duration = Duration::from_millis(250);

#[cfg(unix)]
static USB_FD_OPENER: OnceLock<UsbFdOpener> = OnceLock::new();

struct NusbBackend;

struct NusbInterfaceHandle {
    // INVARIANT: Rust drops struct fields in declaration order. `in_ep` and `out_ep` must
    // drop before `interface`, `interface` must be released before `_device` closes the
    // underlying `OwnedFd`, and `_close_guard` must run last so any platform host (e.g.
    // Android `UsbDeviceConnection`) closes only after `nusb` is done.
    in_ep: AsyncMutex<Option<(u8, Endpoint<Bulk, In>)>>,
    out_ep: AsyncMutex<Option<(u8, Endpoint<Bulk, Out>)>>,
    interface: Interface,
    _device: Device,
    _close_guard: Option<Box<dyn std::any::Any + Send + Sync>>,
}

#[async_trait]
trait UsbBackend: Send + Sync {
    async fn open_interface(
        &self,
        vendor_id: u16,
        product_id: u16,
        serial: Option<&str>,
        interface_number: u8,
        name: &str,
    ) -> Result<Arc<dyn UsbInterfaceHandle>, LinkError>;
}

/// Owned USB file descriptor + optional drop guard returned by a platform USB FD opener.
#[cfg(unix)]
pub struct UsbFdHandle {
    /// Duplicated `OwnedFd` passed into `nusb::Device::from_fd`.
    pub fd: OwnedFd,
    /// Dropped *after* `nusb::Device` and `nusb::Interface` are released, so
    /// the platform host can safely close its underlying connection handle.
    pub close_guard: Option<Box<dyn std::any::Any + Send + Sync>>,
}

/// Callback invoked on platforms that supply USB devices via an externally opened file descriptor.
#[cfg(unix)]
pub type UsbFdOpener =
    Arc<dyn Fn(u16, u16, Option<&str>) -> Result<UsbFdHandle, LinkError> + Send + Sync>;

#[async_trait]
trait UsbInterfaceHandle: Send + Sync {
    async fn bulk_in(
        &self,
        endpoint: u8,
        max_len: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, LinkError>;

    async fn bulk_out(&self, endpoint: u8, data: &[u8]) -> Result<(), LinkError>;
}

/// Native async USB transport link.
pub struct UsbLink {
    name: String,
    in_endpoint: u8,
    out_endpoint: u8,
    policy: ReconnectPolicy,
    disconnected: AtomicBool,
    inner: Arc<Mutex<Option<Arc<dyn UsbInterfaceHandle>>>>,
}

fn check_usb_write_len(actual_len: usize, expected_len: usize) -> Result<(), LinkError> {
    if actual_len != expected_len {
        tracing::warn!(
            actual_len,
            expected_len,
            "USB bulk OUT short write detected"
        );
        return Err(LinkError::Disconnected(format!(
            "USB short write: wrote {actual_len} of {expected_len} bytes"
        )));
    }
    Ok(())
}

fn map_usb_open_error_kind(kind: nusb::ErrorKind, name: &str, detail: &str) -> LinkError {
    match kind {
        nusb::ErrorKind::PermissionDenied => LinkError::PermissionDenied(format!(
            "permission denied opening USB device {name}: {detail}"
        )),
        nusb::ErrorKind::NotFound => {
            LinkError::NotFound(format!("USB device {name} not found: {detail}"))
        }
        nusb::ErrorKind::Disconnected => {
            LinkError::Disconnected(format!("USB device {name} disconnected: {detail}"))
        }
        nusb::ErrorKind::Busy => {
            LinkError::Transient(format!("USB device {name} busy / already claimed: {detail}"))
        }
        _ => LinkError::Fatal(format!("failed to open USB device {name}: {detail}")),
    }
}

#[must_use]
fn matches_usb_device(
    dev_vendor_id: u16,
    dev_product_id: u16,
    dev_serial: Option<&str>,
    vendor_id: u16,
    product_id: u16,
    serial: Option<&str>,
) -> bool {
    if dev_vendor_id != vendor_id || dev_product_id != product_id {
        return false;
    }
    serial.is_none_or(|expected| dev_serial == Some(expected))
}

/// Registers a platform USB file-descriptor opener used by [`UsbLink::open`] on sandboxed or mobile hosts.
#[cfg(unix)]
pub fn register_usb_fd_opener(opener: UsbFdOpener) {
    drop(USB_FD_OPENER.set(opener));
}

/// Opens a raw `nusb::Device` using the platform USB FD opener (e.g. Android) when registered,
/// falling back to native desktop `nusb` bus enumeration on non-Android targets.
///
/// Returns `(device, close_guard)` where `close_guard`, if present, must be dropped **after**
/// `device` and any claimed `nusb::Interface`.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) async fn open_usb_device(
    vendor_id: u16,
    product_id: u16,
    serial: Option<&str>,
    name: &str,
) -> Result<(Device, Option<Box<dyn std::any::Any + Send + Sync>>), LinkError> {
    #[cfg(unix)]
    if let Some(opener) = USB_FD_OPENER.get().cloned() {
        let serial_owned = serial.map(str::to_owned);
        let handle = tokio::task::spawn_blocking(move || {
            opener(vendor_id, product_id, serial_owned.as_deref())
        })
        .await
        .map_err(|e| LinkError::Fatal(format!("USB FD opener task failed: {e}")))??;

        // INVARIANT: Bind `close_guard` before `Device::from_fd` so that if `from_fd` fails
        // or an early return occurs, LIFO drop order releases `device`/`fd` before `close_guard`.
        let close_guard = handle.close_guard;
        let device = Device::from_fd(handle.fd).await.map_err(|e| {
            LinkError::Fatal(format!("nusb::Device::from_fd failed for {name}: {e}"))
        })?;
        return Ok((device, close_guard));
    }

    #[cfg(not(target_os = "android"))]
    {
        let dev_info = UsbLink::find_device(vendor_id, product_id, serial).await?;
        let device = dev_info.open().await.map_err(|e| {
            tracing::warn!(device = %name, error = %e, "Failed to open USB device");
            map_usb_open_error_kind(e.kind(), name, &e.to_string())
        })?;
        Ok((device, None))
    }

    #[cfg(target_os = "android")]
    {
        let _ = (vendor_id, product_id, serial, name);
        Err(LinkError::Fatal(
            "no USB FD opener registered; call register_usb_fd_opener at startup".into(),
        ))
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
#[async_trait]
impl UsbBackend for NusbBackend {
    async fn open_interface(
        &self,
        vendor_id: u16,
        product_id: u16,
        serial: Option<&str>,
        interface_number: u8,
        name: &str,
    ) -> Result<Arc<dyn UsbInterfaceHandle>, LinkError> {
        let opened = open_usb_device(vendor_id, product_id, serial, name).await?;
        // INVARIANT: Bind `close_guard` before `device` so LIFO drop order releases `device`
        // before `close_guard` if `detach_and_claim_interface` fails.
        let close_guard = opened.1;
        let device = opened.0;

        let interface = device
            .detach_and_claim_interface(interface_number)
            .await
            .map_err(|e| {
                map_usb_open_error_kind(
                    e.kind(),
                    name,
                    &format!("failed to claim interface {interface_number}: {e}"),
                )
            })?;

        Ok(Arc::new(NusbInterfaceHandle {
            in_ep: AsyncMutex::new(None),
            out_ep: AsyncMutex::new(None),
            interface,
            _device: device,
            _close_guard: close_guard,
        }))
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
#[async_trait]
impl UsbInterfaceHandle for NusbInterfaceHandle {
    async fn bulk_in(
        &self,
        endpoint: u8,
        max_len: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, LinkError> {
        let mut guard = self.in_ep.lock().await;
        if guard.as_ref().is_none_or(|(addr, _)| *addr != endpoint) {
            *guard = None;
            let ep = self
                .interface
                .endpoint::<Bulk, In>(endpoint)
                .map_err(|e| LinkError::Fatal(format!("failed to open bulk IN endpoint: {e}")))?;
            *guard = Some((endpoint, ep));
        }
        let (_, ep) = guard
            .as_mut()
            .expect("invariant: bulk IN endpoint initialized above");

        let buf = ep.allocate(max_len);
        ep.submit(buf);

        let Ok(completion) = tokio::time::timeout(timeout, ep.next_complete()).await else {
            // Cancel and reap the timed-out URB while holding the endpoint lock so
            // subsequent reads never hit `ErrorKind::Busy ("endpoint already in use")`.
            ep.cancel_all();
            if tokio::time::timeout(USB_CANCEL_REAP_TIMEOUT, ep.next_complete())
                .await
                .is_err()
            {
                *guard = None;
            }
            return Err(LinkError::Timeout(timeout));
        };
        drop(guard);

        completion
            .status
            .map_err(|e| LinkError::Disconnected(format!("USB read transfer failed: {e}")))?;

        Ok(completion.buffer[..completion.actual_len].to_vec())
    }

    async fn bulk_out(&self, endpoint: u8, data: &[u8]) -> Result<(), LinkError> {
        let mut guard = self.out_ep.lock().await;
        if guard.as_ref().is_none_or(|(addr, _)| *addr != endpoint) {
            *guard = None;
            let ep = self
                .interface
                .endpoint::<Bulk, Out>(endpoint)
                .map_err(|e| LinkError::Fatal(format!("failed to open bulk OUT endpoint: {e}")))?;
            *guard = Some((endpoint, ep));
        }
        let (_, ep) = guard
            .as_mut()
            .expect("invariant: bulk OUT endpoint initialized above");

        let mut buf = ep.allocate(data.len());
        buf.extend_from_slice(data);
        ep.submit(buf);

        let Ok(completion) =
            tokio::time::timeout(DEFAULT_USB_WRITE_TIMEOUT, ep.next_complete()).await
        else {
            tracing::warn!(
                endpoint = format_args!("{endpoint:#04x}"),
                timeout_ms = DEFAULT_USB_WRITE_TIMEOUT.as_millis() as u64,
                "USB bulk OUT write timed out"
            );
            ep.cancel_all();
            if tokio::time::timeout(USB_CANCEL_REAP_TIMEOUT, ep.next_complete())
                .await
                .is_err()
            {
                *guard = None;
            }
            return Err(LinkError::Timeout(DEFAULT_USB_WRITE_TIMEOUT));
        };
        drop(guard);

        completion
            .status
            .map_err(|e| LinkError::Disconnected(format!("USB write transfer failed: {e}")))?;

        check_usb_write_len(completion.actual_len, data.len())
    }
}

#[cfg(unix)]
impl std::fmt::Debug for UsbFdHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsbFdHandle")
            .field("fd", &self.fd)
            .field("has_close_guard", &self.close_guard.is_some())
            .finish()
    }
}

impl UsbLink {
    #[cfg(not(target_os = "android"))]
    #[cfg_attr(coverage_nightly, coverage(off))]
    async fn find_device(
        vendor_id: u16,
        product_id: u16,
        serial: Option<&str>,
    ) -> Result<DeviceInfo, LinkError> {
        let list = nusb::list_devices()
            .await
            .map_err(|e| LinkError::Fatal(format!("failed to enumerate USB devices: {e}")))?;

        for dev in list {
            if matches_usb_device(
                dev.vendor_id(),
                dev.product_id(),
                dev.serial_number(),
                vendor_id,
                product_id,
                serial,
            ) {
                return Ok(dev);
            }
        }

        Err(LinkError::NotFound(format!(
            "USB device {vendor_id:04x}:{product_id:04x} not found"
        )))
    }
    fn lock_inner(&self) -> std::sync::MutexGuard<'_, Option<Arc<dyn UsbInterfaceHandle>>> {
        self.inner.lock().unwrap_or_else(|e| {
            tracing::error!(device = %self.name, "USB link mutex poisoned, recovering");
            e.into_inner()
        })
    }

    /// Opens a bulk USB link to the first device matching `(vendor_id, product_id, serial)`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::NotFound`] if no matching device is attached,
    /// [`LinkError::PermissionDenied`] if OS permissions or interface claiming fails,
    /// or [`LinkError::Fatal`] on USB stack initialization errors.
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub async fn open(
        vendor_id: u16,
        product_id: u16,
        serial: Option<&str>,
        interface_number: u8,
        in_endpoint: u8,
        out_endpoint: u8,
    ) -> Result<Self, LinkError> {
        Self::open_with_backend(
            &NusbBackend,
            vendor_id,
            product_id,
            serial,
            interface_number,
            in_endpoint,
            out_endpoint,
        )
        .await
    }

    async fn open_with_backend(
        backend: &dyn UsbBackend,
        vendor_id: u16,
        product_id: u16,
        serial: Option<&str>,
        interface_number: u8,
        in_endpoint: u8,
        out_endpoint: u8,
    ) -> Result<Self, LinkError> {
        let name = serial.map_or_else(
            || format!("USB:{vendor_id:04x}:{product_id:04x}"),
            |s| format!("USB:{vendor_id:04x}:{product_id:04x}:{s}"),
        );

        let interface = backend
            .open_interface(vendor_id, product_id, serial, interface_number, &name)
            .await?;

        tracing::info!(
            device = %name,
            interface = interface_number,
            in_ep = format_args!("{in_endpoint:#04x}"),
            out_ep = format_args!("{out_endpoint:#04x}"),
            "Opened USB link"
        );

        Ok(Self {
            name,
            in_endpoint,
            out_endpoint,
            policy: ReconnectPolicy::never(),
            disconnected: AtomicBool::new(false),
            inner: Arc::new(Mutex::new(Some(interface))),
        })
    }
}

#[async_trait]
impl DeviceLink for UsbLink {
    fn address_name(&self) -> &str {
        &self.name
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.disconnected.store(true, Ordering::Release);
        *self.lock_inner() = None;
        tracing::debug!(device = %self.name, "Closed USB link");
        Ok(())
    }

    async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
        // USB is fail-fast by design (reconnection policy is for BT/wireless)
        tracing::debug!(device = %self.name, "Rejecting reconnect on fail-fast USB link");
        Err(LinkError::Fatal(
            "USB link does not support auto-reconnection".into(),
        ))
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError> {
        let interface = self
            .lock_inner()
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| LinkError::Disconnected("USB device not connected".into()))?;

        let res = interface.bulk_in(self.in_endpoint, 4096, timeout).await;
        if matches!(res, Err(LinkError::Disconnected(_))) {
            self.disconnected.store(true, Ordering::Release);
        }
        res
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        let interface = self
            .lock_inner()
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| LinkError::Disconnected("USB device not connected".into()))?;

        let res = interface.bulk_out(self.out_endpoint, data).await;
        if matches!(res, Err(LinkError::Disconnected(_))) {
            self.disconnected.store(true, Ordering::Release);
        }
        res
    }

    fn status(&self) -> LinkStatus {
        if !self.disconnected.load(Ordering::Acquire) && self.lock_inner().is_some() {
            LinkStatus::Connected
        } else {
            LinkStatus::Disconnected
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct MockUsbBackend {
        devices: Vec<(u16, u16, Option<String>)>,
        interface: Arc<MockUsbInterface>,
        open_error: Option<LinkError>,
    }

    #[derive(Default)]
    struct MockUsbInterface {
        sent: Mutex<Vec<(u8, Vec<u8>)>>,
        rx_queue: Mutex<VecDeque<Result<Vec<u8>, LinkError>>>,
        out_error: Mutex<Option<LinkError>>,
    }

    #[test]
    fn test_matches_usb_device() {
        assert!(matches_usb_device(
            0x0483,
            0xf123,
            Some("ABC"),
            0x0483,
            0xf123,
            None
        ));
        assert!(matches_usb_device(
            0x0483,
            0xf123,
            Some("ABC"),
            0x0483,
            0xf123,
            Some("ABC")
        ));
        assert!(!matches_usb_device(
            0x0483,
            0xf123,
            Some("ABC"),
            0x0483,
            0xf123,
            Some("XYZ")
        ));
        assert!(!matches_usb_device(
            0x0483,
            0xf123,
            None,
            0x0483,
            0xf123,
            Some("ABC")
        ));
        assert!(!matches_usb_device(
            0x1111, 0xf123, None, 0x0483, 0xf123, None
        ));
        assert!(!matches_usb_device(
            0x0483, 0x2222, None, 0x0483, 0xf123, None
        ));
    }

    #[tokio::test]
    async fn test_usb_link_mock_lifecycle_and_errors() {
        let iface = Arc::new(MockUsbInterface::default());
        iface
            .rx_queue
            .lock()
            .unwrap()
            .push_back(Ok(vec![1, 2, 3, 4]));
        iface
            .rx_queue
            .lock()
            .unwrap()
            .push_back(Err(LinkError::Disconnected("unplugged".into())));

        let backend = MockUsbBackend {
            devices: vec![(0x0483, 0xf123, Some("RC-01".into()))],
            interface: Arc::clone(&iface),
            open_error: None,
        };

        // Missing device -> NotFound
        let Err(err) =
            UsbLink::open_with_backend(&backend, 0x0483, 0xf123, Some("WRONG"), 0, 0x81, 0x01)
                .await
        else {
            panic!("expected NotFound");
        };
        assert!(matches!(err, LinkError::NotFound(_)));

        // Open with serial
        let link =
            UsbLink::open_with_backend(&backend, 0x0483, 0xf123, Some("RC-01"), 0, 0x81, 0x01)
                .await
                .unwrap();
        assert_eq!(link.address_name(), "USB:0483:f123:RC-01");
        assert_eq!(link.status(), LinkStatus::Connected);
        assert_eq!(link.reconnect_policy(), &ReconnectPolicy::never());

        // Send and recv
        link.send(b"hello").await.unwrap();
        assert_eq!(*iface.sent.lock().unwrap(), vec![(0x01, b"hello".to_vec())]);
        assert_eq!(
            link.recv(Duration::from_millis(50)).await.unwrap(),
            vec![1, 2, 3, 4]
        );

        // Recv error and timeout
        assert!(matches!(
            link.recv(Duration::from_millis(50)).await,
            Err(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            link.recv(Duration::from_millis(10)).await,
            Err(LinkError::Timeout(_))
        ));

        // Send error
        *iface.out_error.lock().unwrap() = Some(LinkError::Disconnected("pipe broken".into()));
        assert!(matches!(
            link.send(b"x").await,
            Err(LinkError::Disconnected(_))
        ));

        // Reconnect is fail-fast Fatal
        assert!(matches!(
            link.reconnect(&CancelToken::new()).await,
            Err(LinkError::Fatal(_))
        ));

        // Close transitions to Disconnected and rejects send/recv
        link.close().await.unwrap();
        assert_eq!(link.status(), LinkStatus::Disconnected);
        assert!(matches!(
            link.send(b"x").await,
            Err(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            link.recv(Duration::from_millis(10)).await,
            Err(LinkError::Disconnected(_))
        ));

        // PermissionDenied passthrough from backend
        let denied_backend = MockUsbBackend {
            devices: vec![],
            interface: Arc::clone(&iface),
            open_error: Some(LinkError::PermissionDenied("udev".into())),
        };
        let Err(link_err) =
            UsbLink::open_with_backend(&denied_backend, 0x0483, 0xf123, None, 0, 0x81, 0x01).await
        else {
            panic!("expected PermissionDenied");
        };
        assert!(matches!(link_err, LinkError::PermissionDenied(_)));
    }

    #[test]
    fn usb_link_checks_short_write_and_maps_permission_denied() {
        assert!(check_usb_write_len(16, 16).is_ok());
        assert!(check_usb_write_len(0, 0).is_ok());
        let short_err = check_usb_write_len(4, 16).unwrap_err();
        assert!(
            matches!(short_err, LinkError::Disconnected(_)),
            "short write should return Disconnected, got {short_err:?}"
        );

        #[cfg(not(target_os = "android"))]
        {
            let perm = map_usb_open_error_kind(
                nusb::ErrorKind::PermissionDenied,
                "USB:0483:f123",
                "EACCES",
            );
            assert!(matches!(perm, LinkError::PermissionDenied(_)));

            let not_found =
                map_usb_open_error_kind(nusb::ErrorKind::NotFound, "USB:0483:f123", "ENODEV");
            assert!(matches!(not_found, LinkError::NotFound(_)));

            let fatal = map_usb_open_error_kind(nusb::ErrorKind::Other, "USB:0483:f123", "EIO");
            assert!(matches!(fatal, LinkError::Fatal(_)));

            let disc =
                map_usb_open_error_kind(nusb::ErrorKind::Disconnected, "USB:0483:f123", "ENODEV");
            assert!(matches!(disc, LinkError::Disconnected(_)));

            let busy = map_usb_open_error_kind(nusb::ErrorKind::Busy, "USB:0483:f123", "EBUSY");
            assert!(matches!(busy, LinkError::Transient(_)));
        }
    }

    #[tokio::test]
    async fn usb_link_updates_status_to_disconnected_on_transfer_disconnect() {
        let iface = Arc::new(MockUsbInterface::default());
        iface
            .rx_queue
            .lock()
            .unwrap()
            .push_back(Err(LinkError::Disconnected("unplugged".into())));
        let backend = MockUsbBackend {
            devices: vec![(0x0483, 0xf123, None)],
            interface: Arc::clone(&iface),
            open_error: None,
        };
        let link = UsbLink::open_with_backend(&backend, 0x0483, 0xf123, None, 0, 0x81, 0x01)
            .await
            .unwrap();
        assert_eq!(link.status(), LinkStatus::Connected);

        assert!(matches!(
            link.recv(Duration::from_millis(20)).await,
            Err(LinkError::Disconnected(_))
        ));
        assert_eq!(
            link.status(),
            LinkStatus::Disconnected,
            "UsbLink::status() must reflect Disconnected after a disconnect transfer error"
        );
    }

    #[async_trait]
    impl UsbBackend for MockUsbBackend {
        async fn open_interface(
            &self,
            vendor_id: u16,
            product_id: u16,
            serial: Option<&str>,
            _interface_number: u8,
            _name: &str,
        ) -> Result<Arc<dyn UsbInterfaceHandle>, LinkError> {
            if let Some(err) = &self.open_error {
                return Err(err.clone());
            }
            let found = self.devices.iter().any(|(vid, pid, ser)| {
                matches_usb_device(*vid, *pid, ser.as_deref(), vendor_id, product_id, serial)
            });
            if !found {
                return Err(LinkError::NotFound(format!(
                    "USB device {vendor_id:04x}:{product_id:04x} not found"
                )));
            }
            let cloned = Arc::clone(&self.interface);
            let iface: Arc<dyn UsbInterfaceHandle> = cloned;
            Ok(iface)
        }
    }

    #[async_trait]
    impl UsbInterfaceHandle for MockUsbInterface {
        async fn bulk_in(
            &self,
            _endpoint: u8,
            max_len: usize,
            timeout: Duration,
        ) -> Result<Vec<u8>, LinkError> {
            let Some(next) = self.rx_queue.lock().unwrap().pop_front() else {
                return Err(LinkError::Timeout(timeout));
            };
            next.map(|mut data| {
                data.truncate(max_len);
                data
            })
        }

        async fn bulk_out(&self, endpoint: u8, data: &[u8]) -> Result<(), LinkError> {
            let err = self.out_error.lock().unwrap().clone();
            if let Some(err) = err {
                return Err(err);
            }
            self.sent.lock().unwrap().push((endpoint, data.to_vec()));
            Ok(())
        }
    }
}
