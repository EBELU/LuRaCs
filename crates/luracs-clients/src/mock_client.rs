//! In-memory mock radiation detector for development, demos, and tests.
//!
//! Emits a time-scaled synthetic Cs-137 spectrum over 1024 channels, Gaussian-jittered
//! count/dose rates, and mutable in-memory HV/amplifier/calibration settings.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

use super::device_wrapper_base::{
    ConnectionType, DeviceAddress, SettingValue, SupportedSetting, WrappedRealTimePackage,
    WrappedSpectrumPackage, WrappedStatusPackage,
};
use super::driver::{DeviceDriver, DeviceError, DeviceInfo, HvControl};

// NOTE: Raw Cs-137 template weights; `+1` is added in `cs137_template()` so every
// bin retains nonzero sampling probability.
const CS137_RAW: [u32; 128] = [
    32, 47, 49, 68, 70, 63, 69, 69, 70, 81, 78, 64, 52, 44, 39, 35, 32, 30, 29, 28, 28, 27, 25, 19,
    13, 8, 6, 5, 5, 5, 9, 21, 40, 44, 27, 10, 4, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

const DEFAULT_CALIB_COEFF: [f64; 3] = [0.000_370_5, 2.369_497_5, 4.258_308_9];
const MOCK_MAX_COUNTS_PER_SAMPLE: usize = 10_000;
const MOCK_MAX_FINE_GAIN: f64 = 2.0;
const MOCK_MAX_HV_VOLTS: f64 = 1200.0;
const MOCK_MIN_FINE_GAIN: f64 = 0.5;

const MOCK_SUPPORTED: [SupportedSetting; 2] =
    [SupportedSetting::Calibration, SupportedSetting::HvAndAmp];

/// Synthetic [`DeviceDriver`] and [`HvControl`] implementation emitting Cs-137 spectra.
///
/// # Examples
///
/// ```
/// use luracs_clients::{ConnectionType, DeviceAddress, DeviceDriver, MockDevice};
///
/// let dev = MockDevice::new(DeviceAddress::Other("Mock-1".into()), ConnectionType::Usb);
/// let info = dev.info();
/// assert_eq!(info.name, "Mock-1");
/// assert_eq!(info.channels, 1024);
/// assert!(dev.hv_control().is_some());
/// ```
#[derive(Debug)]
pub struct MockDevice {
    channels: usize,
    connection: ConnectionType,
    mock: Mutex<MockState>,
    name: String,
}

#[derive(Debug)]
struct MockState {
    /// Accumulated live time from completed running segments (seconds).
    accumulated_live_time: f64,
    calib_coeff: Vec<f64>,
    fine_gain: f64,
    /// In-memory HV / amplifier / calibration settings.
    hv_enabled: bool,
    hv_volts: f64,
    /// Timestamp of the last time-scaled spectrum accumulation.
    last_sample_at: Option<Instant>,
    lld: f64,
    /// Fractional expected counts carried across fast polls.
    pending_counts: f64,
    /// RNG, seeded once so the mock is deterministic-ish across a session.
    rng: SimpleRng,
    /// Poll-loop control flag. Set by `start()`, cleared by `stop()`.
    running: bool,
    /// Start timestamp of the current running segment, if running.
    segment_start: Option<Instant>,
    /// Accumulated spectrum across all samples.
    spect_buf: Array1<f64>,
    /// Lifecycle flag. Only true after `stop()`, matching Python's
    /// `MockClient._stopped`.
    stopped: bool,
    uld: f64,
}

#[derive(Debug)]
struct SimpleRng(u64);

impl MockDevice {
    fn lock_state(&self) -> MutexGuard<'_, MockState> {
        self.mock.lock().unwrap_or_else(|poisoned| {
            tracing::error!("MockDevice state mutex poisoned; recovering");
            poisoned.into_inner()
        })
    }

    /// Creates a new 1024-channel mock detector deriving its display name and deterministic RNG seed from `address`.
    #[must_use]
    pub fn new(address: DeviceAddress, connection: ConnectionType) -> Self {
        let name = derive_mock_name(address);
        let seed = seed_from_name(&name);
        Self::with_name_and_seed(name, connection, seed)
    }

    fn snapshot_realtime(&self) -> WrappedRealTimePackage {
        let mut state = self.lock_state();
        let (cps, dr) = if state.running {
            let cps = state.rng.normal(25.0, 5.0).max(0.0);
            let dr = (cps / 250.0 + state.rng.normal(0.0, 0.01)).max(0.0);
            (cps, dr)
        } else {
            (0.0_f64, 0.0_f64)
        };
        drop(state);
        WrappedRealTimePackage {
            cps,
            dr,
            timestamp: now_secs(),
            ..Default::default()
        }
    }

    fn snapshot_spectrum(&self) -> WrappedSpectrumPackage {
        let mut state = self.lock_state();
        if state.running {
            let now = Instant::now();
            let dt = state.last_sample_at.replace(now).map_or(0.0_f64, |prev| {
                now.saturating_duration_since(prev).as_secs_f64()
            });
            let rate = state.rng.normal(25.0, 5.0).max(1.0);
            state.pending_counts = rate.mul_add(dt, state.pending_counts);
            let max_counts = u32::try_from(MOCK_MAX_COUNTS_PER_SAMPLE).unwrap_or(u32::MAX);
            let count_u32 = f64_floor_to_u32(state.pending_counts.floor()).min(max_counts);
            let count = usize::try_from(count_u32).unwrap_or(MOCK_MAX_COUNTS_PER_SAMPLE);
            state.pending_counts = (state.pending_counts - f64::from(count_u32)).max(0.0_f64);
            if count > 0 {
                let sample = sample_sparse_spectrum(&mut state.rng, count);
                for (dst, &src) in state.spect_buf.iter_mut().zip(sample.iter()) {
                    *dst += src;
                }
            }
        }
        let live_time = state.live_time();
        let calib_coeff = state.calib_coeff.clone();
        WrappedSpectrumPackage {
            y_axis: state.spect_buf.clone(),
            live_time,
            real_time: None,
            calib_coeff: Some(calib_coeff),
            timestamp: now_secs(),
        }
    }

    fn snapshot_status(&self) -> WrappedStatusPackage {
        let state = self.lock_state();
        let voltage = if state.hv_enabled {
            state.hv_volts
        } else {
            0.0_f64
        };
        let desired_voltage = state.hv_volts;
        let lld = state.lld;
        let uld = state.uld;
        let fine_gain = state.fine_gain;
        drop(state);
        WrappedStatusPackage {
            battery: Some(100),
            temperature: 22.5,
            charging: false,
            voltage,
            desired_voltage,
            lower_level_discriminator: lld,
            upper_level_discriminator: uld,
            fine_gain,
            timestamp: now_secs(),
            ..Default::default()
        }
    }

    fn with_name_and_seed(name: String, connection: ConnectionType, seed: u64) -> Self {
        let channels = 1024;
        Self {
            channels,
            connection,
            mock: Mutex::new(MockState::new(channels, seed)),
            name,
        }
    }

    /// Creates a new 1024-channel mock detector with an explicit PRNG `seed` for deterministic simulation tests.
    #[must_use]
    pub fn with_seed(address: DeviceAddress, connection: ConnectionType, seed: u64) -> Self {
        let name = derive_mock_name(address);
        Self::with_name_and_seed(name, connection, seed)
    }
}

