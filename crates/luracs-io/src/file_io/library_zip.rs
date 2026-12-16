//! Portable ZIP archiving and extraction for nuclide and instrument libraries.
//!
//! Guards against Zip-Slip path traversal via [`zip::read::ZipFile::enclosed_name`],
//! skips symlinks on export, and excludes machine-local configuration and UI state
//! files (`settings.json`, `app.ron`, `layouts.json`, and their atomic temp files).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use thiserror::Error;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Errors returned while archiving or extracting a library ZIP.
#[derive(Debug, Error)]
pub enum LibraryZipError {
    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// ZIP container read/write error.
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),

    /// Directory traversal error while walking the library tree.
    #[error("directory walk error: {0}")]
    Walk(#[from] walkdir::Error),

    /// Archive entry failed Zip-Slip containment validation.
    #[error("refusing to extract entry {entry:?}: {reason}")]
    UnsafeEntry {
        /// Raw archive member name that was rejected.
        entry: String,
        /// Human-readable reason the entry was rejected.
        reason: &'static str,
    },

    /// Canonicalized file path unexpectedly fell outside the library root.
    #[error("path is not under library root: {0}")]
    NotUnderRoot(PathBuf),
}

/// Convenience result alias for library ZIP operations.
pub type LibraryZipResult<T> = std::result::Result<T, LibraryZipError>;

/// Returns `true` for machine-local configuration / UI state files (and their
/// atomic-write temp files) that must never be bundled into portable data
/// library archives or overwritten when importing a library ZIP.
fn is_machine_local_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(name, "settings.json" | "app.ron" | "layouts.json")
        || (name.starts_with(".layouts.json.") && name.ends_with(".tmp"))
        || (name.starts_with(".settings.json.") && name.ends_with(".tmp"))
        || (name.starts_with(".app.ron.") && name.ends_with(".tmp"))
        || name == "app.ron.tmp"
}

/// Extracts a library archive into `library_path`, creating it if missing.
///
/// Existing files with matching names are overwritten, except machine-local
/// configuration and UI state files (`settings.json`, `app.ron`, `layouts.json`,
/// and their atomic `.tmp` files), which are skipped to preserve local state.
///
/// # Errors
///
/// Returns [`LibraryZipError::UnsafeEntry`] if any archive entry escapes
/// `library_path` (Zip-Slip), [`LibraryZipError::Zip`] if the archive is
/// malformed, or [`LibraryZipError::Io`] on filesystem errors.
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

        // INVARIANT: Zip-Slip defense — `enclosed_name()` rejects absolute
        // paths and `..` traversal components so extraction cannot escape
        // `library_path`.
        let entry_name = entry.name()?.into_owned();
        let safe_name = entry.enclosed_name().ok_or(LibraryZipError::UnsafeEntry {
            entry: entry_name,
            reason: "path escapes the archive root",
        })?;

        if is_machine_local_file(&safe_name) {
            continue;
        }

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

        // NOTE: Restore Unix mode bits stored in the archive when present.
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

