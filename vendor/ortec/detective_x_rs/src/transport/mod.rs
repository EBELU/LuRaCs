//! Object-safe async transport traits, hardware variant routing, and HTTP config types.
//!
//! Two wire engines are abstracted here so higher protocol layers and unit tests work
//! identically against real hardware (`nusb` / `reqwest`) and in-memory mocks:
//! - [`UsbTransport`] for the 7 ORTEC `VID 0x0A2D` USB Detective-family PIDs, distinguishing
//!   Detective-X USB framing (`PID 0x003F`, `dev_seg = 1` prefix + HS 4-byte LE header + ZLP
//!   drain) from legacy Detective USB framing (`PID 0x0010`, `0x001A`, `0x0022`, `0x0023`,
//!   `0x0031`, `0x003E`, 0-byte TX prefix).
//! - [`HttpTransport`] for network-connected `Detective-X` instruments exposing the
//!   `/remote/v1/...` HTTP/JSON REST API.

#[cfg(feature = "http")]
pub mod http;
pub mod mock;
#[cfg(feature = "usb")]
pub mod usb;

use std::fmt;
use std::pin::Pin;
use std::time::Duration;

use crate::error::Result;
use crate::types::RetryPolicy;

#[cfg(feature = "http")]
pub use http::ReqwestHttpTransport;
pub use mock::{
    COOLER_STATUS_LEN, HPRDS_RESPONSE_LEN, MockHttpDoseChannel, MockHttpTransport,
    MockUsbTransport, PHA_TOTAL_CHANNELS, PHA_VIEW_CHANNELS, RecordedHttpRequest,
    RecordedUsbExchange, UsbExchangeKind, VMON3_RESPONSE_LEN, default_cooler_status_bytes,
    default_hprds_bytes, default_vmon3_bytes,
};
#[cfg(feature = "usb")]
pub use usb::{DEFAULT_USB_TIMEOUT, NusbTransport};

/// Device-segment TX prefix byte (`0x01`) prepended by Detective-X USB framing (`PID 0x003F`).
pub const DEV_SEG_DETECTIVE_X: u8 = 0x01;

/// ORTEC USB Vendor ID (`0x0A2D`).
pub const VID_ORTEC: u16 = 0x0A2D;

/// USB Product ID for the original ORTEC `Detective` (`0x0010`, legacy framing, Full-Speed data).
pub const PID_DETECTIVE: u16 = 0x0010;

/// USB Product ID for the ORTEC `MicroDetective` (`0x001A`, legacy framing, High-Speed data).
pub const PID_MICRO_DETECTIVE: u16 = 0x001A;

/// USB Product ID for the ORTEC `Detective-200` (`0x0022`, legacy framing, High-Speed data).
pub const PID_DETECTIVE_200: u16 = 0x0022;

/// USB Product ID for the ORTEC `LDM` (`0x0023`, legacy framing, High-Speed data).
pub const PID_LDM: u16 = 0x0023;

/// USB Product ID for the ORTEC `IDM-200` (`0x0031`, legacy framing, High-Speed data).
pub const PID_IDM_200: u16 = 0x0031;

/// USB Product ID for the ORTEC `Detective-X Board` (`0x003E`, legacy framing, High-Speed data).
pub const PID_DETECTIVE_X_BOARD: u16 = 0x003E;

/// USB Product ID for the ORTEC `Detective-X` (`0x003F`, `dev_seg = 1` prefix + HS 4-byte header).
pub const PID_DETECTIVE_X: u16 = 0x003F;

/// Default TCP port for the network HTTP/JSON `Detective-X` `/remote/v1/...` REST API (`80`).
pub const DEFAULT_HTTP_PORT: u16 = 80;

/// Heap-allocated, `Send` boxed future used to keep transport traits dyn-compatible.
pub type BoxFuture<'fut, T> = Pin<Box<dyn Future<Output = T> + Send + 'fut>>;