#[async_trait]
impl DeviceDriver for MockDevice {
    fn hv_control(&self) -> Option<&dyn HvControl> {
        Some(self)
    }

    fn info(&self) -> DeviceInfo {
        let mut schema = crate::driver::hv_and_amp_schema(
            MOCK_MAX_HV_VOLTS,
            MOCK_MIN_FINE_GAIN,
            MOCK_MAX_FINE_GAIN,
            self.channels.saturating_sub(1),
        );
        schema.push(crate::driver::calibration_poly_schema(2));
        DeviceInfo {
            name: self.name.clone(),
            model: "mock".to_owned(),
            kind: crate::devices::DeviceKind::Mock,
            channels: self.channels,
            connection_type: self.connection,
            supported_settings: MOCK_SUPPORTED.to_vec(),
            settings_schema: schema,
        }
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        Ok(self.snapshot_realtime())
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        let state = self.lock_state();
        let mut out = HashMap::with_capacity(6);
        out.insert(
            "hv_enabled".to_owned(),
            SettingValue::Bool(state.hv_enabled),
        );
        out.insert("hv_volts".to_owned(), SettingValue::Float(state.hv_volts));
        out.insert("fine_gain".to_owned(), SettingValue::Float(state.fine_gain));
        out.insert(
            "lld".to_owned(),
            SettingValue::Int(i64::from(f64_floor_to_u32(state.lld.round()))),
        );
        out.insert(
            "uld".to_owned(),
            SettingValue::Int(i64::from(f64_floor_to_u32(state.uld.round()))),
        );
        out.insert(
            "calibration".to_owned(),
            SettingValue::CalibrationPoly(state.calib_coeff.clone()),
        );
        drop(state);
        Ok(out)
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        Ok(self.snapshot_spectrum())
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        Ok(self.snapshot_status())
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        let mut state = self.lock_state();
        state.spect_buf.fill(0.0_f64);
        state.accumulated_live_time = 0.0_f64;
        state.pending_counts = 0.0_f64;
        let now = state.running.then(Instant::now);
        state.segment_start = now;
        state.last_sample_at = now;
        drop(state);
        Ok(())
    }

