//! Device link layer: hardware transport abstraction and reconnection engine.
//!
//! Separates low-level protocol encoders from physical I/O over USB, BLE, and
//! TCP network transports.

pub mod ble;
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
pub use mock::MockLink;
#[allow(unused_imports)]
pub use policy::{BackoffStrategy, ReconnectLimit, ReconnectPolicy};
#[allow(unused_imports)]
pub use tcp::TcpLink;
pub use usb::UsbLink;

/// Current state of the physical communication link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkStatus {
    /// Actively connected and ready for I/O.
    Connected,
    /// Establishing the initial connection.
    Connecting,
    /// Actively attempting reconnection after a link drop.
    Reconnecting {
        /// Zero-based reconnection attempt counter.
        attempt: u32,
        /// Backoff delay before the next connection attempt.
        next_retry: Duration,
    },
    /// Link cleanly closed or stopped.
    Disconnected,
    /// Unrecoverable transport failure with diagnostic detail.
    Failed(String),
}

/// Errors occurring at the link or transport level.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum LinkError {
    /// Operation timed out waiting for a response or transfer completion.
    #[error("timeout waiting for response after {0:?}")]
    Timeout(Duration),

    /// Temporary transport error that may succeed on retry.
    #[error("transient transport I/O error: {0}")]
    Transient(String),

    /// Underlying transport connection was dropped or closed.
    #[error("connection lost / disconnected: {0}")]
    Disconnected(String),

    /// Target peripheral or endpoint was not found on the bus.
    #[error("device not found on bus: {0}")]
    NotFound(String),

    /// Operating system denied permission to open or claim the device.
    #[error("permission denied accessing device: {0}")]
    PermissionDenied(String),

    /// Non-recoverable transport or initialization failure.
    #[error("fatal unrecoverable transport failure: {0}")]
    Fatal(String),
}

impl LinkError {
    /// Returns `true` if an automatic retry or reconnection can potentially
    /// resolve this error.
    #[must_use]
    pub const fn is_recoverable(&self) -> bool {
        matches!(
            self,
            Self::Timeout(_) | Self::Transient(_) | Self::Disconnected(_)
        )
    }
}

/// Unified interface for physical communication channels (USB, BLE, TCP, and mock).
#[async_trait]
pub trait DeviceLink: Send + Sync {
    /// Returns a human-readable descriptor of the link (for example,
    /// `"USB:0483:f123:12345"` or `"BLE:Radiacode-1234"`).
    fn address_name(&self) -> &str;

    /// Returns the current connection status.
    fn status(&self) -> LinkStatus;

    /// Returns the transport's reconnection policy.
    fn reconnect_policy(&self) -> &ReconnectPolicy;

    /// Sends raw bytes to the device.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if the link is disconnected, times out, or fails
    /// to write to the underlying transport.
    async fn send(&self, data: &[u8]) -> Result<(), LinkError>;

    /// Receives raw bytes from the device, failing if no bytes arrive within
    /// `timeout`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Timeout`] if `timeout` elapses, or another
    /// [`LinkError`] on disconnect or transport failure.
    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError>;

    /// Performs a half-duplex transaction by sending `request` and awaiting a
    /// response within `timeout`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if either [`Self::send`] or [`Self::recv`] fails.
    async fn transaction(&self, request: &[u8], timeout: Duration) -> Result<Vec<u8>, LinkError> {
        self.send(request).await?;
        self.recv(timeout).await
    }

    /// Reconnects the link according to [`Self::reconnect_policy`], stopping
    /// promptly if `cancel` is triggered.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if reconnection is unsupported, cancelled, or
    /// exhausts the configured policy limits.
    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError>;

    /// Closes the transport and releases underlying device resources.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if releasing the underlying transport fails.
    async fn close(&self) -> Result<(), LinkError>;
}

#[async_trait]
impl<T: DeviceLink + ?Sized> DeviceLink for Arc<T> {
    fn address_name(&self) -> &str {
        (**self).address_name()
    }

    fn status(&self) -> LinkStatus {
        (**self).status()
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        (**self).reconnect_policy()
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        (**self).send(data).await
    }

    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError> {
        (**self).recv(timeout).await
    }

    async fn transaction(&self, request: &[u8], timeout: Duration) -> Result<Vec<u8>, LinkError> {
        (**self).transaction(request, timeout).await
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        (**self).reconnect(cancel).await
    }

    async fn close(&self) -> Result<(), LinkError> {
        (**self).close().await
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

    #[async_trait]
    impl DeviceLink for DummyTransactionLink {
        fn address_name(&self) -> &str {
            "dummy"
        }
        fn status(&self) -> LinkStatus {
            LinkStatus::Connected
        }
        fn reconnect_policy(&self) -> &ReconnectPolicy {
            &self.policy
        }
        async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
            self.sent.lock().unwrap().push(data.to_vec());
            Ok(())
        }
        async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
            Ok(b"pong".to_vec())
        }
        async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
            Ok(())
        }
        async fn close(&self) -> Result<(), LinkError> {
            Ok(())
        }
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
}
