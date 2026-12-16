//! Android Storage Access Framework (SAF) import, export, and share wire models.

use serde::{Deserialize, Serialize};

/// Metadata for a single file selected via the Android SAF document picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickedFileInfo {
    /// Android `content://` document URI.
    pub uri: String,
    /// Human-readable file name reported by the document provider.
    pub display_name: String,
    /// File size in bytes, if reported by the provider.
    pub size_bytes: Option<u64>,
    /// MIME type reported by the provider, if known.
    pub mime_type: Option<String>,
}

/// Result of copying an Android `content://` URI to a local filesystem path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedFileResult {
    /// Absolute local path where the file was written.
    pub dest_path: String,
    /// Number of bytes copied.
    pub bytes_copied: u64,
}

/// Result of writing or exporting a file through the Android SAF create-document picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFileResult {
    /// Destination `content://` document URI created by SAF.
    pub uri: String,
    /// Final display name chosen by the user or provider.
    #[serde(alias = "displayName")]
    pub display_name: String,
    /// Number of bytes written to the destination document.
    #[serde(alias = "bytesWritten")]
    pub bytes_written: u64,
}

/// SAF or intent-opened file staged into the app's local cache directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSafFile {
    /// Original Android `content://` document URI.
    pub uri: String,
    /// Original display name reported by the provider.
    #[serde(alias = "display_name")]
    pub display_name: String,
    /// Absolute path to the staged local copy in the app cache.
    #[serde(alias = "local_path")]
    pub local_path: String,
    /// Size of the staged local copy in bytes.
    #[serde(alias = "size_bytes")]
    pub size_bytes: u64,
    /// MIME type reported by the provider, if known.
    #[serde(default, alias = "mime_type")]
    pub mime_type: Option<String>,
}

/// Result of invoking the Android system share sheet (`ACTION_SEND` / `ACTION_SEND_MULTIPLE`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareFilesResult {
    /// Whether the Android share chooser was successfully launched.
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
