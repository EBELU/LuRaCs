//! File-backed `pmtiles-local://` custom URI scheme handler and `PMTiles` v3 header prober.
//!
//! Serves HTTP `OPTIONS`, `HEAD`, and `Range` (`206 Partial Content`) requests from
//! `<app_data_dir>/pmtiles/` with path-traversal protection and a 16 MiB per-range cap.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::http::{Method, Request, Response, StatusCode, Uri, header, response::Builder};

// NOTE: Cap each Range/GET response at 16 MiB to bound WebView IPC memory on mobile.
const MAX_PMTILES_RANGE_BYTES: u64 = 16 * 1024 * 1024;
const EXPOSE_HEADERS: &str = "Content-Range, Content-Length, Accept-Ranges";
const PMTILES_V3_MAGIC: &[u8; 8] = b"PMTiles\x03";
const PMTILES_V3_HEADER_LEN: usize = 127;

/// Parsed header metadata from a local `PMTiles` v3 archive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PmtilesHeaderInfoDto {
    /// Archive filename relative to the `pmtiles/` directory.
    pub name: String,
    /// Total archive file size in bytes.
    pub size_bytes: u64,
    /// `PMTiles` specification version byte (3 for v3).
    pub spec_version: u8,
    /// Raw tile-type enum byte from header offset 99.
    pub tile_type_code: u8,
    /// Decoded tile format string (`"mvt"`, `"png"`, `"jpeg"`, `"webp"`, `"avif"`, `"mlt"`, or `"unknown"`).
    pub tile_format: String,
    /// High-level tile category (`"vector"`, `"raster"`, or `"unknown"`).
    pub kind: String,
    /// Whether the archive contains vector tiles (`mvt` or `mlt`).
    pub is_vector: bool,
    /// Whether the archive contains raster tiles (`png`, `jpeg`, `webp`, or `avif`).
    pub is_raster: bool,
    /// Minimum zoom level encoded in the header.
    pub min_zoom: u8,
    /// Maximum zoom level encoded in the header.
    pub max_zoom: u8,
    /// Geographic bounding box `[min_lon, min_lat, max_lon, max_lat]` in WGS84 degrees, if valid.
    pub bounds: Option<[f64; 4]>,
    /// Default map center `[lon, lat, zoom]` in WGS84 degrees and zoom level, if valid.
    pub center: Option<[f64; 3]>,
}

/// Resolves a single safe archive filename directly inside `pmtiles_dir`.
///
/// Rejects empty names, directory separators, colons, null bytes, and `.`/`..` segments.
///
/// # Errors
///
/// Returns an error message if `name` fails filename validation.
pub fn resolve_safe_filename(pmtiles_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        return Err(format!("invalid PMTiles archive filename: {name:?}"));
    }
    Ok(pmtiles_dir.join(trimmed))
}

