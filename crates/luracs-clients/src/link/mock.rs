//! Deterministic in-memory [`DeviceLink`] for testing drivers, reconnection, and error paths.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

/// Deterministic in-memory [`DeviceLink`] with fault injection and packet capture.
///
/// # Examples
///
/// ```
/// use luracs_clients::link::{DeviceLink, LinkStatus, MockLink};
///
/// let link = MockLink::usb_mock("MOCK:1");
/// assert_eq!(link.address_name(), "MOCK:1");
/// assert_eq!(link.status(), LinkStatus::Connected);
/// link.push_incoming(b"pong");
/// assert!(link.sent_packets().is_empty());
/// ```
#[derive(Debug, Clone)]
pub struct MockLink {
    name: String,
    policy: ReconnectPolicy,
    state: Arc<Mutex<MockLinkState>>,
}

#[derive(Debug)]
struct MockLinkState {
    status: LinkStatus,
    reconnect_count: u32,
    fail_next_send: Option<LinkError>,
    fail_next_recv: Option<LinkError>,
    fail_next_reconnect: Option<LinkError>,
    incoming_queue: VecDeque<Vec<u8>>,
    sent_packets: Vec<Vec<u8>>,
}

impl MockLink {
    /// Creates a mock link configured with [`ReconnectPolicy::ble_default`].
    #[must_use]
    pub fn ble_mock(name: impl Into<String>) -> Self {
        Self::new(name, ReconnectPolicy::ble_default())
    }

    /// Creates a connected mock link with the given display `name` and [`ReconnectPolicy`].
    #[must_use]
    pub fn new(name: impl Into<String>, policy: ReconnectPolicy) -> Self {
        Self {
            name: name.into(),
            policy,
            state: Arc::new(Mutex::new(MockLinkState {
                status: LinkStatus::Connected,
                reconnect_count: 0,
                fail_next_send: None,
                fail_next_recv: None,
                fail_next_reconnect: None,
                incoming_queue: VecDeque::new(),
                sent_packets: Vec::new(),
            })),
        }
    }

    /// Enqueues raw bytes to be returned by subsequent [`DeviceLink::recv`] calls.
    ///
    /// # Panics
    ///
    /// Panics if the internal state mutex is poisoned.
    pub fn push_incoming(&self, data: impl Into<Vec<u8>>) {
        self.state
            .lock()
            .unwrap()
            .incoming_queue
            .push_back(data.into());
    }

    /// Returns how many times [`DeviceLink::reconnect`] has been invoked.
    ///
    /// # Panics
    ///
    /// Panics if the internal state mutex is poisoned.
    #[must_use]
    pub fn reconnect_count(&self) -> u32 {
        self.state.lock().unwrap().reconnect_count
    }

    /// Returns a clone of all packets sent through this link so far.
    ///
    /// # Panics
    ///
    /// Panics if the internal state mutex is poisoned.
    #[must_use]
    pub fn sent_packets(&self) -> Vec<Vec<u8>> {
        self.state.lock().unwrap().sent_packets.clone()
    }

    /// Configures a one-shot error to be returned by the next [`DeviceLink::reconnect`] call.
    ///
    /// # Panics
    ///
    /// Panics if the internal state mutex is poisoned.
    pub fn set_fail_next_reconnect(&self, err: Option<LinkError>) {
        self.state.lock().unwrap().fail_next_reconnect = err;
    }

    /// Configures a one-shot error to be returned by the next [`DeviceLink::recv`] call.
    ///
    /// # Panics
    ///
    /// Panics if the internal state mutex is poisoned.
    pub fn set_fail_next_recv(&self, err: Option<LinkError>) {
        self.state.lock().unwrap().fail_next_recv = err;
    }

    /// Configures a one-shot error to be returned by the next [`DeviceLink::send`] call.
    ///
    /// # Panics
    ///
    /// Panics if the internal state mutex is poisoned.
    pub fn set_fail_next_send(&self, err: Option<LinkError>) {
        self.state.lock().unwrap().fail_next_send = err;
    }

    /// Creates a mock link configured with [`ReconnectPolicy::never`] (matching USB behavior).
    #[must_use]
    pub fn usb_mock(name: impl Into<String>) -> Self {
        Self::new(name, ReconnectPolicy::never())
    }
}

