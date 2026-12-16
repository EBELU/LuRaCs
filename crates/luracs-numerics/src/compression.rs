//! Byte-level codecs for spectrum data.
//!
//! - [`compress_spectrum`] / [`decompress_spectrum`]: zlib (RFC 1950), level 6
//! - [`encode_base64`] / [`decode_base64`]: standard Base64 (RFC 4648)
//! - [`zip_files`]: bundle a set of files into a deflate-compressed zip archive
//!
//! Byte-order invariant: `u32` counts are serialized in **little-endian** order.
//! On `x86_64` and `ARM64` this matches native `NumPy` `uint32` buffers while
//! remaining safe to round-trip across architectures.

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

/// Errors returned by spectrum compression, Base64, and zip codecs.
#[derive(Debug, Error)]
pub enum CompressionError {
    /// Underlying filesystem or stream I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Input string is not valid standard Base64.
    #[error("base64 decode error: {0}")]
    Base64(#[from] base64::DecodeError),

    /// Zip archive creation or entry writing failure.
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),

    /// Decompressed byte buffer is shorter than `channels * 4` bytes.
    #[error(
        "decompressed buffer is {actual} bytes but {channels} u32 channels \
         need {needed} bytes"
    )]
    DecompressedTooShort {
        /// Number of bytes produced by zlib decompression.
        actual: usize,
        /// Minimum number of bytes required (`channels * 4`).
        needed: usize,
        /// Requested number of `u32` channels.
        channels: usize,
    },

    /// Input path has no valid UTF-8 filename component for archive entry naming.
    #[error("path has no filename component: {0}")]
    NoFileName(String),
}

/// Convenience result alias for [`CompressionError`].
pub type CompressionResult<T> = std::result::Result<T, CompressionError>;

/// Compresses a `u32` count array with zlib at compression level 6.
///
/// Counts are encoded in little-endian byte order prior to compression.
///
/// # Errors
///
/// Returns [`CompressionError::Io`] if the zlib encoder fails to write or finish.
pub fn compress_spectrum(counts: &[u32]) -> CompressionResult<Vec<u8>> {
    // INVARIANT: Wire payload is packed little-endian u32 counts (4 bytes/channel) in RFC 1950 zlib level-6 framing.
    let mut raw = Vec::with_capacity(counts.len() * 4);
    for c in counts {
        raw.extend_from_slice(&c.to_le_bytes());
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(&raw)?;
    Ok(encoder.finish()?)
}

/// Compresses an `f64` count array with zlib by converting each count to `u32`.
///
/// Uses Rust's saturating `as u32` cast: `NaN` and negative values become `0`,
/// and values above [`u32::MAX`] saturate. Unlike `NumPy`'s `astype(np.uint32)`,
/// negative counts do not wrap into the high unsigned range; integral in-range
/// counts round-trip identically.
///
/// # Errors
///
/// Returns [`CompressionError::Io`] if the underlying zlib encoder fails.
pub fn compress_spectrum_f64(counts: &[f64]) -> CompressionResult<Vec<u8>> {
    let converted: Vec<u32> = counts.iter().map(|&v| v as u32).collect();
    compress_spectrum(&converted)
}

/// Decompresses a zlib blob produced by [`compress_spectrum`] into `channel_count` `u32` counts.
///
/// Matches `NumPy`'s `np.frombuffer(raw, dtype=np.uint32, count=n)`: reads
/// exactly `channel_count` little-endian `u32` values and ignores trailing bytes.
///
/// # Errors
///
/// Returns [`CompressionError::Io`] if zlib decompression fails, or
/// [`CompressionError::DecompressedTooShort`] if the decompressed payload has
/// fewer than `channel_count * 4` bytes.
pub fn decompress_spectrum(blob: &[u8], channel_count: usize) -> CompressionResult<Vec<u32>> {
    let mut decoder = ZlibDecoder::new(blob);
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw)?;

    let needed = channel_count * 4;
    if raw.len() < needed {
        return Err(CompressionError::DecompressedTooShort {
            actual: raw.len(),
            needed,
            channels: channel_count,
        });
    }

    // NOTE: Slice to `..needed` so any trailing bytes beyond `channel_count * 4` are ignored.
    let mut out = Vec::with_capacity(channel_count);
    for chunk in raw[..needed].as_chunks::<4>().0 {
        out.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}

/// Encodes `bytes` using standard Base64 (RFC 4648).
pub fn encode_base64(bytes: &[u8]) -> String {
    BASE64.encode(bytes)
}

/// Decodes a standard Base64 (RFC 4648) string into raw bytes.
///
/// # Errors
///
/// Returns [`CompressionError::Base64`] if `text` is not valid standard Base64.
pub fn decode_base64(text: &str) -> CompressionResult<Vec<u8>> {
    Ok(BASE64.decode(text)?)
}

/// Bundles each file in `file_paths` into a single deflate-compressed zip archive at `zip_path`.
///
/// Each file is stored under its basename so passing absolute paths does not
/// create nested directories inside the archive.
///
/// # Errors
///
/// Returns:
/// - [`CompressionError::Io`] if creating `zip_path` or reading an input file fails.
/// - [`CompressionError::NoFileName`] if an input path has no valid UTF-8 filename component.
/// - [`CompressionError::Zip`] if writing or finalizing the zip archive fails.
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
