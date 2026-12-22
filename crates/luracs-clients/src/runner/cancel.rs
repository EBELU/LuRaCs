//! Cooperative hierarchical cancellation token backed by `tokio::sync::watch`.

use std::sync::Arc;

use tokio::sync::watch;

/// Cooperative cancellation token supporting one-way parent-to-child propagation.
///
/// # Examples
///
/// ```
/// use luracs_clients::CancelToken;
///
/// let root = CancelToken::new();
/// let child = root.child();
///
/// child.cancel();
/// assert!(child.is_cancelled());
/// assert!(!root.is_cancelled());
///
/// let sibling = root.child();
/// root.cancel();
/// assert!(sibling.is_cancelled());
/// ```
#[derive(Clone, Debug)]
pub struct CancelToken {
    parents: Vec<watch::Receiver<bool>>,
    rx: watch::Receiver<bool>,
    tx: Arc<watch::Sender<bool>>,
}

impl CancelToken {
    /// Triggers cancellation on this token and all derived child tokens.
    pub fn cancel(&self) {
        self.tx.send_replace(true);
    }

    /// Resolves immediately if already cancelled, otherwise awaits cancellation of this token or any ancestor.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        if self.parents.is_empty() {
            wait_for_true(self.rx.clone()).await;
            return;
        }
        if let [parent] = self.parents.as_slice() {
            tokio::select! {
                () = wait_for_true(self.rx.clone()) => {}
                () = wait_for_true(parent.clone()) => {}
            }
            return;
        }
        let mut watchers = Vec::with_capacity(self.parents.len().saturating_add(1));
        watchers.push(self.rx.clone());
        watchers.extend(self.parents.iter().cloned());
        let futs = watchers.into_iter().map(|rx| Box::pin(wait_for_true(rx)));
        drop(futures_util::future::select_all(futs).await);
    }

    /// Creates a child token cancelled whenever this token is cancelled, without propagating child cancellation upward.
    #[must_use]
    pub fn child(&self) -> Self {
        let (tx, rx) = watch::channel(self.is_cancelled());
        let mut parents = Vec::with_capacity(self.parents.len().saturating_add(1));
        parents.extend(self.parents.iter().cloned());
        parents.push(self.rx.clone());
        Self {
            parents,
            rx,
            tx: Arc::new(tx),
        }
    }

    pub(crate) fn into_child(mut self) -> Self {
        let (tx, rx) = watch::channel(self.is_cancelled());
        self.parents.push(self.rx);
        Self {
            parents: self.parents,
            rx,
            tx: Arc::new(tx),
        }
    }

    /// Returns `true` if this token or any ancestor has been cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow() || self.parents.iter().any(|parent| *parent.borrow())
    }

    /// Creates a new uncancelled root token.
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            parents: Vec::new(),
            rx,
            tx: Arc::new(tx),
        }
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

async fn wait_for_true(mut rx: watch::Receiver<bool>) {
    if rx.wait_for(|&val| val).await.is_err() {
        // Sender dropped without cancelling; this watcher can never become true.
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::CancelToken;

    #[tokio::test]
    async fn cancel_token_resolves_when_already_cancelled_and_propagates_to_child() {
        let root = CancelToken::new();
        assert!(!root.is_cancelled());

        // Child cancelled independently does not cancel root.
        let independent_child = root.child();
        assert!(!independent_child.is_cancelled());
        independent_child.cancel();
        assert!(independent_child.is_cancelled());
        assert!(!root.is_cancelled());

        // Already-cancelled token resolves immediately.
        tokio::time::timeout(Duration::from_millis(50), independent_child.cancelled())
            .await
            .expect("already-cancelled token must resolve immediately");

        // Cancelling root propagates to child and grandchild asynchronously.
        let child = root.child();
        let grandchild = child.child();
        let wait_child = {
            let child_token = child.clone();
            tokio::spawn(async move { child_token.cancelled().await })
        };
        let wait_grandchild = {
            let gc = grandchild.clone();
            tokio::spawn(async move { gc.cancelled().await })
        };

        tokio::task::yield_now().await;
        assert!(!wait_child.is_finished());
        assert!(!wait_grandchild.is_finished());

        root.cancel();
        assert!(root.is_cancelled());
        assert!(child.is_cancelled());
        assert!(grandchild.is_cancelled());

        tokio::time::timeout(Duration::from_millis(100), wait_child)
            .await
            .expect("child should resolve on parent cancel")
            .unwrap();
        tokio::time::timeout(Duration::from_millis(100), wait_grandchild)
            .await
            .expect("grandchild should resolve on root cancel")
            .unwrap();

        // Child created from an already-cancelled parent starts cancelled.
        let late_child = root.child();
        assert!(late_child.is_cancelled());
        tokio::time::timeout(Duration::from_millis(50), late_child.cancelled())
            .await
            .expect("late child of cancelled root must resolve immediately");
    }
}