/// Hardware variant of a USB Detective-family instrument identified by its USB Product ID.
///
/// Per-PID USB framing and data-pipe routing rules:
/// - Only [`Self::DetectiveX`] (`PID 0x003F`) uses Detective-X USB framing (`dev_seg = 1` prefix,
///   HS 4-byte LE payload-length header, and trailing ZLP drain).
/// - All other 6 variants use legacy Detective USB framing (0-byte TX prefix, no 4-byte HS header).
/// - Only [`Self::Detective`] (`PID 0x0010`) uses Full-Speed `QueryData(0x00BB)`; the remaining
///   6 variants use High-Speed bulk pipes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum DetectiveUsbVariant {
    /// Original ORTEC `Detective` (`PID 0x0010`).
    Detective,
    /// ORTEC `Detective-200` (`PID 0x0022`).
    Detective200,
    /// ORTEC `Detective-X` (`PID 0x003F`).
    DetectiveX,
    /// ORTEC `Detective-X Board` (`PID 0x003E`).
    DetectiveXBoard,
    /// ORTEC `IDM-200` (`PID 0x0031`).
    Idm200,
    /// ORTEC `LDM` (`PID 0x0023`).
    Ldm,
    /// ORTEC `MicroDetective` (`PID 0x001A`).
    MicroDetective,
}

impl DetectiveUsbVariant {
    /// All 7 supported USB Detective-family hardware variants.
    pub const ALL: [Self; 7] = [
        Self::Detective,
        Self::MicroDetective,
        Self::Detective200,
        Self::Ldm,
        Self::Idm200,
        Self::DetectiveXBoard,
        Self::DetectiveX,
    ];

    /// Resolves a USB Product ID into a [`DetectiveUsbVariant`], returning `None` if unknown.
    #[must_use]
    pub const fn from_pid(pid: u16) -> Option<Self> {
        match pid {
            PID_DETECTIVE => Some(Self::Detective),
            PID_MICRO_DETECTIVE => Some(Self::MicroDetective),
            PID_DETECTIVE_200 => Some(Self::Detective200),
            PID_LDM => Some(Self::Ldm),
            PID_IDM_200 => Some(Self::Idm200),
            PID_DETECTIVE_X_BOARD => Some(Self::DetectiveXBoard),
            PID_DETECTIVE_X => Some(Self::DetectiveX),
            _ => None,
        }
    }

    /// Returns the canonical human-readable model name for this variant.
    #[must_use]
    pub const fn model_name(self) -> &'static str {
        match self {
            Self::Detective => "Detective",
            Self::MicroDetective => "MicroDetective",
            Self::Detective200 => "Detective-200",
            Self::Ldm => "LDM",
            Self::Idm200 => "IDM-200",
            Self::DetectiveXBoard => "Detective-X Board",
            Self::DetectiveX => "Detective-X",
        }
    }

    /// Returns the USB Product ID corresponding to this variant.
    #[must_use]
    pub const fn pid(self) -> u16 {
        match self {
            Self::Detective => PID_DETECTIVE,
            Self::MicroDetective => PID_MICRO_DETECTIVE,
            Self::Detective200 => PID_DETECTIVE_200,
            Self::Ldm => PID_LDM,
            Self::Idm200 => PID_IDM_200,
            Self::DetectiveXBoard => PID_DETECTIVE_X_BOARD,
            Self::DetectiveX => PID_DETECTIVE_X,
        }
    }

    /// Returns `true` if this variant uses Detective-X USB framing (`PID 0x003F` only).
    ///
    /// Detective-X framing prepends the 1-byte `dev_seg = 0x01` prefix on FS/HS OUT transfers,
    /// reads a 4-byte little-endian payload length header on HS IN transfers followed by a
    /// trailing ZLP drain, and supports PHA View 1 (`+0x4000`).
    #[must_use]
    pub const fn uses_detective_x_framing(self) -> bool {
        matches!(self, Self::DetectiveX)
    }

    /// Returns `true` if this variant prepends the 1-byte `dev_seg = 0x01` TX prefix
    /// (identical to [`Self::uses_detective_x_framing`]).
    #[must_use]
    pub const fn uses_dev_seg_prefix(self) -> bool {
        self.uses_detective_x_framing()
    }

    /// Returns `true` if this variant reads spectrum/list data over High-Speed bulk pipes
    /// (`m_bHighSpeedGetData == 1`).
    ///
    /// Returns `false` only for the original [`Self::Detective`] (`PID 0x0010`), which uses
    /// Full-Speed `QueryData(0x00BB)`.
    #[must_use]
    pub const fn uses_high_speed_get_data(self) -> bool {
        !matches!(self, Self::Detective)
    }
}

