use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PickedFileInfo {
    pub uri: String,
    pub display_name: String,
    pub size_bytes: Option<u64>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopiedFileResult {
    pub dest_path: String,
    pub bytes_copied: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedFileResult {
    pub uri: String,
    pub display_name: String,
    pub bytes_written: u64,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct PickFileRequest {
    pub mime_type: String,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct CopyContentUriRequest {
    pub uri: String,
    pub dest_path: String,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct SaveFileWithSafRequest {
    pub suggested_name: String,
    pub mime_type: String,
    pub content: String,
}
