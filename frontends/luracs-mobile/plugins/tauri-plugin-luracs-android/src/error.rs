//! Error types for the `luracs-android` Tauri plugin.

use serde::{Serialize, Serializer};

/// Convenience result alias using [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned by [`crate::LuracsAndroid`] plugin operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Underlying I/O failure during local file staging or descriptor handling.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Failure invoking a Kotlin command on the Android plugin channel.
    #[cfg(mobile)]
    #[error(transparent)]
    PluginInvoke(#[from] tauri::plugin::mobile::PluginInvokeError),
    /// Operation was invoked on a non-Android target where only stubs exist.
    #[error("operation is only supported on Android")]
    UnsupportedPlatform,
}

impl Serialize for Error {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.to_string().as_ref())
    }
}
