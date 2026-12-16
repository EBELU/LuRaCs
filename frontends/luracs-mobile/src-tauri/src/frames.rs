//! Tier-1 little-endian binary frame encoders for 1D spectra and 2D spectrograms,
//! plus ROI composite fit-curve evaluation for the mobile `WebView` plotters.

use luracs_core::RoiManager;
use luracs_core::spectrogram::{SpectrogramState, WrappedSpectrogramData};
use luracs_domain::Spectrum;
use luracs_numerics::polyval;
use ndarray::Array1;

use crate::dto::{FitGroupCurveDto, finite_or};

/// Wire format version byte written at offset 0 of every Tier-1 binary frame.
pub const BINARY_FRAME_VERSION: u8 = 1;

/// Spectrum frame flag bit 0: frame includes a `f32[channels]` background array.
pub const SPECTRUM_FLAG_HAS_BG: u8 = 0x01;
/// Spectrum frame flag bit 1: frame includes a `f32[channels]` x-axis energy/channel array.
pub const SPECTRUM_FLAG_HAS_X_AXIS: u8 = 0x02;
/// Spectrum frame flag bit 2: spectrum x-axis is energy-calibrated in keV.
pub const SPECTRUM_FLAG_CALIBRATED: u8 = 0x04;

/// Spectrogram frame flag bit 0: spectrogram acquisition is currently paused.
pub const SPECTROGRAM_FLAG_IS_PAUSED: u8 = 0x01;

/// Computes a deterministic 32-bit FNV-1a hash of `x_axis` and `calibrated`.
///
/// Used by spectrum frame subscribers to elide `x_kev` on subsequent frames when
/// the energy axis has not changed.
///
/// # Examples
///
/// ```
/// use luracs_mobile_lib::frames::compute_x_axis_hash;
/// use ndarray::array;
///
/// let x = array![0.0, 1.0, 2.0, 3.0];
/// assert_eq!(compute_x_axis_hash(&x, false), compute_x_axis_hash(&x, false));
/// assert_ne!(compute_x_axis_hash(&x, false), compute_x_axis_hash(&x, true));
/// ```
pub fn compute_x_axis_hash(x_axis: &Array1<f64>, calibrated: bool) -> u32 {
    // NOTE: 32-bit FNV-1a offset basis and prime; normalize -0.0 to +0.0 below so
    // numerically identical energy axes always produce the same hash.
    let mut hash: u32 = 0x811c_9dc5;
    let mut mix_byte = |b: u8| {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    };

    mix_byte(u8::from(calibrated));
    for b in (x_axis.len() as u32).to_le_bytes() {
        mix_byte(b);
    }
    for &v in x_axis {
        let bits = if v == 0.0 { 0u64 } else { v.to_bits() };
        for b in bits.to_le_bytes() {
            mix_byte(b);
        }
    }
    hash
}

