//! Archives and restores nuclide and instrument library directories as ZIP files.
//!
//! Extraction validates every entry with [`ZipArchive::enclosed_name`] to guard
//! against Zip Slip path traversal (absolute paths and `..` components).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use thiserror::Error;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Error returned when archiving or extracting a library ZIP file.
#[derive(Debug, Error)]
pub enum LibraryZipError {
    /// Filesystem I/O failure while reading or writing files.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// ZIP container encoding or decoding error.
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),

    /// Directory traversal failure while scanning the library tree.
    #[error("directory walk error: {0}")]
    Walk(#[from] walkdir::Error),

    /// Archive entry failed Zip Slip path containment validation.
    #[error("refusing to extract entry {entry:?}: {reason}")]
    UnsafeEntry {
        /// Raw entry path from the ZIP archive.
        entry: String,
        /// Explanation of why the entry was rejected.
        reason: &'static str,
    },

    /// Discovered path could not be made relative to the canonical library root.
    #[error("path is not under library root: {0}")]
    NotUnderRoot(PathBuf),
}

/// Convenience result alias for library ZIP operations.
pub type LibraryZipResult<T> = std::result::Result<T, LibraryZipError>;

/// Archives every regular file under `library_path` into `output_file`, preserving relative paths.
///
/// Skipped:
/// - `settings.json` and `app.ron` anywhere in the tree (per-machine config & UI state)
/// - top-level non-library directories (`resources`, `cache`, `pmtiles`) when
///   config/resources/cache share the same root directory
/// - directories (implied by their file entries)
/// - symlinks (`WalkDir` is configured with `follow_links(false)` so external
///   targets cannot leak into the archive)
///
/// `output_file` must not live inside `library_path`, or the archive would be
/// read while being written.
///
/// # Errors
///
/// Returns [`LibraryZipError::Io`], [`LibraryZipError::Walk`],
/// [`LibraryZipError::Zip`], or [`LibraryZipError::NotUnderRoot`] if directory
/// traversal, path canonicalization, or archive creation fails.
///
/// # Examples
///
/// ```no_run
/// use luracs_io::zip_library;
///
/// zip_library("/path/to/library", "/tmp/library_backup.zip")?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn zip_library(
    library_path: impl AsRef<Path>,
    output_file: impl AsRef<Path>,
) -> LibraryZipResult<()> {
    let library_path = library_path.as_ref().canonicalize()?;

    let out_path = output_file.as_ref();
    let out = File::create(out_path)?;
    let mut zip = ZipWriter::new(out);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut file_count = 0usize;

    for entry in WalkDir::new(&library_path).follow_links(false) {
        let entry = entry?;

        // Skip directories and symlinks; only regular files get archived.
        if !entry.file_type().is_file() {
            continue;
        }

        let path = entry.path();

        if matches!(
            path.file_name().and_then(|n| n.to_str()),
            Some("settings.json" | "app.ron")
        ) {
            continue;
        }

        let rel = path
            .strip_prefix(&library_path)
            .map_err(|_| LibraryZipError::NotUnderRoot(path.to_path_buf()))?;

        // Skip top-level runtime/bundled directories that may live alongside
        // the user libraries under the consolidated base directory.
        if matches!(
            rel.components().next(),
            Some(Component::Normal(s)) if matches!(s.to_str(), Some("resources" | "cache" | "pmtiles"))
        ) {
            continue;
        }

        // NOTE: ZIP spec requires forward slashes regardless of platform; strip
        // `ParentDir`/`RootDir` components from the archive name for safety.
        let arcname = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");

        if arcname.is_empty() {
            continue;
        }

        zip.start_file(&arcname, options)?;
        let mut f = File::open(path)?;
        io::copy(&mut f, &mut zip)?;
        file_count += 1;
    }

    zip.finish()?.flush()?;
    tracing::debug!(
        src = %library_path.display(),
        dst = %out_path.display(),
        files = file_count,
        "Zipped library archive"
    );
    Ok(())
}

