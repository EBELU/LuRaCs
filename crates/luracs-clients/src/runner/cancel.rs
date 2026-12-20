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
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
    parents: Vec<watch::Receiver<bool>>,
}

async fn wait_for_true(mut rx: watch::Receiver<bool>) {
    if rx.wait_for(|&v| v).await.is_err() {
        // Sender dropped without cancelling; this watcher can never become true.
        std::future::pending::<()>().await;
    }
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
        let mut watchers = Vec::with_capacity(1 + self.parents.len());
        watchers.push(self.rx.clone());
        watchers.extend(self.parents.iter().cloned());
        let futs = watchers.into_iter().map(|rx| Box::pin(wait_for_true(rx)));
        drop(futures_util::future::select_all(futs).await);
    }

    /// Creates a child token cancelled whenever this token is cancelled, without propagating child cancellation upward.
    #[must_use]
    pub fn child(&self) -> Self {
        let (tx, rx) = watch::channel(self.is_cancelled());
        let mut parents = Vec::with_capacity(self.parents.len() + 1);
        parents.extend(self.parents.iter().cloned());
        parents.push(self.rx.clone());
        Self {
            tx: Arc::new(tx),
            rx,
            parents,
        }
    }

    /// Returns `true` if this token or any ancestor has been cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow() || self.parents.iter().any(|p| *p.borrow())
    }

    /// Creates a new uncancelled root token.
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            tx: Arc::new(tx),
            rx,
            parents: Vec::new(),
        }
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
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
            let c = child.clone();
            tokio::spawn(async move { c.cancelled().await })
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
