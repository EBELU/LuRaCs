//! Hardware transport abstraction ([`DeviceLink`]) and reconnection policy engine.
//!
//! Decouples protocol drivers from physical I/O over USB ([`UsbLink`]), BLE ([`BleLink`]),
//! HTTP ([`HttpLink`]), TCP ([`TcpLink`]), and in-memory test harnesses ([`MockLink`]).

pub mod ble;
#[cfg(target_os = "linux")]
mod ble_linux_att;
pub mod http;
pub mod mock;
pub mod policy;
pub mod tcp;
pub mod usb;

use async_trait::async_trait;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

use crate::runner::CancelToken;

pub use ble::BleLink;
#[allow(unused_imports)]
pub use http::{HttpLink, normalize_base_url};
pub use mock::MockLink;
#[allow(unused_imports)]
pub use policy::{BackoffStrategy, ReconnectLimit, ReconnectPolicy};
#[allow(unused_imports)]
pub use tcp::TcpLink;
pub use usb::UsbLink;

/// Unified asynchronous interface for physical and mock communication links.
#[async_trait]
pub trait DeviceLink: Send + Sync {
    /// Returns a human-readable descriptor of the link (e.g. `"USB:0483:f123:12345"`, `"BLE:RadiaCode-102"`).
    fn address_name(&self) -> &str;

    /// Closes the link and releases underlying OS or hardware resources.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if transport teardown fails.
    async fn close(&self) -> Result<(), LinkError>;

    /// Attempts to re-establish the link according to [`Self::reconnect_policy`], observing `cancel`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if reconnection is cancelled, unsupported, hits a fatal error,
    /// or exhausts the configured policy limits.
    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError>;

    /// Returns the reconnection policy associated with this transport.
    fn reconnect_policy(&self) -> &ReconnectPolicy;

    /// Receives raw bytes from the device, failing with [`LinkError::Timeout`] if `timeout` elapses.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Timeout`] when no bytes arrive within `timeout`, or
    /// [`LinkError::Disconnected`]/[`LinkError::Fatal`] on transport failure.
    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError>;

    /// Sends raw bytes to the device.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if the link is closed, times out, or fails to transmit all bytes.
    async fn send(&self, data: &[u8]) -> Result<(), LinkError>;

    /// Returns the current connection status of the link.
    fn status(&self) -> LinkStatus;

    /// Performs a half-duplex send-then-receive transaction with the given read `timeout`.
    ///
    /// # Errors
    ///
    /// Propagates any [`LinkError`] returned by [`Self::send`] or [`Self::recv`].
    async fn transaction(&self, request: &[u8], timeout: Duration) -> Result<Vec<u8>, LinkError> {
        self.send(request).await?;
        self.recv(timeout).await
    }
}

/// Errors occurring at the transport / link layer.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum LinkError {
    /// Read or write operation exceeded its deadline.
    #[error("timeout waiting for response after {0:?}")]
    Timeout(Duration),

    /// Temporary transport error that may succeed on retry.
    #[error("transient transport I/O error: {0}")]
    Transient(String),

    /// Underlying connection was closed or dropped by the peer/OS.
    #[error("connection lost / disconnected: {0}")]
    Disconnected(String),

    /// Target device or GATT characteristic could not be located.
    #[error("device not found on bus: {0}")]
    NotFound(String),

    /// OS denied access to the USB device or Bluetooth adapter.
    #[error("permission denied accessing device: {0}")]
    PermissionDenied(String),

    /// Unrecoverable transport or configuration error.
    #[error("fatal unrecoverable transport failure: {0}")]
    Fatal(String),
}

/// Current lifecycle status of a [`DeviceLink`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkStatus {
    /// Actively connected and ready for I/O.
    Connected,
    /// Establishing the initial connection.
    Connecting,
    /// Actively attempting reconnection after a link drop.
    Reconnecting {
        /// Zero-based index of the current reconnection attempt.
        attempt: u32,
        /// Backoff delay before the next attempt.
        next_retry: Duration,
    },
    /// Link has been cleanly closed or disconnected.
    Disconnected,
    /// Link terminated due to an unrecoverable failure.
    Failed(String),
}

#[async_trait]
impl<T: DeviceLink + ?Sized> DeviceLink for Arc<T> {
    fn address_name(&self) -> &str {
        (**self).address_name()
    }

    async fn close(&self) -> Result<(), LinkError> {
        (**self).close().await
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        (**self).reconnect(cancel).await
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        (**self).reconnect_policy()
    }

    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError> {
        (**self).recv(timeout).await
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        (**self).send(data).await
    }

    fn status(&self) -> LinkStatus {
        (**self).status()
    }

    async fn transaction(&self, request: &[u8], timeout: Duration) -> Result<Vec<u8>, LinkError> {
        (**self).transaction(request, timeout).await
    }
}

impl LinkError {
    /// True if an automatic reconnect or retry can potentially resolve the problem.
    #[must_use]
    pub const fn is_recoverable(&self) -> bool {
        matches!(
            self,
            Self::Timeout(_) | Self::Transient(_) | Self::Disconnected(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct DummyTransactionLink {
        policy: ReconnectPolicy,
        sent: Mutex<Vec<Vec<u8>>>,
    }

    #[tokio::test]
    async fn test_default_transaction_and_link_error_recoverable() {
        let link = DummyTransactionLink {
            policy: ReconnectPolicy::never(),
            sent: Mutex::new(Vec::new()),
        };
        let resp = link
            .transaction(b"ping", Duration::from_millis(10))
            .await
            .unwrap();
        assert_eq!(resp, b"pong");
        assert_eq!(*link.sent.lock().unwrap(), vec![b"ping".to_vec()]);
        assert!(LinkError::Timeout(Duration::from_millis(1)).is_recoverable());
        assert!(LinkError::Transient("x".into()).is_recoverable());
        assert!(LinkError::Disconnected("x".into()).is_recoverable());
        assert!(!LinkError::NotFound("x".into()).is_recoverable());
        assert!(!LinkError::PermissionDenied("x".into()).is_recoverable());
        assert!(!LinkError::Fatal("x".into()).is_recoverable());
    }

    #[async_trait]
    impl DeviceLink for DummyTransactionLink {
        fn address_name(&self) -> &str {
            "dummy"
        }
        async fn close(&self) -> Result<(), LinkError> {
            Ok(())
        }
        async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
            Ok(())
        }
        fn reconnect_policy(&self) -> &ReconnectPolicy {
            &self.policy
        }
        async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
            Ok(b"pong".to_vec())
        }
        async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
            self.sent.lock().unwrap().push(data.to_vec());
            Ok(())
        }
        fn status(&self) -> LinkStatus {
            LinkStatus::Connected
        }
    }
}