    async fn set_calibration(&self, coeffs: &[f64]) -> Result<(), DeviceError> {
        if coeffs.is_empty() || !coeffs.iter().all(|coeff| coeff.is_finite()) {
            return Err(DeviceError::Protocol(
                "MockDevice calibration coefficients must be non-empty and finite".to_owned(),
            ));
        }
        let mut state = self.lock_state();
        state.calib_coeff = coeffs.to_vec();
        drop(state);
        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        let mut state = self.lock_state();
        if !state.running {
            let now = Instant::now();
            state.running = true;
            state.stopped = false;
            state.segment_start = Some(now);
            state.last_sample_at = Some(now);
        }
        drop(state);
        Ok(())
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let mut state = self.lock_state();
        if state.running {
            if let Some(ts) = state.segment_start.take() {
                state.accumulated_live_time += ts.elapsed().as_secs_f64();
            }
            state.last_sample_at = None;
            state.running = false;
        }
        state.stopped = true;
        drop(state);
        Ok(())
    }
}

#[async_trait]
impl HvControl for MockDevice {
    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError> {
        if !gain.is_finite() || !(MOCK_MIN_FINE_GAIN..=MOCK_MAX_FINE_GAIN).contains(&gain) {
            return Err(DeviceError::Protocol(format!(
                "MockDevice fine gain {gain} out of range [{MOCK_MIN_FINE_GAIN}, {MOCK_MAX_FINE_GAIN}]"
            )));
        }
        let mut state = self.lock_state();
        state.fine_gain = gain;
        drop(state);
        Ok(())
    }

    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError> {
        if !volts.is_finite() || !(0.0_f64..=MOCK_MAX_HV_VOLTS).contains(&volts) {
            return Err(DeviceError::Protocol(format!(
                "MockDevice HV {volts} V out of range [0, {MOCK_MAX_HV_VOLTS}]"
            )));
        }
        let mut state = self.lock_state();
        state.hv_volts = volts;
        drop(state);
        Ok(())
    }

    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError> {
        let mut state = self.lock_state();
        state.hv_enabled = enabled;
        drop(state);
        Ok(())
    }

    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError> {
        let max_ch = f64::from(u32::try_from(self.channels.saturating_sub(1)).unwrap_or(u32::MAX));
        if !lld.is_finite() || !(0.0_f64..=max_ch).contains(&lld) {
            return Err(DeviceError::Protocol(format!(
                "MockDevice LLD {lld} out of range [0, {max_ch}]"
            )));
        }
        let mut state = self.lock_state();
        state.lld = lld;
        drop(state);
        Ok(())
    }

    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError> {
        let max_ch = f64::from(u32::try_from(self.channels.saturating_sub(1)).unwrap_or(u32::MAX));
        if !uld.is_finite() || !(0.0_f64..=max_ch).contains(&uld) {
            return Err(DeviceError::Protocol(format!(
                "MockDevice ULD {uld} out of range [0, {max_ch}]"
            )));
        }
        let mut state = self.lock_state();
        state.uld = uld;
        drop(state);
        Ok(())
    }
}

