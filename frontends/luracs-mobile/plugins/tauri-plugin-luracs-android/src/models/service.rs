#[cfg(mobile)]
use serde::{Deserialize, Serialize};

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct ForegroundServiceRequest {
    pub title: String,
    pub text: String,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct ForegroundServiceResponse {
    pub running: bool,
}