#[async_trait]
impl DeviceLink for MockLink {
    fn address_name(&self) -> &str {
        &self.name
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.state.lock().unwrap().status = LinkStatus::Disconnected;
        Ok(())
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        if cancel.is_cancelled() {
            return Err(LinkError::Disconnected("mock reconnect cancelled".into()));
        }
        let mut st = self.state.lock().unwrap();
        st.reconnect_count += 1;

        if let Some(err) = st.fail_next_reconnect.take() {
            st.status = LinkStatus::Disconnected;
            drop(st);
            return Err(err);
        }

        st.status = LinkStatus::Connected;
        drop(st);
        Ok(())
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError> {
        let mut st = self.state.lock().unwrap();
        if let Some(err) = st.fail_next_recv.take() {
            if !matches!(err, LinkError::Timeout(_) | LinkError::Transient(_)) {
                st.status = LinkStatus::Disconnected;
            }
            drop(st);
            return Err(err);
        }
        if st.status != LinkStatus::Connected {
            drop(st);
            return Err(LinkError::Disconnected("link is not connected".into()));
        }
        let res = st
            .incoming_queue
            .pop_front()
            .ok_or(LinkError::Timeout(timeout));
        drop(st);
        res
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        let mut st = self.state.lock().unwrap();
        if let Some(err) = st.fail_next_send.take() {
            if !matches!(err, LinkError::Timeout(_) | LinkError::Transient(_)) {
                st.status = LinkStatus::Disconnected;
            }
            drop(st);
            return Err(err);
        }
        if st.status != LinkStatus::Connected {
            drop(st);
            return Err(LinkError::Disconnected("link is not connected".into()));
        }
        st.sent_packets.push(data.to_vec());
        drop(st);
        Ok(())
    }

    fn status(&self) -> LinkStatus {
        self.state.lock().unwrap().status.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_mock_link_basic_flow() {
        let link = MockLink::usb_mock("MOCK:1");
        assert_eq!(link.status(), LinkStatus::Connected);
        assert!(!link.reconnect_policy().is_reconnectable());

        // Send
        link.send(b"ping").await.unwrap();
        assert_eq!(link.sent_packets(), vec![b"ping".to_vec()]);

        // Recv without data -> Timeout
        let err = link.recv(Duration::from_millis(10)).await.unwrap_err();
        assert_eq!(err, LinkError::Timeout(Duration::from_millis(10)));

        // Recv with data
        link.push_incoming(b"pong");
        let reply = link.recv(Duration::from_millis(10)).await.unwrap();
        assert_eq!(reply, b"pong".to_vec());
    }

    #[tokio::test]
    async fn test_mock_link_disconnect_and_reconnect() {
        let link = MockLink::ble_mock("BLE:Raysid");
        link.set_fail_next_send(Some(LinkError::Disconnected("dropped".into())));

        let err = link.send(b"hello").await.unwrap_err();
        assert_eq!(err, LinkError::Disconnected("dropped".into()));
        assert_eq!(link.status(), LinkStatus::Disconnected);

        // Reconnect
        link.reconnect(&CancelToken::new()).await.unwrap();
        assert_eq!(link.status(), LinkStatus::Connected);
        assert_eq!(link.reconnect_count(), 1);
    }

    #[tokio::test]
    async fn test_mock_link_recv_and_reconnect_failures_and_close() {
        let link = MockLink::ble_mock("BLE:ErrTest");
        assert_eq!(link.name, "BLE:ErrTest");

        link.set_fail_next_recv(Some(LinkError::Disconnected("recv dropped".into())));
        let err = link.recv(Duration::from_millis(5)).await.unwrap_err();
        assert_eq!(err, LinkError::Disconnected("recv dropped".into()));
        assert_eq!(link.status(), LinkStatus::Disconnected);

        // Send and recv while disconnected return Disconnected error.
        assert!(matches!(
            link.send(b"x").await,
            Err(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            link.recv(Duration::from_millis(5)).await,
            Err(LinkError::Disconnected(_))
        ));

        // Fail next reconnect
        link.set_fail_next_reconnect(Some(LinkError::Disconnected("reconn fail".into())));
        assert!(matches!(
            link.reconnect(&CancelToken::new()).await,
            Err(LinkError::Disconnected(_))
        ));
        assert_eq!(link.status(), LinkStatus::Disconnected);

        // Recover and close
        link.reconnect(&CancelToken::new()).await.unwrap();
        assert_eq!(link.status(), LinkStatus::Connected);
        link.close().await.unwrap();
        assert_eq!(link.status(), LinkStatus::Disconnected);
    }

    #[tokio::test]
    async fn test_mock_link_transient_and_timeout_keep_connected_status() {
        let link = MockLink::usb_mock("USB:Transient");
        link.set_fail_next_recv(Some(LinkError::Transient("glitch".into())));
        assert!(matches!(
            link.recv(Duration::from_millis(5)).await,
            Err(LinkError::Transient(_))
        ));
        assert_eq!(link.status(), LinkStatus::Connected);

        link.set_fail_next_send(Some(LinkError::Timeout(Duration::from_millis(5))));
        assert!(matches!(
            link.send(b"retry").await,
            Err(LinkError::Timeout(_))
        ));
        assert_eq!(link.status(), LinkStatus::Connected);

        link.send(b"ok").await.unwrap();
        assert_eq!(link.sent_packets(), vec![b"ok".to_vec()]);
    }
}