/// Probes a `PMTiles` v3 archive header at `path` and returns its decoded metadata.
///
/// Reads the 127-byte v3 header (magic `PMTiles\x03`, tile type at byte 99, zoom
/// bounds at bytes `100..102`, and WGS84 bounds/center at bytes `102..127`).
///
/// # Errors
///
/// Returns an error message if the file cannot be opened, stat'd, or read, or if it
/// does not begin with a valid `PMTiles` v3 header.
pub fn probe_pmtiles_file(path: &Path, name: &str) -> Result<PmtilesHeaderInfoDto, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("failed to open PMTiles archive '{name}': {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to stat PMTiles archive '{name}': {e}"))?;
    let size_bytes = meta.len();

    let mut header = [0u8; PMTILES_V3_HEADER_LEN];
    let mut read_total = 0usize;
    while read_total < PMTILES_V3_HEADER_LEN {
        match file.read(&mut header[read_total..]) {
            Ok(0) => break,
            Ok(n) => read_total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(format!("failed to read PMTiles header for '{name}': {e}"));
            }
        }
    }

    if read_total < 102 || &header[..8] != PMTILES_V3_MAGIC {
        return Err(format!(
            "archive '{name}' does not have a valid PMTiles v3 header"
        ));
    }

    let spec_version = header[7];
    let tile_type_code = header[99];
    let (tile_format, kind, is_vector, is_raster) = match tile_type_code {
        1 => ("mvt", "vector", true, false),
        2 => ("png", "raster", false, true),
        3 => ("jpeg", "raster", false, true),
        4 => ("webp", "raster", false, true),
        5 => ("avif", "raster", false, true),
        6 => ("mlt", "vector", true, false),
        _ => ("unknown", "unknown", false, false),
    };

    let min_zoom = header[100];
    let max_zoom = header[101];

    let (bounds, center) = if read_total >= PMTILES_V3_HEADER_LEN {
        let i32_at = |offset: usize| -> i32 {
            let mut arr = [0u8; 4];
            arr.copy_from_slice(&header[offset..offset + 4]);
            i32::from_le_bytes(arr)
        };
        // NOTE: PMTiles v3 stores WGS84 bounds/center as signed 1e-7 degree integers (bytes 102..127).
        let min_lon = f64::from(i32_at(102)) * 1e-7;
        let min_lat = f64::from(i32_at(106)) * 1e-7;
        let max_lon = f64::from(i32_at(110)) * 1e-7;
        let max_lat = f64::from(i32_at(114)) * 1e-7;
        let center_zoom = f64::from(header[118]);
        let center_lon = f64::from(i32_at(119)) * 1e-7;
        let center_lat = f64::from(i32_at(123)) * 1e-7;
        let valid_bounds = (-180.0..=180.0).contains(&min_lon)
            && (-180.0..=180.0).contains(&max_lon)
            && (-90.0..=90.0).contains(&min_lat)
            && (-90.0..=90.0).contains(&max_lat)
            && min_lon <= max_lon
            && min_lat <= max_lat;
        let valid_center = (-180.0..=180.0).contains(&center_lon)
            && (-90.0..=90.0).contains(&center_lat)
            && (0.0..=24.0).contains(&center_zoom);
        (
            valid_bounds.then_some([min_lon, min_lat, max_lon, max_lat]),
            valid_center.then_some([center_lon, center_lat, center_zoom]),
        )
    } else {
        (None, None)
    };

    Ok(PmtilesHeaderInfoDto {
        name: name.to_string(),
        size_bytes,
        spec_version,
        tile_type_code,
        tile_format: tile_format.to_string(),
        kind: kind.to_string(),
        is_vector,
        is_raster,
        min_zoom,
        max_zoom,
        bounds,
        center,
    })
}

/// Removes the legacy synthetic `sample.pmtiles` test stub if present in `pmtiles_dir`.
///
/// Leaves any real user-imported `sample.pmtiles` untouched by checking for the legacy magic prefix.
pub fn remove_legacy_sample_pmtiles(pmtiles_dir: &Path) {
    let sample = pmtiles_dir.join("sample.pmtiles");
    let Ok(mut file) = std::fs::File::open(&sample) else {
        return;
    };
    const LEGACY_STUB_MAGIC: &[u8] = b"PMTiles\x03luracs-file-backed-range-ok";
    let mut prefix = [0u8; 35];
    if file.read_exact(&mut prefix).is_ok() && &prefix[..LEGACY_STUB_MAGIC.len()] == LEGACY_STUB_MAGIC
    {
        if let Err(e) = std::fs::remove_file(&sample) {
            tracing::warn!(path = %sample.display(), error = %e, "Failed to remove legacy sample.pmtiles stub");
        } else {
            tracing::info!(path = %sample.display(), "Removed legacy synthetic sample.pmtiles stub");
        }
    }
}

/// Ensures a small file-backed `sample.pmtiles` exists in `pmtiles_dir` for
/// offline Range-request unit tests.
#[cfg(test)]
pub fn ensure_sample_pmtiles(pmtiles_dir: &Path) {
    if let Err(e) = std::fs::create_dir_all(pmtiles_dir) {
        tracing::warn!(dir = %pmtiles_dir.display(), error = %e, "Failed to create pmtiles dir");
    }
    let sample = pmtiles_dir.join("sample.pmtiles");
    if !sample.exists() {
        let mut buf = vec![0u8; 4096];
        let header = b"PMTiles\x03luracs-file-backed-range-ok";
        buf[..header.len()].copy_from_slice(header);
        for (i, byte) in buf[header.len()..].iter_mut().enumerate() {
            *byte = (i % 251) as u8;
        }
        if let Err(e) = std::fs::write(&sample, &buf) {
            tracing::warn!(path = %sample.display(), error = %e, "Failed to write sample.pmtiles");
        } else {
            tracing::debug!(path = %sample.display(), "Created sample.pmtiles");
        }
    }
}

