//! Portable ZIP archiving and extraction for nuclide and instrument libraries.
//!
//! Backed by [`craft_zip`]: guards against Zip-Slip path traversal via
//! [`craft_zip::Archive::entry_name`] and [`craft_zip::has_traversal_component`],
//! enforces entry-count and decompression byte budgets via [`craft_zip::Limits`],
//! skips symlinks on export, and excludes machine-local configuration and UI state
//! files (`config.toml`, `config.toml.bak`, `settings.json`, `app.ron`, `layouts.json`, and their atomic temp files).

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};

use craft_zip::{Archive, Compression, Limits, Writer};
use thiserror::Error;
use walkdir::WalkDir;

const MAX_LIBRARY_ENTRIES: u64 = 100_000;
const MAX_LIBRARY_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_LIBRARY_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const LIBRARY_LIMITS: Limits = Limits {
    max_entries: MAX_LIBRARY_ENTRIES,
    max_total_bytes: MAX_LIBRARY_TOTAL_BYTES,
};

/// Errors returned while archiving or extracting a library ZIP.
#[derive(Debug, Error)]
pub enum LibraryZipError {
    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// Canonicalized file path unexpectedly fell outside the library root.
    #[error("path is not under library root: {0}")]
    NotUnderRoot(PathBuf),

    /// Archive entry failed Zip-Slip containment validation.
    #[error("refusing to extract entry {entry:?}: {reason}")]
    UnsafeEntry {
        /// Raw archive member name that was rejected.
        entry: String,
        /// Human-readable reason the entry was rejected.
        reason: &'static str,
    },

    /// Directory traversal error while walking the library tree.
    #[error("directory walk error: {0}")]
    Walk(#[from] walkdir::Error),

    /// ZIP container read/write error.
    #[error("zip error: {0}")]
    Zip(#[from] craft_zip::Error),
}

/// Convenience result alias for library ZIP operations.
pub type LibraryZipResult<T> = Result<T, LibraryZipError>;

/// Returns `true` for machine-local configuration / UI state files (and their
/// atomic-write temp files) that must never be bundled into portable data
/// library archives or overwritten when importing a library ZIP.
fn is_machine_local_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|file_name| file_name.to_str()) else {
        return false;
    };
    matches!(
        name,
        "config.toml"
            | "config.toml.bak"
            | ".config.toml.lock"
            | "settings.json"
            | "app.ron"
            | "layouts.json"
    ) || (name.starts_with("config.broken-") && name.strip_suffix(".toml").is_some())
        || (name.starts_with(".config.toml.") && name.strip_suffix(".tmp").is_some())
        || (name.starts_with(".layouts.json.") && name.strip_suffix(".tmp").is_some())
        || (name.starts_with(".settings.json.") && name.strip_suffix(".tmp").is_some())
        || (name.starts_with(".app.ron.") && name.strip_suffix(".tmp").is_some())
        || name == "app.ron.tmp"
}

