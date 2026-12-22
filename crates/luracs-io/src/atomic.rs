//! Crash-safe atomic file writer backed by [`craft_atomic`].
//!
//! Ensures target files are never partially written by staging payloads in a unique
//! sibling temporary file, flushing to durable storage, atomically renaming over
//! the destination, and cleaning up the staging file on any error.

use std::fs;
use std::io;
use std::path::Path;

pub use craft_atomic;

/// Atomically writes `bytes` to `path`, creating parent directories as needed.
///
/// Missing parent directories are created with [`fs::create_dir_all`], after which
/// the write delegates directly to [`craft_atomic::atomic_write`]. On any write,
/// sync, or rename failure, the staging file is removed and `path` is left
/// untouched.
///
/// # Examples
///
/// ```
/// use luracs_io::atomic_write;
///
/// let dir = std::env::temp_dir().join(format!("luracs_io_doc_atomic_{}", std::process::id()));
/// let target = dir.join("settings.json");
/// atomic_write(&target, br#"{"version":1}"#)?;
/// assert_eq!(std::fs::read(&target)?, br#"{"version":1}"#);
/// std::fs::remove_dir_all(&dir)?;
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// # Errors
///
/// Returns an [`io::Error`] if `path` has no file name, parent directories cannot
/// be created, the staging file cannot be created, written, or synced, or the
/// rename fails.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{}: not a file path", path.display()),
        ));
    }

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    craft_atomic::atomic_write(path, bytes)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::atomic_write;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "luracs_io_atomic_test_{label}_{}_{}",
                std::process::id(),
                id
            ));
            drop(fs::remove_dir_all(&dir));
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    fn atomic_write_cleans_up_temp_file_when_rename_fails() {
        let root = TempDirGuard::new("err");
        fs::create_dir_all(root.path()).expect("create root");

        // Destination is a non-empty directory, so rename of a regular file over it must fail.
        let dir_dest = root.path().join("existing_dir");
        fs::create_dir_all(&dir_dest).expect("create dir_dest");
        fs::write(dir_dest.join("keep.txt"), b"keep").expect("write keep");

        let err = atomic_write(&dir_dest, b"new payload")
            .expect_err("renaming file over directory must fail");
        assert_ne!(err.kind(), std::io::ErrorKind::InvalidInput);

        // Ensure no sibling temporary file was left behind in `root`.
        let leftover: Vec<_> = fs::read_dir(root.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name() != "existing_dir")
            .collect();
        assert!(
            leftover.is_empty(),
            "expected no leftover staging files, found {leftover:?}"
        );
    }

    #[test]
    fn atomic_write_creates_overwrites_and_leaves_no_temp_files() {
        let root = TempDirGuard::new("ok");
        let target = root.path().join("nested").join("dir").join("config.json");

        atomic_write(&target, br#"{"v":1}"#).expect("initial atomic_write should succeed");
        assert_eq!(fs::read(&target).expect("read v1"), br#"{"v":1}"#);

        atomic_write(&target, br#"{"v":2,"longer":true}"#)
            .expect("overwrite atomic_write should succeed");
        assert_eq!(
            fs::read(&target).expect("read v2"),
            br#"{"v":2,"longer":true}"#
        );

        // Verify no leftover staging files in the parent directory.
        let parent = target.parent().expect("parent dir");
        let entries: Vec<_> = fs::read_dir(parent)
            .expect("read_dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(entries, vec!["config.json".to_owned()]);
    }

    #[test]
    fn atomic_write_rejects_empty_path() {
        let err = atomic_write(Path::new(""), b"data").expect_err("empty path must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }
}