/// Extracts a library archive created by [`zip_library`] into `library_path`.
///
/// Creates `library_path` if it does not exist and overwrites existing files
/// with matching relative paths. Rejects any entry whose path escapes
/// `library_path`.
///
/// # Errors
///
/// Returns [`LibraryZipError::Io`] or [`LibraryZipError::Zip`] on archive or
/// filesystem errors, or [`LibraryZipError::UnsafeEntry`] if an entry contains
/// absolute or parent-traversal components.
pub fn unzip_library(
    zip_file: impl AsRef<Path>,
    library_path: impl AsRef<Path>,
) -> LibraryZipResult<()> {
    let library_path = library_path.as_ref();
    fs::create_dir_all(library_path)?;

    let zip_path = zip_file.as_ref();
    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file)?;
    let entry_count = archive.len();

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;

        // INVARIANT: `enclosed_name()` returns `None` for absolute paths or paths
        // containing `..` (Zip Slip path-traversal defense).
        let entry_name = entry.name()?.into_owned();
        let safe_name = entry.enclosed_name().ok_or(LibraryZipError::UnsafeEntry {
            entry: entry_name,
            reason: "path escapes the archive root",
        })?;

        let out_path = library_path.join(&safe_name);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut out = File::create(&out_path)?;
        io::copy(&mut entry, &mut out)?;

        // NOTE: Preserve Unix permission bits stored in the archive.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(mode) = entry.unix_mode() {
                fs::set_permissions(&out_path, fs::Permissions::from_mode(mode))?;
            }
        }
    }

    tracing::debug!(
        src = %zip_path.display(),
        dst = %library_path.display(),
        entries = entry_count,
        "Extracted library archive"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_and_unzip_library_preserves_tree_and_skips_settings_json() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_lib_zip_roundtrip_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let src = dir.join("src_lib");
        let sub = src.join("sub");
        let dst = dir.join("dst_lib");
        let zip_path = dir.join("lib.zip");

        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(src.join("resources")).unwrap();
        fs::create_dir_all(src.join("cache")).unwrap();
        fs::create_dir_all(src.join("pmtiles")).unwrap();
        fs::write(src.join("nuclide.json"), b"{}").unwrap();
        fs::write(src.join("settings.json"), b"secret").unwrap();
        fs::write(src.join("app.ron"), b"ui-state").unwrap();
        fs::write(src.join("resources").join("bundled.txt"), b"res").unwrap();
        fs::write(src.join("cache").join("tmp.zip"), b"tmp").unwrap();
        fs::write(src.join("pmtiles").join("map.pmtiles"), b"tiles").unwrap();
        fs::write(sub.join("det.xml"), b"<xml/>").unwrap();

        zip_library(&src, &zip_path).unwrap();
        unzip_library(&zip_path, &dst).unwrap();

        assert!(dst.join("nuclide.json").exists());
        assert!(dst.join("sub").join("det.xml").exists());
        assert!(!dst.join("settings.json").exists());
        assert!(!dst.join("app.ron").exists());
        assert!(!dst.join("resources").exists());
        assert!(!dst.join("cache").exists());
        assert!(!dst.join("pmtiles").exists());

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn unzip_library_rejects_zip_slip_traversal_entries() {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_lib_zip_slip_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let dst = dir.join("dst_lib");
        fs::create_dir_all(&dir).unwrap();
        let evil_zip = dir.join("evil.zip");
        {
            let f = File::create(&evil_zip).unwrap();
            let mut zw = ZipWriter::new(f);
            zw.start_file("../escape.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"pwn").unwrap();
            zw.finish().unwrap();
        }

        let err = unzip_library(&evil_zip, &dst).unwrap_err();

        assert!(matches!(err, LibraryZipError::UnsafeEntry { .. }));
        assert!(!dir.join("escape.txt").exists());

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn unzip_library_handles_explicit_directory_entries_and_unix_mode() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_lib_zip_dirs_{}",
            std::process::id()
        ));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("with_dirs.zip");
        let dst = dir.join("out");

        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = ZipWriter::new(f);
            zw.add_directory("nested/empty_dir/", SimpleFileOptions::default())
                .unwrap();
            let opts = SimpleFileOptions::default().unix_permissions(0o644);
            zw.start_file("nested/file.txt", opts).unwrap();
            zw.write_all(b"hello").unwrap();
            zw.finish().unwrap();
        }

        unzip_library(&zip_path, &dst).unwrap();
        assert!(dst.join("nested/empty_dir").is_dir());
        assert_eq!(fs::read_to_string(dst.join("nested/file.txt")).unwrap(), "hello");

        drop(fs::remove_dir_all(&dir));
    }
}
