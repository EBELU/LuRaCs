//! Mock device wrapper for development and testing.
//!
//! Port of `luracs.clients.mock_client.MockClientWrapper`. Registered under
//! `"mock"`, connected by `--debug`. Emits a synthetic Cs-137 spectrum
//! (accumulating across samples), Poisson-like CPS values, and fixed status.

use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

use super::device_wrapper_base::{
    ConnectionType, DeviceAddress, SupportedSetting, WrappedRealTimePackage,
    WrappedSpectrumPackage, WrappedStatusPackage,
};
use super::driver::{DeviceDriver, DeviceError, DeviceInfo};

// ---------------------------------------------------------------------------
// Cs-137 template
// ---------------------------------------------------------------------------
//
// Python: `cs137temp = np.array([...]) + 1`. The `+1` guarantees every bin
// has nonzero probability (needed by `np.random.choice`). We keep the raw
// counts and add 1 at sample time.

const CS137_RAW: [u32; 128] = [
    32, 47, 49, 68, 70, 63, 69, 69, 70, 81, 78, 64, 52, 44, 39, 35, 32, 30, 29, 28, 28, 27, 25, 19,
    13, 8, 6, 5, 5, 5, 9, 21, 40, 44, 27, 10, 4, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

fn cs137_template() -> &'static [f64; 128] {
    static TEMPLATE: OnceLock<[f64; 128]> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let mut out = [0.0f64; 128];
        for (i, &v) in CS137_RAW.iter().enumerate() {
            out[i] = (v + 1) as f64;
        }
        out
    })
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

struct SimpleRng(u64);

impl SimpleRng {
    const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    const fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        // Uniform in (0, 1]
        ((self.next_u64() >> 11) + 1) as f64 / ((1u64 << 53) as f64)
    }

    const fn range_usize(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        let span = (hi_inclusive - lo + 1) as u64;
        lo + (self.next_u64() % span) as usize
    }

    fn normal(&mut self, mean: f64, std_dev: f64) -> f64 {
        let u1 = self.next_f64();
        let u2 = self.next_f64();
        let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
        std_dev.mul_add(z, mean)
    }
}

/// Generate one 20–30 sample sparse spectrum over 1024 channels.
///
/// Each sample lands in one of 8 channels under a Cs-137 template bin,
/// chosen with probability proportional to that bin's template value.
/// Accumulated per call, so the total spectrum gradually fills in.
fn sample_sparse_spectrum(rng: &mut SimpleRng) -> Array1<f64> {
    let template = cs137_template();
    let total: f64 = template.iter().sum();
    let n = rng.range_usize(20, 30);

    let mut spectrum = Array1::<f64>::zeros(1024);
    for _ in 0..n {
        let mut target = rng.next_f64() * total;
        let mut bin = 127usize;
        for (i, &w) in template.iter().enumerate() {
            target -= w;
            if target <= 0.0 {
                bin = i;
                break;
            }
        }
        let offset = rng.range_usize(0, 7);
        spectrum[bin * 8 + offset] += 1.0;
    }
    spectrum
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct MockState {
    /// Poll-loop control flag. Set by `start()`, cleared by `stop()`.
    running: bool,
    /// Lifecycle flag. Only true after `stop()`, matching Python's
    /// `MockClient._stopped`.
    stopped: bool,
    /// Accumulated spectrum across all samples.
    spect_buf: Array1<f64>,
    /// Accumulated live time from completed running segments (seconds).
    accumulated_live_time: f64,
    /// Start timestamp of the current running segment, if running.
    segment_start: Option<Instant>,
    /// RNG, seeded once so the mock is deterministic-ish across a session.
    rng: SimpleRng,
}

impl MockState {
    fn new() -> Self {
        Self {
            running: true,
            stopped: false,
            spect_buf: Array1::zeros(1024),
            accumulated_live_time: 0.0,
            segment_start: Some(Instant::now()),
            rng: SimpleRng::new(0x1234_5678_9ABC_DEF0),
        }
    }

    fn live_time(&self) -> f64 {
        let active = self
            .segment_start
            .map_or(0.0, |ts| ts.elapsed().as_secs_f64());
        self.accumulated_live_time + active
    }
}

// ---------------------------------------------------------------------------
// MockDevice
// ---------------------------------------------------------------------------

const MOCK_SUPPORTED: [SupportedSetting; 2] =
    [SupportedSetting::Calibration, SupportedSetting::HvAndAmp];

pub struct MockDevice {
    name: String,
    connection: ConnectionType,
    channels: usize,
    mock: Mutex<MockState>,
}

impl MockDevice {
    pub fn new(_address: DeviceAddress, connection: ConnectionType) -> Self {
        // Python ignores the address (`self.name = "MockClient"` regardless)
        // and only stores the connection type.
        Self {
            name: "MockClient".to_string(),
            connection,
            channels: 1024,
            mock: Mutex::new(MockState::new()),
        }
    }

    // ---- Sync snapshot helpers -----------------------------------------

    fn snapshot_realtime(&self) -> WrappedRealTimePackage {
        let mut state = self.mock.lock().unwrap();
        let (cps, dr) = if state.running {
            let cps = state.rng.normal(25.0, 5.0).max(0.0);
            let dr = (cps / 250.0 + state.rng.normal(0.0, 0.01)).max(0.0);
            (cps, dr)
        } else {
            (0.0, 0.0)
        };
        drop(state);
        WrappedRealTimePackage {
            cps,
            dr,
            timestamp: now_secs(),
            ..Default::default()
        }
    }

    fn snapshot_status(&self) -> WrappedStatusPackage {
        WrappedStatusPackage {
            battery: Some(100),
            temperature: 22.5,
            charging: false,
            timestamp: now_secs(),
            ..Default::default()
        }
    }

    fn snapshot_spectrum(&self) -> WrappedSpectrumPackage {
        let mut state = self.mock.lock().unwrap();
        if state.running {
            let sample = sample_sparse_spectrum(&mut state.rng);
            state.spect_buf += &sample;
        }
        let live_time = state.live_time();
        WrappedSpectrumPackage {
            y_axis: state.spect_buf.clone(),
            live_time,
            real_time: None,
            calib_coeff: Some(vec![0.0003705, 2.3694975, 4.2583089]),
            timestamp: now_secs(),
        }
    }
}

#[async_trait]
impl DeviceDriver for MockDevice {
    fn info(&self) -> DeviceInfo {
        let mut schema = crate::driver::hv_and_amp_schema(1200.0, 0.5, 2.0, self.channels);
        schema.push(crate::driver::calibration_poly_schema(2));
        DeviceInfo {
            name: self.name.clone(),
            model: "mock".to_string(),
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

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        Ok(self.snapshot_status())
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        Ok(self.snapshot_spectrum())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        let mut state = self.mock.lock().unwrap();
        if !state.running {
            state.running = true;
            state.stopped = false;
            state.segment_start = Some(Instant::now());
        }
        drop(state);
        Ok(())
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let mut state = self.mock.lock().unwrap();
        if state.running {
            if let Some(ts) = state.segment_start.take() {
                state.accumulated_live_time += ts.elapsed().as_secs_f64();
            }
            state.running = false;
        }
        state.stopped = true;
        drop(state);
        Ok(())
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        let mut state = self.mock.lock().unwrap();
        state.spect_buf.fill(0.0);
        state.accumulated_live_time = 0.0;
        state.segment_start = state.running.then(Instant::now);
        drop(state);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{DeviceKind, connect_device};

    #[tokio::test]
    async fn test_mock_device_lifecycle_and_telemetry() {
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
        assert!((status.temperature - 22.5).abs() < 1e-6);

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
}
