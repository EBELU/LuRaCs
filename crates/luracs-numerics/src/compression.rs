//! Byte-level codecs for spectrum count arrays and archive bundling.
//!
//! Provides zlib compression ([`compress_spectrum`] / [`decompress_spectrum`]) at
//! level 6, standard RFC 4648 Base64 encoding ([`encode_base64`] / [`decode_base64`]),
//! and deflate-compressed ZIP archive creation ([`zip_files`]).
//!
//! All `u32` channel counts are serialized in **little-endian** byte order so
//! compressed blobs round-trip deterministically across architectures.

use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Error returned by spectrum compression, Base64 decoding, or ZIP bundling.
#[derive(Debug, Error)]
pub enum CompressionError {
    /// Underlying filesystem or zlib stream I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Input text is not valid RFC 4648 standard Base64.
    #[error("base64 decode error: {0}")]
    Base64(#[from] base64::DecodeError),

    /// ZIP archive creation or entry-writing failure.
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),

    /// Decompressed byte buffer is shorter than the requested channel count requires.
    #[error(
        "decompressed buffer is {actual} bytes but {channels} u32 channels \
         need {needed} bytes"
    )]
    DecompressedTooShort {
        /// Number of bytes produced by zlib decompression.
        actual: usize,
        /// Minimum byte length required (`channels * 4`).
        needed: usize,
        /// Requested number of `u32` spectrum channels.
        channels: usize,
    },

    /// Input file path has no terminal filename component (e.g., `"/"`).
    #[error("path has no filename component: {0}")]
    NoFileName(String),
}

/// Convenience `Result` alias for [`CompressionError`].
pub type CompressionResult<T> = std::result::Result<T, CompressionError>;

