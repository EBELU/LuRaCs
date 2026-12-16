//! Internal wire models for Android foreground service lifecycle commands.

#[cfg(any(mobile, test))]
use serde::{Deserialize, Serialize};

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ForegroundServiceRequest {
    pub title: String,
    pub text: String,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ForegroundServiceResponse {
    pub running: bool,
}