/// Metadata returned when enumerating connected USB Detective-family devices.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct UsbDeviceInfo {
    /// USB Product ID.
    pub product_id: u16,
    /// USB product string descriptor, if present.
    pub product_string: Option<String>,
    /// USB serial-number string descriptor, if present.
    pub serial_number: Option<String>,
    /// Identified hardware variant.
    pub variant: DetectiveUsbVariant,
    /// USB Vendor ID (`0x0A2D` for ORTEC).
    pub vendor_id: u16,
}

/// HTTP request method used by the `Detective-X` `/remote/v1/...` REST API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum HttpMethod {
    /// HTTP `GET` (read-only telemetry, calibration, spectrum, and dose/count-rate queries).
    Get,
    /// HTTP `PUT` (non-idempotent acquisition start, stop, and clear commands).
    Put,
}

impl HttpMethod {
    /// Returns the uppercase HTTP method token (`"GET"` or `"PUT"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Put => "PUT",
        }
    }
}

/// Raw HTTP response returned by an [`HttpTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HttpResponse {
    /// Raw response body bytes.
    pub body: Vec<u8>,
    /// HTTP status code (for example, `200`, `404`, `409`, `423`).
    pub status: u16,
}

impl HttpResponse {
    /// Returns `true` when [`Self::status`] is in the `200..=299` success range.
    #[must_use]
    pub const fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }
}

/// Connection, timeout, TLS, authentication, and retry configuration for HTTP `Detective-X` links.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HttpConfig {
    /// Opt-in flag to accept self-signed or invalid TLS certificates on LAN HTTPS deployments
    /// (defaults to `false`).
    pub accept_invalid_certs: bool,
    /// Optional HTTP `Authorization: Bearer <token>` credential (defaults to `None`; stock
    /// `Detective-X` units require no authentication).
    pub bearer_token: Option<String>,
    /// Maximum automatic retry attempts for [`RetryPolicy::Idempotent`] requests on transient
    /// errors (`429`, `502..=504`, timeout, or connect error; defaults to `1`).
    pub max_retries: usize,
    /// Per-request HTTP timeout (defaults to 5 seconds).
    pub timeout: Duration,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            max_retries: 1,
            accept_invalid_certs: false,
            bearer_token: None,
        }
    }
}

impl fmt::Debug for HttpConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpConfig")
            .field("timeout", &self.timeout)
            .field("max_retries", &self.max_retries)
            .field("accept_invalid_certs", &self.accept_invalid_certs)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Object-safe async transport for USB `Detective-X` and legacy `Detective`-family spectrometers.
pub trait UsbTransport: Send + Sync {
    /// Executes a Full-Speed command dialog on Pipe 1 OUT / Pipe 0 IN and returns the
    /// response payload of `expected_rx_len` bytes.
    ///
    /// Implementations apply variant-specific framing:
    /// - **`Detective-X` (`PID 0x003F`)**: prepends `dev_seg = 0x01` and appends a `0x00` pad byte
    ///   (`tx.len() + 2` bytes, with an extra `0x00` if `(tx.len() + 2) % 64 == 0`).
    /// - **Legacy `Detective`-family (all other PIDs)**: sends `tx` without a `dev_seg` prefix and
    ///   appends one `0x00` pad byte when `tx.len() % 64 == 0`.
    fn fs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        expected_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>>;

    /// Executes a High-Speed data dialog on Pipe 3 OUT / Pipe 2 IN, returning up to
    /// `max_rx_len` payload bytes.
    ///
    /// Implementations apply variant-specific framing:
    /// - **`Detective-X` (`PID 0x003F`)**: prepends `dev_seg = 0x01` (`9` B OUT), reads the
    ///   4-byte little-endian payload-length header on Pipe 2, reads the exact payload bytes,
    ///   and performs a 1-byte ZLP drain when `bytes_read > 0 && bytes_read % hs_mps == 0`.
    /// - **Legacy High-Speed `Detective`-family**: writes the 8-byte request on Pipe 3 and reads
    ///   `max_rx_len + 1` bytes on Pipe 2 to consume any trailing ZLP.
    fn hs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>>;

