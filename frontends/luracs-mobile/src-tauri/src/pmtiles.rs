use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use tauri::http::{Method, Request, Response, StatusCode, Uri, header, response::Builder};

const MAX_PMTILES_RANGE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB safety cap per single HTTP range
const EXPOSE_HEADERS: &str = "Content-Range, Content-Length, Accept-Ranges";

/// Ensures a small file-backed `sample.pmtiles` exists in `pmtiles_dir` for
/// offline Range-request verification even before importing a real archive.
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

/// Parses an HTTP `Range: bytes=start-end` header into inclusive `(start, end)` bounds.
pub fn parse_byte_range(range_header: &str, total_len: u64) -> Option<(u64, u64)> {
    let spec = range_header.strip_prefix("bytes=")?;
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

    let mut out = pmtiles_dir.to_path_buf();
    let mut pushed = false;
    for part in rel.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains('\\')
            || part.contains(':')
            || part.contains('\0')
        {
            return None;
        }
        out.push(part);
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

/// Real file-backed URI scheme handler for `pmtiles-local://` supporting HTTP `HEAD`,
/// `OPTIONS`, and `Range` (`206 Partial Content`) reads against `<app_data_dir>/pmtiles/`.
pub fn handle_request(pmtiles_dir: &Path, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() == Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Range")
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
                if file.seek(SeekFrom::Start(start)).is_err() || file.read_exact(&mut slice).is_err()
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
        assert_eq!(
            parse_byte_range("bytes=10-20, 30-40", 1000),
            Some((10, 20))
        );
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
            assert_eq!(resolve_pmtiles_path(base, &uri), None, "expected None for {bad}");
        }
    }

    #[test]
    fn sanitize_archive_filename_cleans_unsafe_chars_and_falls_back() {
        assert_eq!(sanitize_archive_filename("my map (v1).pmtiles"), "my_map__v1_.pmtiles");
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
        assert_eq!(resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(), "*");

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
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes 0-7/4096");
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
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes */4096");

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
}
