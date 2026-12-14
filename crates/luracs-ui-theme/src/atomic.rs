//! Crash-safe atomic file writer.
//!
//! Adapted from `storytold/craft-libs` (`crates/atomic/src/lib.rs`, MIT OR Apache-2.0).
//! Creates parent directories if needed, stages bytes in a unique sibling `.tmp` file,
//! flushes via `sync_all()`, atomically renames over the destination, and cleans up
//! the staging file on any error.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn sibling_temp_path(dir: &Path, file_name: &str) -> PathBuf {
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{file_name}.{pid}.{seq}.tmp"))
}

/// Atomically writes `bytes` to `path`, creating parent directories as needed.
///
/// The payload is staged in a unique sibling `.tmp` file in the same directory,
/// flushed with [`File::sync_all`], and renamed over `path`. On any write, sync,
/// or rename failure, the staging file is removed and `path` is left untouched.
///
/// # Errors
///
/// Returns an [`io::Error`] if `path` has no file name, parent directories cannot
/// be created, the staging file cannot be created/written/synced, or the rename fails.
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

    let (mut file, tmp_path) = create_unique_stage(&dir, &file_name)?;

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

/// Best-effort parent directory flush on Unix so the rename survives power loss.
fn sync_parent_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(folder) = File::open(dir) {
        drop(folder.sync_all());
    }
    #[cfg(not(unix))]
    let _ = dir;
}