    /// Reads up to `max_rx_len` raw bytes directly from Full-Speed Bulk IN (Pipe 0).
    ///
    /// Used by the `CheckForUSB` link-synchronization probe and stale-buffer drain reads.
    fn raw_fs_read(&mut self, max_rx_len: usize) -> BoxFuture<'_, Result<Vec<u8>>>;

    /// Writes raw bytes directly to Full-Speed Bulk OUT (Pipe 1) without dialog framing.
    ///
    /// Used by the `CheckForUSB` link-synchronization probe (`5` B on `Detective-X`,
    /// `10` B on legacy `Detective`-family variants).
    fn raw_fs_write<'fut>(&'fut mut self, tx: &'fut [u8]) -> BoxFuture<'fut, Result<()>>;

    /// Returns the USB serial-number string descriptor, if available.
    fn serial_number(&self) -> Option<&str>;

    /// Returns the hardware variant of the connected USB spectrometer.
    fn variant(&self) -> DetectiveUsbVariant;
}

impl<T: UsbTransport + ?Sized> UsbTransport for Box<T> {
    fn fs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        expected_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        (**self).fs_dialog(tx, expected_rx_len)
    }

    fn hs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        (**self).hs_dialog(tx, max_rx_len)
    }

    fn raw_fs_read(&mut self, max_rx_len: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
        (**self).raw_fs_read(max_rx_len)
    }

    fn raw_fs_write<'fut>(&'fut mut self, tx: &'fut [u8]) -> BoxFuture<'fut, Result<()>> {
        (**self).raw_fs_write(tx)
    }

    fn serial_number(&self) -> Option<&str> {
        (**self).serial_number()
    }

    fn variant(&self) -> DetectiveUsbVariant {
        (**self).variant()
    }
}

/// Object-safe async transport for network-connected `Detective-X` HTTP/JSON REST endpoints.
pub trait HttpTransport: Send + Sync {
    /// Returns the normalized base URL (for example, `"http://192.168.1.50"`).
    fn base_url(&self) -> &str;

    /// Executes an HTTP `method` request against `path` (relative to [`Self::base_url`])
    /// under the specified [`RetryPolicy`].
    ///
    /// Implementations may retry transient failures only when `retry` is
    /// [`RetryPolicy::Idempotent`].
    fn request<'fut>(
        &'fut self,
        method: HttpMethod,
        path: &'fut str,
        retry: RetryPolicy,
    ) -> BoxFuture<'fut, Result<HttpResponse>>;
}

impl<T: HttpTransport + ?Sized> HttpTransport for Box<T> {
    fn base_url(&self) -> &str {
        (**self).base_url()
    }

    fn request<'fut>(
        &'fut self,
        method: HttpMethod,
        path: &'fut str,
        retry: RetryPolicy,
    ) -> BoxFuture<'fut, Result<HttpResponse>> {
        (**self).request(method, path, retry)
    }
}

/// Frames a Full-Speed Bulk OUT command buffer according to Detective-family USB framing rules.
///
/// - **`Detective-X` (`PID 0x003F`)**: prepends [`DEV_SEG_DETECTIVE_X`] (`0x01`) and appends a
///   `0x00` pad byte (`tx.len() + 2` bytes). If `tx.len() + 2` lands on a 64-byte USB packet
///   boundary (for example `tx.len() == 62`), appends one extra `0x00` byte so the transfer never
///   ends on a 64-byte multiple without a short packet.
/// - **Legacy `Detective`-family (all other 6 PIDs)**: 0-byte prefix; appends a single `0x00` pad
///   byte iff `!tx.is_empty() && (tx.len() & 0x3F) == 0`.
#[must_use]
pub fn frame_fs_dialog_tx(variant: DetectiveUsbVariant, tx: &[u8]) -> Vec<u8> {
    if variant.uses_detective_x_framing() {
        let base_len = tx.len().saturating_add(2);
        let extra_pad = usize::from(base_len.trailing_zeros() >= 6);
        let mut out = Vec::with_capacity(base_len.saturating_add(extra_pad));
        out.push(DEV_SEG_DETECTIVE_X);
        out.extend_from_slice(tx);
        out.push(0x00);
        if extra_pad != 0 {
            out.push(0x00);
        }
        out
    } else if !tx.is_empty() && tx.len().trailing_zeros() >= 6 {
        let mut out = Vec::with_capacity(tx.len().saturating_add(1));
        out.extend_from_slice(tx);
        out.push(0x00);
        out
    } else {
        tx.to_vec()
    }
}