/// Encodes a 1D [`Spectrum`] into a Tier-1 little-endian binary frame and returns `(bytes, x_axis_hash)`.
///
/// Wire layout:
/// `[u8 version=1, u8 flags (bit0=has_bg, bit1=has_x_axis, bit2=calibrated),
///  u16 name_len, utf8 name, u32 channels, f64 live_time_s, f64 real_time_s,
///  u64 total_counts, f64 bg_live_time_s, u64 bg_counts, u32 x_axis_hash,
///  f32[channels] fg_y, optional f32[channels] bg_y, optional f32[channels] x_kev]`.
pub fn encode_spectrum_frame(spectrum: &Spectrum, include_x_axis: bool) -> (Vec<u8>, u32) {
    let channels = spectrum.channels;
    let name_bytes = spectrum.name.as_bytes();
    let name_len = name_bytes.len().min(usize::from(u16::MAX));
    let name_slice = &name_bytes[..name_len];

    let has_bg = spectrum
        .background
        .as_ref()
        .is_some_and(|bg| bg.y_axis.len() == channels);
    let mut flags = 0u8;
    if has_bg {
        flags |= SPECTRUM_FLAG_HAS_BG;
    }
    if include_x_axis {
        flags |= SPECTRUM_FLAG_HAS_X_AXIS;
    }
    if spectrum.calibrated {
        flags |= SPECTRUM_FLAG_CALIBRATED;
    }

    let (live_time, real_time, total_counts) = match &spectrum.foreground {
        Some(fg) => {
            let lt = finite_or(fg.live_time, 0.0);
            let rt = finite_or(fg.real_time.unwrap_or(lt), lt);
            (lt, rt, fg.total_counts)
        }
        None => (0.0, 0.0, 0),
    };

    let (bg_live_time, bg_counts) = match &spectrum.background {
        Some(bg) if has_bg => (finite_or(bg.live_time, 0.0), bg.total_counts),
        _ => (0.0, 0),
    };

    let x_axis_hash = compute_x_axis_hash(&spectrum.x_axis, spectrum.calibrated);

    let float_arrays = 1usize + usize::from(has_bg) + usize::from(include_x_axis);
    let total_bytes =
        1 + 1 + 2 + name_slice.len() + 4 + 8 + 8 + 8 + 8 + 8 + 4 + float_arrays * channels * 4;
    let mut buf = Vec::with_capacity(total_bytes);

    // INVARIANT: All multi-byte fields are little-endian and match the WebView DataView
    // decoder offset-for-offset.
    buf.push(BINARY_FRAME_VERSION);
    buf.push(flags);
    buf.extend_from_slice(&(name_len as u16).to_le_bytes());
    buf.extend_from_slice(name_slice);
    buf.extend_from_slice(&(channels as u32).to_le_bytes());
    buf.extend_from_slice(&live_time.to_le_bytes());
    buf.extend_from_slice(&real_time.to_le_bytes());
    buf.extend_from_slice(&total_counts.to_le_bytes());
    buf.extend_from_slice(&bg_live_time.to_le_bytes());
    buf.extend_from_slice(&bg_counts.to_le_bytes());
    buf.extend_from_slice(&x_axis_hash.to_le_bytes());

    if let Some(fg) = &spectrum.foreground {
        for i in 0..channels {
            let v = fg.y_axis.get(i).copied().unwrap_or(0.0);
            let f = if v.is_finite() { v as f32 } else { 0.0 };
            buf.extend_from_slice(&f.to_le_bytes());
        }
    } else {
        for _ in 0..channels {
            buf.extend_from_slice(&0.0_f32.to_le_bytes());
        }
    }

    if has_bg && let Some(bg) = &spectrum.background {
        for i in 0..channels {
            let v = bg.y_axis.get(i).copied().unwrap_or(0.0);
            let f = if v.is_finite() { v as f32 } else { 0.0 };
            buf.extend_from_slice(&f.to_le_bytes());
        }
    }

    if include_x_axis {
        for i in 0..channels {
            let v = spectrum.x_axis.get(i).copied().unwrap_or(i as f64);
            let f = if v.is_finite() { v as f32 } else { i as f32 };
            buf.extend_from_slice(&f.to_le_bytes());
        }
    }

    (buf, x_axis_hash)
}

/// Encodes a 2D [`WrappedSpectrogramData`] snapshot into a Tier-1 little-endian binary frame.
///
/// Wire layout:
/// `[u8 version=1, u8 flags (bit0=is_paused), u16 name_len, utf8 name,
///  u32 n_rows, u32 channels, f64 save_interval_s, f64 total_dose_sv,
///  f64[n_rows] timestamps_s, f32[channels] x_kev, f32[n_rows * channels] waterfall]`.
pub fn encode_spectrogram_frame(data: &WrappedSpectrogramData) -> Vec<u8> {
    let mut flags = 0u8;
    if data.status == SpectrogramState::Paused {
        flags |= SPECTROGRAM_FLAG_IS_PAUSED;
    }

    let name_bytes = data.db_name.as_bytes();
    let name_len = name_bytes.len().min(usize::from(u16::MAX));
    let name_slice = &name_bytes[..name_len];

    let n_rows = data.spectrogram.len();
    let concat = data.concat.max(1);
    let channels = data
        .spectrogram
        .first()
        .map_or_else(|| data.spect_channels / concat, Array1::len);

    let save_interval = finite_or(data.save_interval, 1.0);
    // NOTE: `WrappedSpectrogramData::estimated_dose` is accumulated in µSv; convert to Sv.
    let total_dose_sv = finite_or(data.estimated_dose * 1e-6, 0.0);

    let total_bytes = 1
        + 1
        + 2
        + name_slice.len()
        + 4
        + 4
        + 8
        + 8
        + n_rows * 8
        + channels * 4
        + n_rows * channels * 4;
    let mut buf = Vec::with_capacity(total_bytes);

    // INVARIANT: All multi-byte fields are little-endian and match the WebView DataView
    // decoder offset-for-offset.
    buf.push(BINARY_FRAME_VERSION);
    buf.push(flags);
    buf.extend_from_slice(&(name_len as u16).to_le_bytes());
    buf.extend_from_slice(name_slice);
    buf.extend_from_slice(&(n_rows as u32).to_le_bytes());
    buf.extend_from_slice(&(channels as u32).to_le_bytes());
    buf.extend_from_slice(&save_interval.to_le_bytes());
    buf.extend_from_slice(&total_dose_sv.to_le_bytes());

    for r in 0..n_rows {
        let ts = data
            .timestamp_deque
            .get(r)
            .copied()
            .map_or(0.0, |v| finite_or(v, 0.0));
        buf.extend_from_slice(&ts.to_le_bytes());
    }

    for ch in 0..channels {
        let x_val = if data.calibration_coefficients.is_empty() {
            ch as f64
        } else {
            polyval(&data.calibration_coefficients, (ch * concat) as f64)
        };
        let xf = if x_val.is_finite() {
            x_val as f32
        } else {
            ch as f32
        };
        buf.extend_from_slice(&xf.to_le_bytes());
    }

    for row in &data.spectrogram {
        for ch in 0..channels {
            let v = row.get(ch).copied().unwrap_or(0.0);
            let vf = if v.is_finite() { v as f32 } else { 0.0 };
            buf.extend_from_slice(&vf.to_le_bytes());
        }
    }

    buf
}