/// Extracts a library archive into `library_path`, creating it if missing.
///
/// Existing files with matching names are overwritten, except machine-local
/// configuration and UI state files (`config.toml`, `config.toml.bak`,
/// `settings.json`, `app.ron`, `layouts.json`, and their atomic `.tmp` files),
/// which are skipped to preserve local state.
///
/// # Errors
///
/// Returns [`LibraryZipError::UnsafeEntry`] if any archive entry escapes
/// `library_path` (Zip-Slip) or is a symbolic link, [`LibraryZipError::Zip`] if
/// the archive is malformed or exceeds safety budgets, or [`LibraryZipError::Io`]
/// on filesystem errors.
pub fn unzip_library<P: AsRef<Path>, Q: AsRef<Path>>(
    zip_file: P,
    library_path: Q,
) -> LibraryZipResult<()> {
    let library_path = library_path.as_ref();
    fs::create_dir_all(library_path)?;

    let zip_path = zip_file.as_ref();
    let bytes = fs::read(zip_path)?;
    let mut archive = Archive::open(&bytes, LIBRARY_LIMITS)?;
    let entry_count = archive.len();

    for idx in 0..entry_count {
        let Some(raw_name) = archive.raw_entry_name(idx)? else {
            continue;
        };

        // INVARIANT: Zip-Slip defense — `craft_zip::Archive::entry_name` rejects
        // absolute paths, `..` traversal components, drive prefixes, and NUL bytes.
        let Some(safe_name) = archive.entry_name(idx)? else {
            return Err(LibraryZipError::UnsafeEntry {
                entry: raw_name,
                reason: "path escapes the archive root",
            });
        };

        if archive.entry_is_symlink(idx)? == Some(true) {
            return Err(LibraryZipError::UnsafeEntry {
                entry: raw_name,
                reason: "symbolic links are not permitted",
            });
        }

        // Normalize Windows-style separators so `sub\layouts.json` is recognized
        // consistently across Unix and Windows hosts.
        let safe_rel = PathBuf::from(safe_name.replace('\\', "/"));

        if is_machine_local_file(&safe_rel) {
            continue;
        }

        let out_path = library_path.join(&safe_rel);

        if archive.entry_is_dir(idx)? == Some(true) {
            fs::create_dir_all(&out_path)?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let Some(data) = archive.read_index(idx, MAX_LIBRARY_ENTRY_BYTES)? else {
            continue;
        };
        fs::write(&out_path, &data)?;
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
/// Skips machine-local config/UI files (`config.toml`, `config.toml.bak`,
/// `settings.json`, `app.ron`, `layouts.json`, and their atomic `.tmp` files),
/// top-level runtime/bundled directories (`resources`, `cache`, `pmtiles`),
/// directories, and symlinks.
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
pub fn zip_library<P: AsRef<Path>, Q: AsRef<Path>>(
    library_path: P,
    output_file: Q,
) -> LibraryZipResult<()> {
    let library_path = library_path.as_ref().canonicalize()?;

    let out_path = output_file.as_ref();
    let out = File::create(out_path)?;
    let mut zip = Writer::to_writer(out);
    let mut file_count = 0_usize;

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
            .map_err(|_strip_err| LibraryZipError::NotUnderRoot(path.to_path_buf()))?;

        // NOTE: Exclude top-level runtime/bundled directories that may share
        // the consolidated base directory alongside user libraries.
        if matches!(
            rel.components().next(),
            Some(Component::Normal(seg)) if matches!(seg.to_str(), Some("resources" | "cache" | "pmtiles"))
        ) {
            continue;
        }

        // INVARIANT: ZIP specification mandates forward-slash separators and
        // relative paths; filtering to `Component::Normal` strips any root or
        // parent-dir segments.
        let arcname = rel
            .components()
            .filter_map(|comp| match comp {
                Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
                Component::CurDir
                | Component::ParentDir
                | Component::RootDir
                | Component::Prefix(_) => None,
            })
            .collect::<Vec<_>>()
            .join("/");

        if arcname.is_empty() {
            continue;
        }

        zip.add_with(&arcname, Compression::Deflated, |writer_out| {
            let mut file = File::open(path)?;
            io::copy(&mut file, writer_out)?;
            Ok(())
        })?;
        file_count = file_count.saturating_add(1);
    }

    zip.finish_into()?.flush()?;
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

    /// Builds a minimal valid stored ZIP archive with a single raw entry name
    /// (bypassing `craft_zip::Writer`'s own traversal rejection) so Zip-Slip
    /// extraction defenses can be tested directly.
    fn make_raw_stored_zip(name: &str, data: &[u8]) -> Vec<u8> {
        let crc = crc32_ieee(data);
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).expect("entry name fits u16");
        let data_len = u32::try_from(data.len()).expect("entry data fits u32");

        let mut buf = Vec::new();
        // Local file header
        buf.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        buf.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        buf.extend_from_slice(&0_u16.to_le_bytes()); // flags
        buf.extend_from_slice(&0_u16.to_le_bytes()); // method = Stored
        buf.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        buf.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(data);

        let cd_offset = u32::try_from(buf.len()).expect("cd offset fits u32");
        // Central directory header
        buf.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        buf.extend_from_slice(&20_u16.to_le_bytes()); // version made by
        buf.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        buf.extend_from_slice(&0_u16.to_le_bytes()); // flags
        buf.extend_from_slice(&0_u16.to_le_bytes()); // method = Stored
        buf.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        buf.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        buf.extend_from_slice(&0_u16.to_le_bytes()); // comment len
        buf.extend_from_slice(&0_u16.to_le_bytes()); // disk start
        buf.extend_from_slice(&0_u16.to_le_bytes()); // internal attrs
        buf.extend_from_slice(&0_u32.to_le_bytes()); // external attrs
        buf.extend_from_slice(&0_u32.to_le_bytes()); // local header offset
        buf.extend_from_slice(name_bytes);

        let cd_size = u32::try_from(buf.len())
            .expect("buffer length fits u32")
            .saturating_sub(cd_offset);
        // End of central directory record
        buf.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        buf.extend_from_slice(&0_u16.to_le_bytes()); // disk number
        buf.extend_from_slice(&0_u16.to_le_bytes()); // cd start disk
        buf.extend_from_slice(&1_u16.to_le_bytes()); // entries on disk
        buf.extend_from_slice(&1_u16.to_le_bytes()); // total entries
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_offset.to_le_bytes());
        buf.extend_from_slice(&0_u16.to_le_bytes()); // comment len
        buf
    }

    fn crc32_ieee(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0_u32..8_u32 {
                let mask = (crc & 1_u32).wrapping_neg();
                crc = (crc >> 1_u32) ^ (0xEDB8_8320_u32 & mask);
            }
        }
        !crc
    }

    #[test]
    fn unzip_library_rejects_zip_slip_traversal_entries() {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_lib_zip_slip_{}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        let dst = dir.join("dst_lib");
        fs::create_dir_all(&dir).unwrap();
        let evil_zip = dir.join("evil.zip");
        fs::write(&evil_zip, make_raw_stored_zip("../escape.txt", b"pwn")).unwrap();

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
        drop(fs::remove_dir_all(&dir));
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
        fs::write(src.join("config.toml"), b"schema_version = 1\n").unwrap();
        fs::write(src.join("config.toml.bak"), b"schema_version = 1\n").unwrap();
        fs::write(src.join(".config.toml.lock"), b"").unwrap();
        fs::write(src.join("config.broken-12345.toml"), b"broken").unwrap();

        // 1. Export must exclude layouts.json and atomic temp files.
        zip_library(&src, &exported_zip).unwrap();
        {
            let bytes = fs::read(&exported_zip).unwrap();
            let archive = Archive::open(&bytes, LIBRARY_LIMITS).unwrap();
            let names: Vec<_> = archive.names().map(std::borrow::Cow::into_owned).collect();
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
            let mut zw = Writer::new();
            zw.add("nuclide.json", b"{\"imported\":true}", Compression::Stored)
                .unwrap();
            zw.add(
                "layouts.json",
                b"{\"schema_version\":2,\"overwritten\":true}",
                Compression::Stored,
            )
            .unwrap();
            zw.add("sub/layouts.json", b"nested-layouts", Compression::Stored)
                .unwrap();
            zw.add(
                "sub\\layouts.json",
                b"backslash-layouts",
                Compression::Stored,
            )
            .unwrap();
            zw.add(".layouts.json.999.tmp", b"stale-tmp", Compression::Stored)
                .unwrap();
            zw.add(
                ".app.ron.999.tmp",
                b"stale-app-ron-tmp",
                Compression::Stored,
            )
            .unwrap();
            zw.add(
                "settings.json",
                b"{\"overwritten\":true}",
                Compression::Stored,
            )
            .unwrap();
            zw.add("app.ron", b"overwritten", Compression::Stored)
                .unwrap();
            fs::write(&crafted_zip, zw.finish().unwrap()).unwrap();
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
        drop(fs::remove_dir_all(&dir));
        let src = dir.join("src_lib");
        let sub = src.join("sub");
        let dst = dir.join("dst_lib");
        let zip_path = dir.join("lib.zip");

        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(src.join("resources")).unwrap();
        fs::create_dir_all(src.join("cache")).unwrap();
        fs::create_dir_all(src.join("pmtiles")).unwrap();
        fs::write(src.join("nuclide.json"), b"{}").unwrap();
        fs::write(src.join("config.toml"), b"schema_version = 1\n").unwrap();
        fs::write(src.join("config.toml.bak"), b"schema_version = 1\n").unwrap();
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
        assert!(!dst.join("config.toml").exists());
        assert!(!dst.join("config.toml.bak").exists());
        assert!(!dst.join("settings.json").exists());
        assert!(!dst.join("app.ron").exists());
        assert!(!dst.join("resources").exists());
        assert!(!dst.join("cache").exists());
        assert!(!dst.join("pmtiles").exists());

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn unzip_library_handles_explicit_directory_entries_and_unix_mode() {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_lib_zip_dirs_{}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("with_dirs.zip");
        let dst = dir.join("out");

        {
            let mut zw = Writer::new();
            zw.add_directory("nested/empty_dir/").unwrap();
            zw.add("nested/file.txt", b"hello", Compression::Stored)
                .unwrap();
            fs::write(&zip_path, zw.finish().unwrap()).unwrap();
        }

        unzip_library(&zip_path, &dst).unwrap();
        assert!(dst.join("nested/empty_dir").is_dir());
        assert_eq!(
            fs::read_to_string(dst.join("nested/file.txt")).unwrap(),
            "hello"
        );

        drop(fs::remove_dir_all(&dir));
    }
}