impl MockState {
    fn live_time(&self) -> f64 {
        let active = self
            .segment_start
            .map_or(0.0_f64, |ts| ts.elapsed().as_secs_f64());
        self.accumulated_live_time + active
    }

    fn new(channels: usize, seed: u64) -> Self {
        let now = Instant::now();
        Self {
            running: true,
            stopped: false,
            spect_buf: Array1::zeros(channels),
            accumulated_live_time: 0.0,
            segment_start: Some(now),
            last_sample_at: Some(now),
            pending_counts: 0.0,
            rng: SimpleRng::new(seed),
            hv_enabled: false,
            hv_volts: 0.0,
            fine_gain: 1.0,
            lld: 0.0,
            uld: f64::from(u32::try_from(channels.saturating_sub(1)).unwrap_or(u32::MAX)),
            calib_coeff: DEFAULT_CALIB_COEFF.to_vec(),
        }
    }
}

impl SimpleRng {
    const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_f64(&mut self) -> f64 {
        // Uniform in (0, 1]
        let val = (self.next_u64() >> 11_u32).saturating_add(1);
        let hi = f64::from(u32::try_from(val >> 32_u32).unwrap_or(0));
        let lo = f64::from(u32::try_from(val & 0xFFFF_FFFF_u64).unwrap_or(0));
        hi.mul_add(4_294_967_296.0_f64, lo) / 9_007_199_254_740_992.0_f64
    }

    const fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13_u32;
        x ^= x >> 7_u32;
        x ^= x << 17_u32;
        self.0 = x;
        x
    }

    fn normal(&mut self, mean: f64, std_dev: f64) -> f64 {
        let u1 = self.next_f64();
        let u2 = self.next_f64();
        let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
        std_dev.mul_add(z, mean)
    }

    fn range_usize(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        let span = u64::try_from(hi_inclusive.saturating_sub(lo))
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let offset = usize::try_from(self.next_u64().checked_rem(span).unwrap_or(0)).unwrap_or(0);
        lo.saturating_add(offset)
    }
}

fn cs137_template() -> &'static [f64; 128] {
    static TEMPLATE: OnceLock<[f64; 128]> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let mut out = [0.0_f64; 128];
        for (slot, &val) in out.iter_mut().zip(CS137_RAW.iter()) {
            *slot = f64::from(val.saturating_add(1));
        }
        out
    })
}

fn derive_mock_name(address: DeviceAddress) -> String {
    let candidate = match address {
        DeviceAddress::Other(raw) => raw.trim().to_owned(),
        DeviceAddress::Ble {
            name,
            address: ble_addr,
        } => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                ble_addr.as_deref().map_or("", str::trim).to_owned()
            } else {
                trimmed.to_owned()
            }
        }
        DeviceAddress::Usb { serial, .. } => serial.as_deref().map_or("", str::trim).to_owned(),
        DeviceAddress::Network { host, port } => {
            let trimmed = host.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                format!("{trimmed}:{port}")
            }
        }
        DeviceAddress::Serial { port, baud_rate } => {
            let trimmed = port.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                format!("{trimmed}@{baud_rate}")
            }
        }
    };
    if candidate.is_empty() || candidate.eq_ignore_ascii_case("none") {
        "MockClient".to_owned()
    } else {
        candidate
    }
}

fn f64_floor_to_u32(val: f64) -> u32 {
    if !val.is_finite() || val < 1.0_f64 {
        return 0;
    }
    if val >= f64::from(u32::MAX) {
        return u32::MAX;
    }
    let bits = val.to_bits();
    let biased_exp = u32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0);
    let Some(exp) = biased_exp.checked_sub(1023) else {
        return 0;
    };
    let mantissa = (bits & ((1_u64 << 52_u32) - 1)) | (1_u64 << 52_u32);
    let Some(shift) = 52_u32.checked_sub(exp) else {
        return u32::MAX;
    };
    u32::try_from(mantissa >> shift).unwrap_or(u32::MAX)
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0_f64, |dur| dur.as_secs_f64())
}

