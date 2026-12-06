use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickedFileInfo {
    pub uri: String,
    pub display_name: String,
    pub size_bytes: Option<u64>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedFileResult {
    pub dest_path: String,
    pub bytes_copied: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFileResult {
    pub uri: String,
    #[serde(alias = "displayName")]
    pub display_name: String,
    #[serde(alias = "bytesWritten")]
    pub bytes_written: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSafFile {
    pub uri: String,
    #[serde(alias = "display_name")]
    pub display_name: String,
    #[serde(alias = "local_path")]
    pub local_path: String,
    #[serde(alias = "size_bytes")]
    pub size_bytes: u64,
    #[serde(default, alias = "mime_type")]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareFilesResult {
    pub shared: bool,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PickFileRequest {
    pub mime_type: String,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CopyContentUriRequest {
    pub uri: String,
    pub dest_path: String,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SaveFileWithSafRequest {
    pub suggested_name: String,
    pub mime_type: String,
    pub content: String,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportFileToSafRequest {
    pub src_path: String,
    pub suggested_name: String,
    pub mime_type: String,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PickMultipleFilesRequest {
    pub mime_types: Vec<String>,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PickMultipleFilesResponse {
    pub files: Vec<ImportedSafFile>,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareFilesRequest {
    pub paths: Vec<String>,
    pub mime_type: String,
    pub title: String,
}