/// Sanitizes an imported `PMTiles` filename to ASCII `[A-Za-z0-9._-]`, falling back to `"imported.pmtiles"`.
pub fn sanitize_archive_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "imported.pmtiles".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Parses an HTTP `Range: bytes=start-end` header into inclusive `(start, end)` byte bounds.
///
/// Returns `None` if `range_header` is malformed, `total_len == 0`, or the range is unsatisfiable.
///
/// # Examples
///
/// ```
/// use luracs_mobile_lib::pmtiles::parse_byte_range;
///
/// assert_eq!(parse_byte_range("bytes=0-99", 1000), Some((0, 99)));
/// assert_eq!(parse_byte_range("bytes=-50", 1000), Some((950, 999)));
/// assert_eq!(parse_byte_range("bytes=1000-1005", 1000), None);
/// ```
pub fn parse_byte_range(range_header: &str, total_len: u64) -> Option<(u64, u64)> {
    let spec = range_header.strip_prefix("bytes=")?;
    // NOTE: Only single byte ranges are served (PMTiles clients never request multipart ranges);
    // end is clamped to `total_len - 1` per RFC 9110.
    let first_range = spec.split(',').next()?.trim();
    let (start_str, end_str) = first_range.split_once('-')?;

    if total_len == 0 {
        return None;
    }

    if start_str.is_empty() {
        let suffix: u64 = end_str.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }

    let start: u64 = start_str.parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_str.is_empty() {
        total_len - 1
    } else {
        end_str.parse::<u64>().ok()?.min(total_len - 1)
    };

    if end < start {
        return None;
    }
    Some((start, end))
}

fn percent_decode_segment(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Resolves a `pmtiles-local://` URI to a safe filesystem path under `pmtiles_dir`.
///
/// Percent-decodes each segment and returns `None` on empty paths or traversal attempts.
pub fn resolve_pmtiles_path(pmtiles_dir: &Path, uri: &Uri) -> Option<PathBuf> {
    let raw_path = uri.path().trim_start_matches('/');
    let rel = if !raw_path.is_empty() {
        raw_path
    } else {
        let host = uri.host()?;
        if host.eq_ignore_ascii_case("localhost")
            || host.eq_ignore_ascii_case("pmtiles-local.localhost")
        {
            return None;
        }
        host
    };

    // INVARIANT: Sandbox resolved paths strictly beneath `pmtiles_dir`; percent-decode each
    // segment before rejecting `.`, `..`, separators, `:`, and NUL to block encoded traversal.
    let mut out = pmtiles_dir.to_path_buf();
    let mut pushed = false;
    for raw_part in rel.split('/') {
        let part = percent_decode_segment(raw_part)?;
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains('/')
            || part.contains('\\')
            || part.contains(':')
            || part.contains('\0')
        {
            return None;
        }
        out.push(&part);
        pushed = true;
    }
    pushed.then_some(out)
}

fn text_response(status: StatusCode, body: impl Into<Vec<u8>>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(body.into())
        .expect("valid HTTP response")
}

fn binary_response_builder(status: StatusCode) -> Builder {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, EXPOSE_HEADERS)
}