/// Generate `count` sparse spectrum samples over 1024 channels.
///
/// Each sample lands in one of 8 channels under a Cs-137 template bin,
/// chosen with probability proportional to that bin's template value.
/// Accumulated per call, so the total spectrum gradually fills in.
fn sample_sparse_spectrum(rng: &mut SimpleRng, count: usize) -> Array1<f64> {
    let template = cs137_template();
    let total: f64 = template.iter().sum();

    let mut spectrum = Array1::<f64>::zeros(1024);
    for _ in 0..count {
        let mut target = rng.next_f64() * total;
        let mut bin = 127_usize;
        for (idx, &weight) in template.iter().enumerate() {
            target -= weight;
            if target <= 0.0_f64 {
                bin = idx;
                break;
            }
        }
        let offset = rng.range_usize(0, 7);
        if let Some(cell) = spectrum.get_mut(bin.saturating_mul(8).saturating_add(offset)) {
            *cell += 1.0_f64;
        }
    }
    spectrum
}

fn seed_from_name(name: &str) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &byte in name.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01B3);
    }
    if hash == 0 {
        0x1234_5678_9ABC_DEF0
    } else {
        hash
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{DeviceKind, connect_device};

    #[tokio::test]
    async fn mock_device_hv_control_calibration_and_read_settings() {
        let dev = MockDevice::new(
            DeviceAddress::Other("MockSettings".into()),
            ConnectionType::Usb,
        );

        let hv = dev
            .hv_control()
            .expect("MockDevice must implement HvControl");
        hv.set_hv_enabled(true).await.unwrap();
        hv.set_hv(750.0).await.unwrap();
        hv.set_fine_gain(1.25).await.unwrap();
        hv.set_lld(12.0).await.unwrap();
        hv.set_uld(900.0).await.unwrap();

        // Out-of-range / non-finite values must be rejected.
        assert!(hv.set_hv(1500.0).await.is_err());
        assert!(hv.set_hv(f64::NAN).await.is_err());
        assert!(hv.set_fine_gain(0.1).await.is_err());
        assert!(hv.set_lld(-1.0).await.is_err());
        assert!(hv.set_uld(5000.0).await.is_err());

        let new_calib = vec![1.0_f64, 2.5_f64, 0.001_f64];
        dev.set_calibration(&new_calib).await.unwrap();
        assert!(dev.set_calibration(&[]).await.is_err());
        assert!(
            dev.set_calibration(&[1.0_f64, f64::INFINITY])
                .await
                .is_err()
        );

        let settings = dev.read_settings().await.unwrap();
        assert_eq!(settings.get("hv_enabled"), Some(&SettingValue::Bool(true)));
        assert_eq!(settings.get("hv_volts"), Some(&SettingValue::Float(750.0)));
        assert_eq!(settings.get("fine_gain"), Some(&SettingValue::Float(1.25)));
        assert_eq!(settings.get("lld"), Some(&SettingValue::Int(12)));
        assert_eq!(settings.get("uld"), Some(&SettingValue::Int(900)));
        assert_eq!(
            settings.get("calibration"),
            Some(&SettingValue::CalibrationPoly(new_calib.clone()))
        );

        let status = dev.read_status().await.unwrap();
        assert!((status.voltage - 750.0).abs() < 1e-9_f64);
        assert!((status.desired_voltage - 750.0).abs() < 1e-9_f64);
        assert!((status.fine_gain - 1.25).abs() < 1e-9_f64);
        assert!((status.lower_level_discriminator - 12.0).abs() < 1e-9_f64);
        assert!((status.upper_level_discriminator - 900.0).abs() < 1e-9_f64);

        let spec = dev.read_spectrum().await.unwrap();
        assert_eq!(spec.calib_coeff, Some(new_calib));

        // apply_setting delegates cleanly to HvControl & set_calibration.
        dev.apply_setting("hv_volts", SettingValue::Float(600.0))
            .await
            .unwrap();
        dev.apply_setting("hv_enabled", SettingValue::Bool(false))
            .await
            .unwrap();
        let status_off = dev.read_status().await.unwrap();
        assert!((status_off.voltage - 0.0_f64).abs() < 1e-9_f64);
        assert!((status_off.desired_voltage - 600.0_f64).abs() < 1e-9_f64);
    }

    #[tokio::test]
    async fn mock_device_lifecycle_and_telemetry() {
        let connected = connect_device(
            DeviceAddress::Ble {
                name: "MockClient".into(),
                address: None,
            },
            DeviceKind::Mock,
            ConnectionType::Usb,
        )
        .await
        .unwrap();
        let dev = connected.driver;
        let info = dev.info();

        assert_eq!(info.model, "mock");
        assert_eq!(info.name, "MockClient");
        assert_eq!(info.connection_type, ConnectionType::Usb);
        assert_eq!(info.channels, 1024);
        assert_eq!(info.supported_settings, MOCK_SUPPORTED);

        dev.start_acquisition().await.unwrap();

        let rt = dev.read_realtime().await.unwrap();
        assert!(rt.cps.is_finite());
        assert!(rt.dr.is_finite());

        let status = dev.read_status().await.unwrap();
        assert_eq!(status.battery, Some(100));
        assert!((status.temperature - 22.5).abs() < 1e-6_f64);

        let spec1 = dev.read_spectrum().await.unwrap();
        assert_eq!(spec1.y_axis.len(), 1024);
        assert!(spec1.calib_coeff.is_some());
        let sum1: f64 = spec1.y_axis.sum();
        let spec2 = dev.read_spectrum().await.unwrap();
        assert!(spec2.y_axis.sum() >= sum1);

        dev.stop_acquisition().await.unwrap();

        // After stopping, spectrum counts and live time must remain frozen and realtime must be 0.
        let frozen_before = dev.read_spectrum().await.unwrap();
        let rt_stopped = dev.read_realtime().await.unwrap();
        assert!((rt_stopped.cps - 0.0).abs() < f64::EPSILON);
        assert!((rt_stopped.dr - 0.0).abs() < f64::EPSILON);
        let frozen_after = dev.read_spectrum().await.unwrap();
        assert_eq!(frozen_before.y_axis, frozen_after.y_axis);
        assert!((frozen_before.live_time - frozen_after.live_time).abs() < f64::EPSILON);

        // Reset clears accumulated counts and live time.
        dev.reset_spectrum().await.unwrap();
        let after_reset = dev.read_spectrum().await.unwrap();
        assert!((after_reset.y_axis.sum() - 0.0).abs() < f64::EPSILON);
        assert!((after_reset.live_time - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn mock_device_multi_instance_naming_and_fallback() {
        let dev_a = MockDevice::new(DeviceAddress::Other("Mock-A".into()), ConnectionType::Ble);
        let dev_b = MockDevice::new(DeviceAddress::Other("Mock-B".into()), ConnectionType::Ble);
        assert_eq!(dev_a.info().name, "Mock-A");
        assert_eq!(dev_b.info().name, "Mock-B");
        assert_ne!(dev_a.info().name, dev_b.info().name);

        let empty = MockDevice::new(DeviceAddress::Other("   ".into()), ConnectionType::Usb);
        assert_eq!(empty.info().name, "MockClient");

        let none_placeholder =
            MockDevice::new(DeviceAddress::Other("None".into()), ConnectionType::Ble);
        assert_eq!(none_placeholder.info().name, "MockClient");

        let usb_serial = MockDevice::new(
            DeviceAddress::Usb {
                vendor_id: 0x1234,
                product_id: 0x5678,
                serial: Some("SN-42".into()),
            },
            ConnectionType::Usb,
        );
        assert_eq!(usb_serial.info().name, "SN-42");

        let usb_no_serial = MockDevice::new(
            DeviceAddress::Usb {
                vendor_id: 0x1234,
                product_id: 0x5678,
                serial: None,
            },
            ConnectionType::Usb,
        );
        assert_eq!(usb_no_serial.info().name, "MockClient");
    }

    #[tokio::test]
    async fn mock_device_recovers_from_poisoned_mutex() {
        let dev = std::sync::Arc::new(MockDevice::new(
            DeviceAddress::Other("MockPoison".into()),
            ConnectionType::Usb,
        ));
        let dev_clone = std::sync::Arc::clone(&dev);
        drop(
            std::thread::spawn(move || {
                let _guard = dev_clone.mock.lock().unwrap();
                assert!(dev_clone.name.is_empty(), "intentional poison");
            })
            .join(),
        );
        assert!(dev.mock.is_poisoned());
        let _ = dev.read_realtime().await.unwrap();
        let _ = dev.read_status().await.unwrap();
        drop(dev.read_spectrum().await.unwrap());
        drop(dev.read_settings().await.unwrap());
    }

    #[tokio::test]
    async fn mock_device_time_scaled_spectrum_counts() {
        let dev = MockDevice::new(
            DeviceAddress::Other("MockTimeScale".into()),
            ConnectionType::Usb,
        );
        dev.reset_spectrum().await.unwrap();

        // Rapid back-to-back reads should NOT accumulate 20-30 counts per call.
        for _ in 0..10_u8 {
            drop(dev.read_spectrum().await.unwrap());
        }
        let rapid_sum = dev.read_spectrum().await.unwrap().y_axis.sum();
        assert!(
            rapid_sum < 15.0_f64,
            "rapid back-to-back spectrum reads should be time-scaled, got {rapid_sum} counts"
        );

        // Sleeping ~250ms at ~25 CPS should accumulate several counts.
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let after_wait_sum = dev.read_spectrum().await.unwrap().y_axis.sum();
        assert!(
            after_wait_sum > rapid_sum,
            "expected counts to grow after 250ms wait ({rapid_sum} -> {after_wait_sum})"
        );
    }

    #[tokio::test]
    async fn mock_device_with_seed_determinism_and_channel_bounds() {
        use crate::device_wrapper_base::SettingKind;

        let a1 = MockDevice::with_seed(
            DeviceAddress::Other("Mock-Seed-A".into()),
            ConnectionType::Usb,
            0xCAFE_BABE_1234_5678,
        );
        let a2 = MockDevice::with_seed(
            DeviceAddress::Other("Mock-Seed-B".into()),
            ConnectionType::Usb,
            0xCAFE_BABE_1234_5678,
        );
        let other = MockDevice::with_seed(
            DeviceAddress::Other("Mock-Seed-C".into()),
            ConnectionType::Usb,
            0xDEAD_BEEF_8765_4321,
        );

        let rt_a1 = a1.read_realtime().await.unwrap();
        let rt_a2 = a2.read_realtime().await.unwrap();
        let rt_other = other.read_realtime().await.unwrap();
        assert!((rt_a1.cps - rt_a2.cps).abs() < 1e-12_f64);
        assert!((rt_a1.dr - rt_a2.dr).abs() < 1e-12_f64);
        assert!((rt_a1.cps - rt_other.cps).abs() > 1e-6_f64);

        // Two distinct MockDevice::new instances with different names must not share identical lockstep seeds.
        let m1 = MockDevice::new(DeviceAddress::Other("Mock-1".into()), ConnectionType::Usb);
        let m2 = MockDevice::new(DeviceAddress::Other("Mock-2".into()), ConnectionType::Usb);
        assert!(
            (m1.read_realtime().await.unwrap().cps - m2.read_realtime().await.unwrap().cps).abs()
                > 1e-6_f64
        );

        // LLD/ULD max channel index for 1024 channels is 1023, not 1024.
        let uld_desc = a1
            .info()
            .settings_schema
            .into_iter()
            .find(|desc| desc.id == "uld")
            .unwrap();
        assert!(matches!(
            uld_desc.kind,
            SettingKind::Int {
                min: 0,
                max: 1023,
                ..
            }
        ));
        assert!(a1.hv_control().unwrap().set_uld(1024.0).await.is_err());
        a1.hv_control().unwrap().set_uld(1023.0).await.unwrap();
    }
}