/// Frames a High-Speed Bulk OUT request buffer (`[start_le32, count_le32]`).
///
/// - **`Detective-X` (`PID 0x003F`)**: prepends [`DEV_SEG_DETECTIVE_X`] (`0x01`) -> exact
///   `tx.len() + 1` bytes (`9` bytes for an 8-byte HS header).
/// - **Legacy `Detective`-family**: sends `tx` verbatim (`8` bytes).
#[must_use]
pub fn frame_hs_dialog_tx(variant: DetectiveUsbVariant, tx: &[u8]) -> Vec<u8> {
    if variant.uses_detective_x_framing() {
        let mut out = Vec::with_capacity(tx.len().saturating_add(1));
        out.push(DEV_SEG_DETECTIVE_X);
        out.extend_from_slice(tx);
        out
    } else {
        tx.to_vec()
    }
}

/// Returns `true` when a Detective-X High-Speed Bulk IN read must perform a 1-byte dummy
/// read on HS Pipe 2 to drain a trailing hardware Zero-Length Packet (ZLP).
#[must_use]
pub const fn needs_hs_zlp_drain(actual_rx: usize, hs_max_packet_size: usize) -> bool {
    actual_rx > 0
        && hs_max_packet_size > 0
        && matches!(actual_rx.checked_rem(hs_max_packet_size), Some(0))
}