/// Evaluates composite multi-Gaussian and polynomial background polylines per ROI fit group on `spectrum`.
///
/// Matches the desktop renderer in `frontends/luracs-egui/src/gui/widgets/spectrum_plot.rs`.
pub fn evaluate_fit_group_curves(
    spectrum: &Spectrum,
    roi_manager: &RoiManager,
    owned_spectrum: Option<&str>,
    is_cps: bool,
) -> Vec<FitGroupCurveDto> {
    roi_manager
        .evaluate_roi_group_curves(spectrum, owned_spectrum, is_cps)
        .into_iter()
        .map(|group| FitGroupCurveDto {
            spectrum: spectrum.name.clone(),
            x_min: finite_or(group.x_min, 0.0),
            x_max: finite_or(group.x_max, 0.0),
            x: group.x,
            gaussian_y: group
                .total_y
                .into_iter()
                .map(|v| finite_or(v, 0.0))
                .collect(),
            background_y: group.continuum_y.map(|vals| {
                vals.into_iter()
                    .map(|v| finite_or(v, 0.0))
                    .collect::<Vec<f64>>()
            }),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_core::NewRoi;
    use luracs_domain::SpectrumData;
    use std::collections::HashMap;

    fn read_u16_le(bytes: &[u8], off: usize) -> u16 {
        u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap())
    }

    fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
    }

    fn read_u64_le(bytes: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
    }

    fn read_f64_le(bytes: &[u8], off: usize) -> f64 {
        f64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
    }

    fn read_f32_le(bytes: &[u8], off: usize) -> f32 {
        f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
    }

    #[test]
    fn encode_spectrum_frame_matches_exact_binary_layout_and_elides_x_axis() {
        let mut spec = Spectrum::new(4, "Det-A");
        spec.apply_calibration(vec![2.5, 10.0]);
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![10.0, 20.0, 30.0, 40.0]),
                channels: 4,
                total_counts: 100,
                live_time: 12.5,
                real_time: Some(13.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        spec.set_background(
            SpectrumData {
                y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
                channels: 4,
                total_counts: 10,
                live_time: 25.0,
                real_time: Some(25.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let (full, hash1) = encode_spectrum_frame(&spec, true);
        assert_eq!(full[0], BINARY_FRAME_VERSION);
        assert_eq!(
            full[1],
            SPECTRUM_FLAG_HAS_BG | SPECTRUM_FLAG_HAS_X_AXIS | SPECTRUM_FLAG_CALIBRATED
        );
        let name_len = usize::from(read_u16_le(&full, 2));
        assert_eq!(name_len, 5);
        assert_eq!(&full[4..9], b"Det-A");

        let mut off = 9;
        assert_eq!(read_u32_le(&full, off), 4);
        off += 4;
        assert!((read_f64_le(&full, off) - 12.5).abs() < 1e-12);
        off += 8;
        assert!((read_f64_le(&full, off) - 13.0).abs() < 1e-12);
        off += 8;
        assert_eq!(read_u64_le(&full, off), 100);
        off += 8;
        assert!((read_f64_le(&full, off) - 25.0).abs() < 1e-12);
        off += 8;
        assert_eq!(read_u64_le(&full, off), 10);
        off += 8;
        assert_eq!(read_u32_le(&full, off), hash1);
        off += 4;

        // fg_y[4], bg_y[4], x_kev[4]
        assert_eq!(full.len(), off + 3 * 4 * 4);
        assert!((read_f32_le(&full, off) - 10.0).abs() < 1e-6);
        assert!((read_f32_le(&full, off + 16) - 1.0).abs() < 1e-6);
        assert!((read_f32_le(&full, off + 32) - 10.0).abs() < 1e-6);
        assert!((read_f32_le(&full, off + 36) - 12.5).abs() < 1e-6);

        // Elided x_kev frame drops exactly 4 * sizeof(f32) = 16 bytes and clears bit1.
        let (elided, hash2) = encode_spectrum_frame(&spec, false);
        assert_eq!(hash1, hash2);
        assert_eq!(elided[1], SPECTRUM_FLAG_HAS_BG | SPECTRUM_FLAG_CALIBRATED);
        assert_eq!(elided.len(), full.len() - 16);
    }

    #[test]
    fn encode_spectrogram_frame_matches_exact_binary_layout_and_dose_conversion() {
        let data = WrappedSpectrogramData {
            db_name: "run_01".to_string(),
            instrument: "Mock".to_string(),
            calibration_coefficients: vec![3.0, 5.0],
            start_date: 1000.0,
            duration: 4.0,
            concat: 2,
            spect_channels: 6,
            save_interval: 2.0,
            latest_spectrum: None,
            spectrogram: vec![
                Array1::from_vec(vec![1.0, 2.0, 3.0]),
                Array1::from_vec(vec![4.0, 5.0, 6.0]),
            ],
            timestamp_deque: vec![1002.0, 1004.0],
            time_delta: 2.0,
            estimated_dose: 25.0, // 25 uSv -> 2.5e-5 Sv
            status: SpectrogramState::Paused,
            gps_queue: Vec::new(),
            count_rate_queue: Vec::new(),
            dose_rate_queue: Vec::new(),
        };

        let bytes = encode_spectrogram_frame(&data);
        assert_eq!(bytes[0], BINARY_FRAME_VERSION);
        assert_eq!(bytes[1], SPECTROGRAM_FLAG_IS_PAUSED);
        let name_len = usize::from(read_u16_le(&bytes, 2));
        assert_eq!(&bytes[4..4 + name_len], b"run_01");

        let mut off = 4 + name_len;
        assert_eq!(read_u32_le(&bytes, off), 2); // n_rows
        off += 4;
        assert_eq!(read_u32_le(&bytes, off), 3); // channels
        off += 4;
        assert!((read_f64_le(&bytes, off) - 2.0).abs() < 1e-12); // save_interval
        off += 8;
        assert!((read_f64_le(&bytes, off) - 25.0e-6).abs() < 1e-15); // total_dose_sv
        off += 8;

        // timestamps[2]
        assert!((read_f64_le(&bytes, off) - 1002.0).abs() < 1e-9);
        assert!((read_f64_le(&bytes, off + 8) - 1004.0).abs() < 1e-9);
        off += 16;

        // x_kev[3] with concat=2 and poly [3.0, 5.0] -> ch=0=>5, ch=2=>11, ch=4=>17
        assert!((read_f32_le(&bytes, off) - 5.0).abs() < 1e-5);
        assert!((read_f32_le(&bytes, off + 4) - 11.0).abs() < 1e-5);
        assert!((read_f32_le(&bytes, off + 8) - 17.0).abs() < 1e-5);
        off += 12;

        // waterfall[2 * 3]
        assert_eq!(bytes.len(), off + 6 * 4);
        assert!((read_f32_le(&bytes, off) - 1.0).abs() < 1e-6);
        assert!((read_f32_le(&bytes, off + 20) - 6.0).abs() < 1e-6);
    }

    #[test]
    fn evaluate_fit_group_curves_evaluates_gaussian_and_linear_background() {
        let mut spec = Spectrum::new(128, "Cs137");
        let y: Vec<f64> = (0..128)
            .map(|i| {
                let dx = i as f64 - 64.0;
                800.0 * (-0.5 * (dx / 3.0).powi(2)).exp() + 20.0 + 0.1 * (i as f64)
            })
            .collect();
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(y),
                channels: 128,
                total_counts: 10_000,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let mut registry = HashMap::new();
        registry.insert("Cs137".to_string(), spec);

        let mut roi_mgr = RoiManager::new();
        let tag = roi_mgr.add_roi(NewRoi::new(50.0, 78.0));
        roi_mgr.on_roi_change(&mut registry, &tag, true, true);

        let fitted_spec = registry.get("Cs137").unwrap();
        let curves_counts = evaluate_fit_group_curves(fitted_spec, &roi_mgr, None, false);
        assert_eq!(curves_counts.len(), 1);
        let c = &curves_counts[0];
        assert_eq!(c.spectrum, "Cs137");
        assert!(!c.x.is_empty());
        assert_eq!(c.x.len(), c.gaussian_y.len());
        let bg = c.background_y.as_ref().expect("linear background polyline");
        assert_eq!(c.x.len(), bg.len());

        let peak_max = c.gaussian_y.iter().copied().fold(0.0_f64, f64::max);
        assert!(
            peak_max > 700.0,
            "expected fitted Gaussian peak > 700, got {peak_max}"
        );

        // CPS scaling divides by live_time = 10.0
        let curves_cps = evaluate_fit_group_curves(fitted_spec, &roi_mgr, None, true);
        let cps_max = curves_cps[0]
            .gaussian_y
            .iter()
            .copied()
            .fold(0.0_f64, f64::max);
        assert!((cps_max - peak_max / 10.0).abs() < 1e-6);
    }
}