/// Handles a `pmtiles-local://` URI scheme request against `pmtiles_dir`.
///
/// Supports HTTP `OPTIONS` preflight, `HEAD` metadata, `GET` with `Range` (`206 Partial Content`),
/// and full `GET` capped at 16 MiB.
///
/// # Panics
///
/// Panics if constructing an HTTP response with static headers fails (infallible in practice).
pub fn handle_request(pmtiles_dir: &Path, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() == Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .header(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                "Range, If-Match, Cache-Control, Pragma",
            )
            .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, EXPOSE_HEADERS)
            .body(Vec::new())
            .expect("valid HTTP response");
    }

    let Some(file_path) = resolve_pmtiles_path(pmtiles_dir, request.uri()) else {
        return text_response(
            StatusCode::NOT_FOUND,
            b"pmtiles-local: invalid or missing archive path".as_slice(),
        );
    };

    let Ok(mut file) = std::fs::File::open(&file_path) else {
        return text_response(
            StatusCode::NOT_FOUND,
            format!("pmtiles-local: archive not found: {}", file_path.display()).into_bytes(),
        );
    };

    let Ok(meta) = file.metadata() else {
        return text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            b"pmtiles-local: failed to stat archive".as_slice(),
        );
    };
    let total_len = meta.len();

    if request.method() == Method::HEAD {
        return binary_response_builder(StatusCode::OK)
            .header(header::CONTENT_LENGTH, total_len.to_string())
            .body(Vec::new())
            .expect("valid HTTP response");
    }

    if let Some(range_val) = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
    {
        match parse_byte_range(range_val, total_len) {
            Some((start, raw_end)) => {
                let end = raw_end.min(start.saturating_add(MAX_PMTILES_RANGE_BYTES - 1));
                let len = (end - start + 1) as usize;
                let mut slice = vec![0u8; len];
                if file.seek(SeekFrom::Start(start)).is_err()
                    || file.read_exact(&mut slice).is_err()
                {
                    return text_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        b"pmtiles-local: failed to read byte range".as_slice(),
                    );
                }

                return binary_response_builder(StatusCode::PARTIAL_CONTENT)
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total_len}"),
                    )
                    .header(header::CONTENT_LENGTH, slice.len().to_string())
                    .body(slice)
                    .expect("valid HTTP response");
            }
            None => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{total_len}"))
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, EXPOSE_HEADERS)
                    .body(Vec::new())
                    .expect("valid HTTP response");
            }
        }
    }

    let read_len = total_len.min(MAX_PMTILES_RANGE_BYTES) as usize;
    let mut body = vec![0u8; read_len];
    if file.read_exact(&mut body).is_err() {
        return text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            b"pmtiles-local: failed to read archive".as_slice(),
        );
    }

    binary_response_builder(StatusCode::OK)
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .body(body)
        .expect("valid HTTP response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn make_temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "luracs-mobile-pmtiles-test-{}-{}-{}",
            label,
            std::process::id(),
            id
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn parse_byte_range_handles_standard_open_suffix_and_clamping() {
        assert_eq!(parse_byte_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_byte_range("bytes=100-", 1000), Some((100, 999)));
        assert_eq!(parse_byte_range("bytes=-50", 1000), Some((950, 999)));
        assert_eq!(parse_byte_range("bytes=-5000", 1000), Some((0, 999)));
        assert_eq!(parse_byte_range("bytes=500-9999", 1000), Some((500, 999)));
        assert_eq!(parse_byte_range("bytes=10-20, 30-40", 1000), Some((10, 20)));
    }

    #[test]
    fn parse_byte_range_rejects_invalid_and_unsatisfiable() {
        assert_eq!(parse_byte_range("bytes=0-0", 0), None);
        assert_eq!(parse_byte_range("bytes=-0", 1000), None);
        assert_eq!(parse_byte_range("bytes=1000-1005", 1000), None);
        assert_eq!(parse_byte_range("bytes=50-20", 1000), None);
        assert_eq!(parse_byte_range("items=0-10", 1000), None);
        assert_eq!(parse_byte_range("bytes=abc-def", 1000), None);
    }

    #[test]
    fn resolve_pmtiles_path_accepts_valid_uris_and_blocks_traversal() {
        let base = Path::new("/data/pmtiles");

        let uri: Uri = "pmtiles-local://localhost/sample.pmtiles".parse().unwrap();
        assert_eq!(
            resolve_pmtiles_path(base, &uri),
            Some(base.join("sample.pmtiles"))
        );

        let uri: Uri = "pmtiles-local://pmtiles-local.localhost/sub/map.pmtiles"
            .parse()
            .unwrap();
        assert_eq!(
            resolve_pmtiles_path(base, &uri),
            Some(base.join("sub").join("map.pmtiles"))
        );

        let uri: Uri = "pmtiles-local://sample.pmtiles".parse().unwrap();
        assert_eq!(
            resolve_pmtiles_path(base, &uri),
            Some(base.join("sample.pmtiles"))
        );

        for bad in [
            "pmtiles-local://localhost/",
            "pmtiles-local://pmtiles-local.localhost/",
            "pmtiles-local://localhost/../secret.pmtiles",
            "pmtiles-local://localhost/./sample.pmtiles",
            "pmtiles-local://localhost/a//b.pmtiles",
            "pmtiles-local://localhost/a:b.pmtiles",
        ] {
            let uri: Uri = bad.parse().unwrap();
            assert_eq!(
                resolve_pmtiles_path(base, &uri),
                None,
                "expected None for {bad}"
            );
        }
    }

    #[test]
    fn sanitize_archive_filename_cleans_unsafe_chars_and_falls_back() {
        assert_eq!(
            sanitize_archive_filename("my map (v1).pmtiles"),
            "my_map__v1_.pmtiles"
        );
        assert_eq!(sanitize_archive_filename("..hidden.."), "hidden");
        assert_eq!(sanitize_archive_filename("..."), "imported.pmtiles");
        assert_eq!(sanitize_archive_filename(""), "imported.pmtiles");
    }

    #[test]
    fn handle_request_serves_options_head_range_416_and_404() {
        let dir = make_temp_dir("handler");
        ensure_sample_pmtiles(&dir);

        // OPTIONS preflight
        let req = Request::builder()
            .method(Method::OPTIONS)
            .uri("pmtiles-local://localhost/sample.pmtiles")
            .body(Vec::new())
            .unwrap();
        let resp = handle_request(&dir, req);
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );

        // HEAD metadata
        let req = Request::builder()
            .method(Method::HEAD)
            .uri("pmtiles-local://localhost/sample.pmtiles")
            .body(Vec::new())
            .unwrap();
        let resp = handle_request(&dir, req);
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(header::CONTENT_LENGTH).unwrap(), "4096");
        assert!(resp.body().is_empty());

        // GET byte range (206)
        let req = Request::builder()
            .method(Method::GET)
            .uri("pmtiles-local://localhost/sample.pmtiles")
            .header(header::RANGE, "bytes=0-7")
            .body(Vec::new())
            .unwrap();
        let resp = handle_request(&dir, req);
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 0-7/4096"
        );
        assert_eq!(resp.body().as_slice(), b"PMTiles\x03");

        // Unsatisfiable range (416)
        let req = Request::builder()
            .method(Method::GET)
            .uri("pmtiles-local://localhost/sample.pmtiles")
            .header(header::RANGE, "bytes=9999-10000")
            .body(Vec::new())
            .unwrap();
        let resp = handle_request(&dir, req);
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            resp.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes */4096"
        );

        // Missing file (404)
        let req = Request::builder()
            .method(Method::GET)
            .uri("pmtiles-local://localhost/missing.pmtiles")
            .body(Vec::new())
            .unwrap();
        let resp = handle_request(&dir, req);
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_pmtiles_file_distinguishes_vector_mvt_and_raster_formats() {
        let dir = make_temp_dir("probe");

        let write_header = |name: &str, tile_type: u8, min_z: u8, max_z: u8| -> PathBuf {
            let mut buf = vec![0u8; 256];
            buf[..8].copy_from_slice(b"PMTiles\x03");
            buf[99] = tile_type;
            buf[100] = min_z;
            buf[101] = max_z;
            buf[102..106].copy_from_slice(&(115_000_000_i32).to_le_bytes()); // 11.5 deg
            buf[106..110].copy_from_slice(&(555_000_000_i32).to_le_bytes()); // 55.5 deg
            buf[110..114].copy_from_slice(&(128_000_000_i32).to_le_bytes()); // 12.8 deg
            buf[114..118].copy_from_slice(&(562_000_000_i32).to_le_bytes()); // 56.2 deg
            buf[118] = 10;
            buf[119..123].copy_from_slice(&(125_683_000_i32).to_le_bytes());
            buf[123..127].copy_from_slice(&(556_761_000_i32).to_le_bytes());
            let p = dir.join(name);
            std::fs::write(&p, &buf).unwrap();
            p
        };

        let mvt_path = write_header("vector.pmtiles", 1, 0, 14);
        let mvt = probe_pmtiles_file(&mvt_path, "vector.pmtiles").unwrap();
        assert_eq!(mvt.spec_version, 3);
        assert_eq!(mvt.tile_type_code, 1);
        assert_eq!(mvt.tile_format, "mvt");
        assert_eq!(mvt.kind, "vector");
        assert!(mvt.is_vector);
        assert!(!mvt.is_raster);
        assert_eq!(mvt.min_zoom, 0);
        assert_eq!(mvt.max_zoom, 14);
        let bounds = mvt.bounds.unwrap();
        assert!((bounds[0] - 11.5).abs() < 1e-6);
        assert!((bounds[3] - 56.2).abs() < 1e-6);

        for (fname, code, fmt) in [
            ("png.pmtiles", 2u8, "png"),
            ("jpg.pmtiles", 3u8, "jpeg"),
            ("webp.pmtiles", 4u8, "webp"),
        ] {
            let p = write_header(fname, code, 2, 16);
            let info = probe_pmtiles_file(&p, fname).unwrap();
            assert_eq!(info.tile_format, fmt);
            assert_eq!(info.kind, "raster");
            assert!(!info.is_vector);
            assert!(info.is_raster);
            assert_eq!(info.min_zoom, 2);
            assert_eq!(info.max_zoom, 16);
        }

        let bad_path = dir.join("not_pmtiles.bin");
        std::fs::write(&bad_path, b"not-a-pmtiles-archive").unwrap();
        assert!(probe_pmtiles_file(&bad_path, "not_pmtiles.bin").is_err());

        assert!(resolve_safe_filename(&dir, "vector.pmtiles").is_ok());
        assert!(resolve_safe_filename(&dir, "../outside.pmtiles").is_err());
        assert!(resolve_safe_filename(&dir, "sub/inside.pmtiles").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