/// Compresses a `u32` channel-count slice using RFC 1950 zlib at level 6.
///
/// Each channel count is encoded as 4 little-endian bytes before compression.
///
/// # Errors
///
/// Returns [`CompressionError::Io`] if writing to or finalizing the zlib stream fails.
pub fn compress_spectrum(counts: &[u32]) -> CompressionResult<Vec<u8>> {
    // INVARIANT: Wire format is packed little-endian u32 (4 bytes/channel) for
    // cross-architecture round-tripping and compatibility with little-endian hosts.
    let mut raw = Vec::with_capacity(counts.len() * 4);
    for c in counts {
        raw.extend_from_slice(&c.to_le_bytes());
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(&raw)?;
    Ok(encoder.finish()?)
}

/// Compresses an `f64` channel-count slice using RFC 1950 zlib at level 6.
///
/// Values are converted via Rust's saturating `as u32` cast: `NaN` and negative
/// values clamp to `0`, fractional parts truncate toward zero, and values above
/// [`u32::MAX`] saturate.
///
/// # Errors
///
/// Returns [`CompressionError::Io`] if writing to or finalizing the zlib stream fails.
pub fn compress_spectrum_f64(counts: &[f64]) -> CompressionResult<Vec<u8>> {
    let converted: Vec<u32> = counts.iter().map(|&v| v as u32).collect();
    compress_spectrum(&converted)
}

/// Decodes an RFC 4648 standard Base64 string into raw bytes.
///
/// # Errors
///
/// Returns [`CompressionError::Base64`] if `text` contains invalid Base64 characters
/// or malformed padding.
pub fn decode_base64(text: &str) -> CompressionResult<Vec<u8>> {
    Ok(BASE64.decode(text)?)
}

/// Decompresses a zlib blob into `channel_count` little-endian `u32` channel counts.
///
/// Reads exactly `channel_count` 4-byte values from the start of the inflated
/// stream and ignores any trailing bytes.
///
/// # Errors
///
/// - Returns [`CompressionError::Io`] if `blob` is not a valid zlib stream.
/// - Returns [`CompressionError::DecompressedTooShort`] if the inflated payload has
///   fewer than `channel_count * 4` bytes.
pub fn decompress_spectrum(blob: &[u8], channel_count: usize) -> CompressionResult<Vec<u32>> {
    let mut decoder = ZlibDecoder::new(blob);
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw)?;

    // INVARIANT: Framing requires exactly 4 little-endian bytes per channel;
    // any trailing bytes beyond `channel_count * 4` are ignored.
    let needed = channel_count * 4;
    if raw.len() < needed {
        return Err(CompressionError::DecompressedTooShort {
            actual: raw.len(),
            needed,
            channels: channel_count,
        });
    }

    let mut out = Vec::with_capacity(channel_count);
    for chunk in raw[..needed].as_chunks::<4>().0 {
        out.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}

/// Encodes raw bytes as an RFC 4648 standard Base64 ASCII string.
pub fn encode_base64(bytes: &[u8]) -> String {
    BASE64.encode(bytes)
}

/// Bundles `file_paths` into a single deflate-compressed ZIP archive at `zip_path`.
///
/// Each input file is stored under its basename so passing absolute paths does
/// not create nested directory entries inside the archive.
///
/// # Errors
///
/// - Returns [`CompressionError::NoFileName`] if any input path lacks a valid UTF-8
///   terminal filename component.
/// - Returns [`CompressionError::Io`] if creating `zip_path` or reading an input file fails.
/// - Returns [`CompressionError::Zip`] if writing or finalizing the ZIP archive fails.
pub fn zip_files<P, Q>(
    file_paths: impl IntoIterator<Item = P>,
    zip_path: Q,
) -> CompressionResult<()>
where
    P: AsRef<Path>,
    Q: AsRef<Path>,
{
    let file = File::create(zip_path.as_ref())?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for path in file_paths {
        let path = path.as_ref();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CompressionError::NoFileName(path.display().to_string()))?;

        zip.start_file(name, options)?;
        let mut f = BufReader::new(File::open(path)?);
        std::io::copy(&mut f, &mut zip)?;
    }

    zip.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_spectrum_zlib_and_base64_roundtrip() {
        let counts = vec![0u32, 42, 1000, u32::MAX];
        let blob = compress_spectrum(&counts).unwrap();
        let decoded = decompress_spectrum(&blob, counts.len()).unwrap();
        assert_eq!(decoded, counts);

        let f64_counts = vec![0.0, 42.9, -5.0, 1000.0];
        let blob2 = compress_spectrum_f64(&f64_counts).unwrap();
        let decoded2 = decompress_spectrum(&blob2, f64_counts.len()).unwrap();
        assert_eq!(decoded2, vec![0, 42, 0, 1000]);

        // Too short error
        let err = decompress_spectrum(&blob, counts.len() + 1).unwrap_err();
        assert!(matches!(err, CompressionError::DecompressedTooShort { .. }));

        // Base64
        let b64 = encode_base64(b"hello world");
        assert_eq!(decode_base64(&b64).unwrap(), b"hello world");
        assert!(decode_base64("!!!invalid!!!").is_err());
    }

    #[test]
    fn test_zip_files_roundtrip_and_no_filename() {
        let dir = std::env::temp_dir().join("luracs_test_zip");
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("a.txt");
        let f2 = dir.join("b.txt");
        let zip_path = dir.join("out.zip");
        std::fs::write(&f1, b"alpha").unwrap();
        std::fs::write(&f2, b"beta").unwrap();

        zip_files([&f1, &f2], &zip_path).unwrap();
        assert!(zip_path.exists());

        // Path with no filename component ("/")
        let err = zip_files([Path::new("/")], &zip_path).unwrap_err();
        assert!(matches!(err, CompressionError::NoFileName(_)));

        drop(std::fs::remove_dir_all(&dir));
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_compress_decompress_spectrum_round_trip(
                counts in prop::collection::vec(0_u32..1_000_000_u32, 0..256)
            ) {
                let blob = compress_spectrum(&counts).unwrap();
                let back = decompress_spectrum(&blob, counts.len()).unwrap();
                prop_assert_eq!(back, counts);
            }

            #[test]
            fn prop_base64_round_trip(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
                let b64 = encode_base64(&bytes);
                let back = decode_base64(&b64).unwrap();
                prop_assert_eq!(back, bytes);
            }
        }
    }
}