/// Archives every regular file under `library_path` into `output_file`, preserving relative paths.
///
/// Skips machine-local config/UI files (`settings.json`, `app.ron`,
/// `layouts.json`, and their atomic `.tmp` files), top-level runtime/bundled
/// directories (`resources`, `cache`, `pmtiles`), directories, and symlinks.
///
/// The caller must ensure `output_file` does not reside inside `library_path`,
/// otherwise the archive could be read while being written.
///
/// # Examples
///
/// ```no_run
/// use luracs_io::{unzip_library, zip_library};
///
/// zip_library("/path/to/library", "/tmp/library-backup.zip")?;
/// unzip_library("/tmp/library-backup.zip", "/path/to/restored-library")?;
/// # Ok::<(), luracs_io::LibraryZipError>(())
/// ```
///
/// # Errors
///
/// Returns [`LibraryZipError::Io`] if `library_path` cannot be canonicalized or
/// files cannot be read/created, [`LibraryZipError::Walk`] on directory walk
/// errors, [`LibraryZipError::NotUnderRoot`] if a path falls outside the
/// canonicalized root, or [`LibraryZipError::Zip`] on ZIP encoding errors.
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

    // INVARIANT: Do not follow symlinks so a symlink pointing outside
    // `library_path` cannot exfiltrate arbitrary host files into the archive.
    for entry in WalkDir::new(&library_path).follow_links(false) {
        let entry = entry?;

        if !entry.file_type().is_file() {
            continue;
        }

        let path = entry.path();

        if is_machine_local_file(path) {
            continue;
        }

        let rel = path
            .strip_prefix(&library_path)
            .map_err(|_| LibraryZipError::NotUnderRoot(path.to_path_buf()))?;

        // NOTE: Exclude top-level runtime/bundled directories that may share
        // the consolidated base directory alongside user libraries.
        if matches!(
            rel.components().next(),
            Some(Component::Normal(s)) if matches!(s.to_str(), Some("resources" | "cache" | "pmtiles"))
        ) {
            continue;
        }

        // INVARIANT: ZIP specification mandates forward-slash separators and
        // relative paths; filtering to `Component::Normal` strips any root or
        // parent-dir segments.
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn zip_and_unzip_library_excludes_layouts_json_and_preserves_local_on_import() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_lib_zip_layouts_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let src = dir.join("src_lib");
        let dst = dir.join("dst_lib");
        let exported_zip = dir.join("exported.zip");
        let crafted_zip = dir.join("crafted.zip");

        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("nuclide.json"), b"{\"nuclide\":true}").unwrap();
        fs::write(
            src.join("layouts.json"),
            b"{\"schema_version\":2,\"src\":true}",
        )
        .unwrap();
        fs::write(src.join(".layouts.json.1234.tmp"), b"temp").unwrap();
        fs::write(src.join(".settings.json.1234.tmp"), b"temp").unwrap();

        // 1. Export must exclude layouts.json and atomic temp files.
        zip_library(&src, &exported_zip).unwrap();
        {
            let archive = ZipArchive::new(File::open(&exported_zip).unwrap()).unwrap();
            let names: Vec<_> = archive.file_names().map(Result::unwrap).collect();
            assert_eq!(names, vec!["nuclide.json"]);
        }

        // 2. Import must preserve an existing local layouts.json (and settings.json/app.ron)
        //    even if a hand-crafted or legacy archive contains those entries.
        let local_layouts = br#"{"schema_version":2,"local":true}"#;
        let local_settings = br#"{"local_settings":true}"#;
        let local_app_ron = b"local-app-ron";
        fs::write(dst.join("layouts.json"), local_layouts).unwrap();
        fs::write(dst.join("settings.json"), local_settings).unwrap();
        fs::write(dst.join("app.ron"), local_app_ron).unwrap();
        {
            let f = File::create(&crafted_zip).unwrap();
            let mut zw = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("nuclide.json", opts).unwrap();
            zw.write_all(b"{\"imported\":true}").unwrap();
            zw.start_file("layouts.json", opts).unwrap();
            zw.write_all(b"{\"schema_version\":2,\"overwritten\":true}")
                .unwrap();
            zw.start_file("sub/layouts.json", opts).unwrap();
            zw.write_all(b"nested-layouts").unwrap();
            zw.start_file("sub\\layouts.json", opts).unwrap();
            zw.write_all(b"backslash-layouts").unwrap();
            zw.start_file(".layouts.json.999.tmp", opts).unwrap();
            zw.write_all(b"stale-tmp").unwrap();
            zw.start_file(".app.ron.999.tmp", opts).unwrap();
            zw.write_all(b"stale-app-ron-tmp").unwrap();
            zw.start_file("settings.json", opts).unwrap();
            zw.write_all(b"{\"overwritten\":true}").unwrap();
            zw.start_file("app.ron", opts).unwrap();
            zw.write_all(b"overwritten").unwrap();
            zw.finish().unwrap();
        }

        unzip_library(&crafted_zip, &dst).unwrap();

        assert_eq!(
            fs::read(dst.join("nuclide.json")).unwrap(),
            b"{\"imported\":true}"
        );
        assert_eq!(fs::read(dst.join("layouts.json")).unwrap(), local_layouts);
        assert_eq!(fs::read(dst.join("settings.json")).unwrap(), local_settings);
        assert_eq!(fs::read(dst.join("app.ron")).unwrap(), local_app_ron);
        assert!(!dst.join("sub").join("layouts.json").exists());
        assert!(!dst.join(".layouts.json.999.tmp").exists());
        assert!(!dst.join(".app.ron.999.tmp").exists());

        drop(fs::remove_dir_all(&dir));
    }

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