/// Normalizes a user-supplied HTTP/HTTPS host or URL into a canonical base URL without
/// trailing slashes.
///
/// Bare hostnames or `IP[:port]` addresses (such as `"192.168.1.50"` or
/// `"192.168.1.50:8080/"`) are prefixed with `"http://"`. Existing `"http://"` or
/// `"https://"` schemes are normalized to lowercase while preserving host, port, and
/// optional base path. Returns an empty string if `address` is empty after trimming.
#[must_use]
pub fn normalize_base_url(address: &str) -> String {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("http://") {
        ("http://", trimmed.get(7..).unwrap_or(""))
    } else if lower.starts_with("https://") {
        ("https://", trimmed.get(8..).unwrap_or(""))
    } else {
        ("http://", trimmed)
    };
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() {
        return String::new();
    }
    format!("{scheme}{rest}")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyUsb {
        last_raw: Vec<u8>,
        serial: Option<String>,
        variant: DetectiveUsbVariant,
    }

    impl UsbTransport for DummyUsb {
        fn fs_dialog<'fut>(
            &'fut mut self,
            tx: &'fut [u8],
            expected_rx_len: usize,
        ) -> BoxFuture<'fut, Result<Vec<u8>>> {
            let mut reply = tx.to_vec();
            reply.resize(expected_rx_len, 0);
            Box::pin(async move { Ok(reply) })
        }

        fn hs_dialog<'fut>(
            &'fut mut self,
            tx: &'fut [u8],
            max_rx_len: usize,
        ) -> BoxFuture<'fut, Result<Vec<u8>>> {
            let mut reply = tx.to_vec();
            reply.truncate(max_rx_len);
            Box::pin(async move { Ok(reply) })
        }

        fn raw_fs_read(&mut self, max_rx_len: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
            let mut reply = self.last_raw.clone();
            reply.truncate(max_rx_len);
            Box::pin(async move { Ok(reply) })
        }

        fn raw_fs_write<'fut>(&'fut mut self, tx: &'fut [u8]) -> BoxFuture<'fut, Result<()>> {
            self.last_raw = tx.to_vec();
            Box::pin(async move { Ok(()) })
        }

        fn serial_number(&self) -> Option<&str> {
            self.serial.as_deref()
        }

        fn variant(&self) -> DetectiveUsbVariant {
            self.variant
        }
    }

    struct DummyHttp {
        base_url: String,
    }

    impl HttpTransport for DummyHttp {
        fn base_url(&self) -> &str {
            &self.base_url
        }

        fn request<'fut>(
            &'fut self,
            method: HttpMethod,
            path: &'fut str,
            _retry: RetryPolicy,
        ) -> BoxFuture<'fut, Result<HttpResponse>> {
            let body = format!("{} {path}", method.as_str()).into_bytes();
            Box::pin(async move { Ok(HttpResponse { status: 200, body }) })
        }
    }

    #[test]
    fn usb_variant_pid_and_framing_routing_rules_are_exact() {
        assert_eq!(VID_ORTEC, 0x0A2D);
        assert_eq!(DEFAULT_HTTP_PORT, 80);

        let expected = [
            (
                PID_DETECTIVE,
                DetectiveUsbVariant::Detective,
                "Detective",
                false,
                false,
            ),
            (
                PID_MICRO_DETECTIVE,
                DetectiveUsbVariant::MicroDetective,
                "MicroDetective",
                false,
                true,
            ),
            (
                PID_DETECTIVE_200,
                DetectiveUsbVariant::Detective200,
                "Detective-200",
                false,
                true,
            ),
            (PID_LDM, DetectiveUsbVariant::Ldm, "LDM", false, true),
            (
                PID_IDM_200,
                DetectiveUsbVariant::Idm200,
                "IDM-200",
                false,
                true,
            ),
            (
                PID_DETECTIVE_X_BOARD,
                DetectiveUsbVariant::DetectiveXBoard,
                "Detective-X Board",
                false,
                true,
            ),
            (
                PID_DETECTIVE_X,
                DetectiveUsbVariant::DetectiveX,
                "Detective-X",
                true,
                true,
            ),
        ];

        assert_eq!(DetectiveUsbVariant::ALL.len(), expected.len());
        for (pid, variant, model, is_dx, hs_data) in expected {
            assert_eq!(DetectiveUsbVariant::from_pid(pid), Some(variant));
            assert_eq!(variant.pid(), pid);
            assert_eq!(variant.model_name(), model);
            assert_eq!(variant.uses_detective_x_framing(), is_dx);
            assert_eq!(variant.uses_dev_seg_prefix(), is_dx);
            assert_eq!(variant.uses_high_speed_get_data(), hs_data);
        }

        // Unknown PIDs return None.
        assert_eq!(DetectiveUsbVariant::from_pid(0x0000), None);
        assert_eq!(DetectiveUsbVariant::from_pid(0x000F), None);
    }

    #[test]
    fn usb_device_info_and_hs_zlp_drain_work() {
        let info = UsbDeviceInfo {
            variant: DetectiveUsbVariant::DetectiveX,
            vendor_id: VID_ORTEC,
            product_id: PID_DETECTIVE_X,
            serial_number: Some("DX-0001".to_owned()),
            product_string: Some("Detective-X".to_owned()),
        };
        assert_eq!(info.variant, DetectiveUsbVariant::DetectiveX);
        assert_eq!(info.vendor_id, VID_ORTEC);
        assert_eq!(info.product_id, PID_DETECTIVE_X);

        assert!(!needs_hs_zlp_drain(0, 512));
        assert!(needs_hs_zlp_drain(512, 512));
        assert!(!needs_hs_zlp_drain(513, 512));
        assert!(!needs_hs_zlp_drain(512, 0));
    }

    #[test]
    fn normalize_base_url_handles_bare_hosts_schemes_and_trailing_slashes() {
        assert_eq!(normalize_base_url("192.168.1.50"), "http://192.168.1.50");
        assert_eq!(
            normalize_base_url("192.168.1.50:8080/"),
            "http://192.168.1.50:8080"
        );
        assert_eq!(
            normalize_base_url("http://192.168.1.50///"),
            "http://192.168.1.50"
        );
        assert_eq!(normalize_base_url("HTTP://10.0.0.1/"), "http://10.0.0.1");
        assert_eq!(
            normalize_base_url("  HTTPS://detective.local:8443/ "),
            "https://detective.local:8443"
        );
        assert_eq!(normalize_base_url("http://"), "");
        assert_eq!(normalize_base_url("https:///"), "");
        assert_eq!(normalize_base_url("   "), "");
    }

    #[test]
    fn http_config_defaults_and_debug_redacts_bearer_token() {
        let cfg = HttpConfig::default();
        assert_eq!(cfg.timeout, Duration::from_secs(5));
        assert_eq!(cfg.max_retries, 1);
        assert!(!cfg.accept_invalid_certs);
        assert_eq!(cfg.bearer_token, None);

        let with_secret = HttpConfig {
            bearer_token: Some("super-secret-token".to_owned()),
            ..HttpConfig::default()
        };
        let debug_str = format!("{with_secret:?}");
        assert!(!debug_str.contains("super-secret-token"));
        assert!(debug_str.contains("[REDACTED]"));

        assert_eq!(HttpMethod::Get.as_str(), "GET");
        assert_eq!(HttpMethod::Put.as_str(), "PUT");
        assert!(
            HttpResponse {
                status: 200,
                body: Vec::new(),
            }
            .is_success()
        );
        assert!(
            !HttpResponse {
                status: 409,
                body: Vec::new(),
            }
            .is_success()
        );
    }

    #[tokio::test]
    async fn transport_traits_are_object_safe_and_box_forwards_calls() {
        let mut usb: Box<dyn UsbTransport> = Box::new(DummyUsb {
            variant: DetectiveUsbVariant::DetectiveX,
            serial: Some("DX-001".to_owned()),
            last_raw: Vec::new(),
        });
        assert_eq!(usb.variant(), DetectiveUsbVariant::DetectiveX);
        assert_eq!(usb.serial_number(), Some("DX-001"));

        let fs_reply = usb.fs_dialog(&[0x83, 0x00, 0x06, 0x00], 6).await.unwrap();
        assert_eq!(fs_reply, vec![0x83, 0x00, 0x06, 0x00, 0x00, 0x00]);

        let hs_reply = usb.hs_dialog(&[0; 8], 4).await.unwrap();
        assert_eq!(hs_reply, vec![0; 4]);

        usb.raw_fs_write(&[0x01, 0x9E, 0x00, 0xFF, 0x00])
            .await
            .unwrap();
        let raw_rx = usb.raw_fs_read(16).await.unwrap();
        assert_eq!(raw_rx, vec![0x01, 0x9E, 0x00, 0xFF, 0x00]);

        let http: Box<dyn HttpTransport> = Box::new(DummyHttp {
            base_url: "http://192.168.1.50".to_owned(),
        });
        assert_eq!(http.base_url(), "http://192.168.1.50");
        let resp = http
            .request(
                HttpMethod::Get,
                "/remote/v1/instrumentStatus",
                RetryPolicy::Idempotent,
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"GET /remote/v1/instrumentStatus");
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_transport_metadata_types() {
        let usb_info = UsbDeviceInfo {
            variant: DetectiveUsbVariant::DetectiveXBoard,
            vendor_id: VID_ORTEC,
            product_id: PID_DETECTIVE_X_BOARD,
            serial_number: Some("DXB-007".to_owned()),
            product_string: Some("Detective-X Board".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<UsbDeviceInfo>(&serde_json::to_string(&usb_info).unwrap())
                .unwrap(),
            usb_info
        );

        let method = HttpMethod::Put;
        assert_eq!(
            serde_json::from_str::<HttpMethod>(&serde_json::to_string(&method).unwrap()).unwrap(),
            method
        );

        let resp = HttpResponse {
            status: 200,
            body: b"{}".to_vec(),
        };
        assert_eq!(
            serde_json::from_str::<HttpResponse>(&serde_json::to_string(&resp).unwrap()).unwrap(),
            resp
        );

        let cfg = HttpConfig {
            timeout: Duration::from_secs(10),
            max_retries: 2,
            accept_invalid_certs: true,
            bearer_token: Some("tok".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<HttpConfig>(&serde_json::to_string(&cfg).unwrap()).unwrap(),
            cfg
        );
    }
}
