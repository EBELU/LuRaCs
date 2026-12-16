//! Crash-safe atomic file writer.
//!
//! Adapted from `storytold/craft-libs` (`crates/atomic/src/lib.rs`, MIT OR Apache-2.0).
//! Ensures target files are never partially written by staging payloads in a unique
//! sibling `.tmp` file, flushing with [`File::sync_all`], atomically renaming over
//! the destination, and cleaning up the staging file on any error.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `bytes` to `path`, creating parent directories as needed.
///
/// The payload is staged in a unique sibling `.tmp` file in the same directory,
/// flushed with [`File::sync_all`], and renamed over `path`. On any write, sync,
/// or rename failure, the staging file is removed and `path` is left untouched.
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
    let file_name = path
        .file_name()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{}: not a file path", path.display()),
            )
        })?
        .to_string_lossy()
        .into_owned();

    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            fs::create_dir_all(parent)?;
            parent.to_path_buf()
        }
        _ => PathBuf::from("."),
    };

    // INVARIANT: Stage in the destination's parent directory so `fs::rename`
    // stays on the same filesystem and replaces `path` atomically.
    let (mut file, tmp_path) = create_unique_stage(&dir, &file_name)?;

    // INVARIANT: Flush data to storage and close the handle before renaming so
    // `path` never exposes partial writes and non-Unix platforms allow rename.
    let write_res = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);

    if let Err(err) = write_res {
        drop(fs::remove_file(&tmp_path));
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        drop(fs::remove_file(&tmp_path));
        return Err(err);
    }

    sync_parent_dir(&dir);
    Ok(())
}

fn create_unique_stage(dir: &Path, file_name: &str) -> io::Result<(File, PathBuf)> {
    // INVARIANT: `create_new(true)` (`O_EXCL`) guarantees exclusive creation so
    // concurrent writers in the same directory never clobber each other's stage.
    for _ in 0..16 {
        let candidate = sibling_temp_path(dir, file_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((file, candidate)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{}: could not create unique staging file", dir.display()),
    ))
}

fn sibling_temp_path(dir: &Path, file_name: &str) -> PathBuf {
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{file_name}.{pid}.{seq}.tmp"))
}

// NOTE: Best-effort parent directory fsync on Unix ensures the rename entry
// survives power loss; failures are ignored on platforms/filesystems that
// disallow syncing directory descriptors.
fn sync_parent_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(folder) = File::open(dir) {
        drop(folder.sync_all());
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::atomic_write;

    struct TempDirGuard(PathBuf);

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

        // Ensure no sibling .tmp file was left behind in `root`.
        let leftover_tmps: Vec<_> = fs::read_dir(root.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "expected no leftover .tmp files, found {leftover_tmps:?}"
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

        // Verify no leftover .tmp files in the parent directory.
        let parent = target.parent().expect("parent dir");
        let entries: Vec<_> = fs::read_dir(parent)
            .expect("read_dir")
            .map(|e| {
                e.expect("dir entry")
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
}
