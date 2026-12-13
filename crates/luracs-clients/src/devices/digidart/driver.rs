//! High-level `DeviceDriver` and `HvControl` implementation for ORTEC digiDART.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

use super::protocol::{self, DEFAULT_CHANNELS, Opcode};
use crate::device_wrapper_base::{
    ConnectionType, SettingValue, SupportedSetting, WrappedRealTimePackage, WrappedSpectrumPackage,
    WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::driver::{
    CpsEstimator, DeviceDriver, DeviceError, DeviceInfo, HvControl, hv_and_amp_schema,
};
use crate::link::DeviceLink;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HV_VOLTS: f64 = 5000.0;
const HV_ENABLED_FLAG_BIT: u32 = 0b100;
const SPECTRUM_CACHE_TTL: Duration = Duration::from_millis(500);

/// RAII guard that sets `hv_ramping` to `true` on construction and resets it to
/// `false` on drop (including early returns, errors, or future cancellation).
struct HvRampingGuard<'a>(&'a AtomicBool);

impl<'a> HvRampingGuard<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::Release);
        Self(flag)
    }
}

impl Drop for HvRampingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct CachedSpectrum {
    counts: Vec<f64>,
    live_time: f64,
    real_time: f64,
    fetched_at: Instant,
}

fn compute_dead_time_pct(live_time: f64, real_time: f64) -> f64 {
    if real_time > 0.0 && real_time.is_finite() && live_time.is_finite() {
        ((real_time - live_time) / real_time * 100.0).clamp(0.0, 100.0)
    } else {
        f64::NAN
    }
}

/// ORTEC digiDART protocol driver.
pub struct DigiDartDriver {
    link: Arc<dyn DeviceLink>,
    device_name: String,
    channels: AtomicUsize,
    io_lock: tokio::sync::Mutex<()>,
    cps_estimator: Mutex<CpsEstimator>,
    cached_spectrum: Mutex<Option<CachedSpectrum>>,
    last_uld: Mutex<Option<u32>>,
    hv_ramping: AtomicBool,
}

impl DigiDartDriver {
    /// Construct a new digiDART driver wrapping an active `DeviceLink`.
    pub fn new(link: Arc<dyn DeviceLink>, device_name: impl Into<String>) -> Self {
        Self {
            link,
            device_name: device_name.into(),
            channels: AtomicUsize::new(DEFAULT_CHANNELS),
            io_lock: tokio::sync::Mutex::new(()),
            cps_estimator: Mutex::new(CpsEstimator::new()),
            cached_spectrum: Mutex::new(None),
            last_uld: Mutex::new(None),
            hv_ramping: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn link(&self) -> &Arc<dyn DeviceLink> {
        &self.link
    }

    #[cfg(test)]
    pub(crate) fn is_hv_ramping(&self) -> bool {
        self.hv_ramping.load(Ordering::Acquire)
    }

    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    fn clear_cached_spectrum(&self) {
        *self
            .cached_spectrum
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    async fn read_spectrum_and_times_locked(&self) -> Result<(Vec<f64>, f64, f64), DeviceError> {
        let count = self.channels.load(Ordering::Relaxed);
        let counts = protocol::read_spectrum(&*self.link, 0, count, DEFAULT_TIMEOUT).await?;
        let live_ticks =
            protocol::query_u32_1(&*self.link, "SHOW_LIVE", Opcode::ShowLive, DEFAULT_TIMEOUT)
                .await?;
        let true_ticks =
            protocol::query_u32_1(&*self.link, "SHOW_TRUE", Opcode::ShowTrue, DEFAULT_TIMEOUT)
                .await?;

        let live_time = f64::from(live_ticks) * 0.020;
        let real_time = f64::from(true_ticks) * 0.020;
        Ok((counts, live_time, real_time))
    }

    async fn reset_spectrum_locked(&self) -> Result<(), DeviceError> {
        protocol::cmd_checked(
            &*self.link,
            "CLEAR",
            Opcode::Clear,
            &[0, 0x8000],
            DEFAULT_TIMEOUT,
        )
        .await?;
        self.clear_cached_spectrum();
        self.cps_estimator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset();
        Ok(())
    }
}

#[async_trait]
impl DeviceDriver for DigiDartDriver {
    fn info(&self) -> DeviceInfo {
        let channels = self.channels.load(Ordering::Relaxed);
        DeviceInfo {
            name: self.device_name.clone(),
            model: "digiDART".into(),
            kind: DeviceKind::DigiDart,
            channels,
            connection_type: ConnectionType::Usb,
            supported_settings: vec![SupportedSetting::HvAndAmp],
            settings_schema: hv_and_amp_schema(
                MAX_HV_VOLTS,
                protocol::FINE_GAIN_MIN,
                protocol::FINE_GAIN_MAX,
                channels,
            ),
        }
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        if self.hv_ramping.load(Ordering::Acquire) {
            return Ok(WrappedRealTimePackage {
                cps: 0.0,
                dr: f64::NAN,
                timestamp: Self::current_timestamp(),
                ..Default::default()
            });
        }

        let _io = self.io_lock.lock().await;
        let (hv_actual, _) = protocol::query_u32_2(
            &*self.link,
            "SHOW_HV_ACTUAL",
            Opcode::ShowHvActual,
            DEFAULT_TIMEOUT,
        )
        .await?;

        if hv_actual < 10 {
            self.clear_cached_spectrum();
            self.cps_estimator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reset();
            return Ok(WrappedRealTimePackage {
                cps: 0.0,
                dr: f64::NAN,
                timestamp: Self::current_timestamp(),
                ..Default::default()
            });
        }

        let (counts, live_time, real_time) = self.read_spectrum_and_times_locked().await?;
        drop(_io);

        let total_counts: f64 = counts.iter().sum();
        let dead_time = compute_dead_time_pct(live_time, real_time);

        // Cache this spectrum so an immediate `read_spectrum()` on the same poll cycle
        // does not perform a redundant full-spectrum USB transfer.
        *self
            .cached_spectrum
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(CachedSpectrum {
            counts,
            live_time,
            real_time,
            fetched_at: Instant::now(),
        });

        let cps = self
            .cps_estimator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(total_counts, live_time)
            .unwrap_or(0.0);

        Ok(WrappedRealTimePackage {
            cps,
            dr: f64::NAN,
            dead_time,
            timestamp: Self::current_timestamp(),
            ..Default::default()
        })
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        let _io = self.io_lock.lock().await;
        let (hv_target, _) = protocol::query_u32_2(
            &*self.link,
            "SHOW_HV_TARGET",
            Opcode::ShowHvTarget,
            DEFAULT_TIMEOUT,
        )
        .await?;
        let (hv_actual, _) = protocol::query_u32_2(
            &*self.link,
            "SHOW_HV_ACTUAL",
            Opcode::ShowHvActual,
            DEFAULT_TIMEOUT,
        )
        .await?;
        let lld = protocol::query_u32_1(&*self.link, "SHOW_LLD", Opcode::ShowLld, DEFAULT_TIMEOUT)
            .await?;
        let fine_raw = protocol::query_u32_1(
            &*self.link,
            "SHOW_GAIN_FINE",
            Opcode::ShowGainFine,
            DEFAULT_TIMEOUT,
        )
        .await?;
        drop(_io);

        Ok(WrappedStatusPackage {
            voltage: f64::from(hv_actual),
            desired_voltage: f64::from(hv_target),
            lower_level_discriminator: f64::from(lld),
            upper_level_discriminator: f64::NAN,
            fine_gain: protocol::decode_fine_gain(fine_raw),
            connection_type: Some(ConnectionType::Usb),
            timestamp: Self::current_timestamp(),
            ..Default::default()
        })
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        if self.hv_ramping.load(Ordering::Acquire) {
            return Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(self.channels.load(Ordering::Relaxed)),
                live_time: 0.0,
                real_time: Some(0.0),
                calib_coeff: None,
                timestamp: Self::current_timestamp(),
            });
        }

        let cached = self
            .cached_spectrum
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(cached) = cached
            && cached.fetched_at.elapsed() < SPECTRUM_CACHE_TTL
        {
            return Ok(WrappedSpectrumPackage {
                y_axis: Array1::from_vec(cached.counts),
                live_time: cached.live_time,
                real_time: Some(cached.real_time),
                calib_coeff: None,
                timestamp: Self::current_timestamp(),
            });
        }

        let _io = self.io_lock.lock().await;
        let (hv_actual, _) = protocol::query_u32_2(
            &*self.link,
            "SHOW_HV_ACTUAL",
            Opcode::ShowHvActual,
            DEFAULT_TIMEOUT,
        )
        .await?;
        if hv_actual < 10 || self.hv_ramping.load(Ordering::Acquire) {
            return Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(self.channels.load(Ordering::Relaxed)),
                live_time: 0.0,
                real_time: Some(0.0),
                calib_coeff: None,
                timestamp: Self::current_timestamp(),
            });
        }

        let (counts, live_time, real_time) = self.read_spectrum_and_times_locked().await?;
        drop(_io);

        Ok(WrappedSpectrumPackage {
            y_axis: Array1::from_vec(counts),
            live_time,
            real_time: Some(real_time),
            calib_coeff: None,
            timestamp: Self::current_timestamp(),
        })
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        self.hv_ramping.store(false, Ordering::Release);
        self.clear_cached_spectrum();

        let conv_gain = protocol::query_u32_1(
            &*self.link,
            "SHOW_GAIN_CONVERSION",
            Opcode::ShowGainConversion,
            DEFAULT_TIMEOUT,
        )
        .await?;
        if !protocol::is_valid_conv_gain(conv_gain) {
            return Err(DeviceError::Protocol(format!(
                "digiDART invalid conversion gain {conv_gain}: expected power of two in {}..={}",
                protocol::MIN_CONV_GAIN,
                protocol::MAX_CONV_GAIN
            )));
        }
        self.channels.store(conv_gain as usize, Ordering::Relaxed);

        protocol::cmd_checked(
            &*self.link,
            "CLEAR",
            Opcode::Clear,
            &[0, 0x8000],
            DEFAULT_TIMEOUT,
        )
        .await?;
        // START may return non-zero micro warning bits (0x08/0x10/0x20)
        let (macro_err, _) =
            protocol::cmd(&*self.link, Opcode::Start, &[], DEFAULT_TIMEOUT).await?;
        if macro_err != 0 {
            return Err(DeviceError::Hardware(format!(
                "digiDART START error macro=0x{macro_err:02x}"
            )));
        }
        drop(_io);

        self.cps_estimator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset();

        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        let (macro_err, _) =
            protocol::cmd(&*self.link, Opcode::Start, &[], DEFAULT_TIMEOUT).await?;
        if macro_err != 0 {
            return Err(DeviceError::Hardware(format!(
                "digiDART START error macro=0x{macro_err:02x}"
            )));
        }
        Ok(())
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        protocol::cmd_checked(&*self.link, "STOP", Opcode::Stop, &[], DEFAULT_TIMEOUT).await
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        self.reset_spectrum_locked().await
    }

    fn hv_control(&self) -> Option<&dyn HvControl> {
        Some(self)
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        let _io = self.io_lock.lock().await;
        let (hv_target, hv_flags) = protocol::query_u32_2(
            &*self.link,
            "SHOW_HV_TARGET",
            Opcode::ShowHvTarget,
            DEFAULT_TIMEOUT,
        )
        .await?;
        let lld = protocol::query_u32_1(&*self.link, "SHOW_LLD", Opcode::ShowLld, DEFAULT_TIMEOUT)
            .await?;
        let fine_raw = protocol::query_u32_1(
            &*self.link,
            "SHOW_GAIN_FINE",
            Opcode::ShowGainFine,
            DEFAULT_TIMEOUT,
        )
        .await?;
        drop(_io);

        let uld = self
            .last_uld
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map_or_else(|| self.channels.load(Ordering::Relaxed) as i64, i64::from);

        let mut out = HashMap::new();
        out.insert(
            "hv_enabled".to_string(),
            SettingValue::Bool((hv_flags & HV_ENABLED_FLAG_BIT) != 0),
        );
        out.insert(
            "hv_volts".to_string(),
            SettingValue::Float(f64::from(hv_target)),
        );
        out.insert(
            "fine_gain".to_string(),
            SettingValue::Float(protocol::decode_fine_gain(fine_raw)),
        );
        out.insert("lld".to_string(), SettingValue::Int(i64::from(lld)));
        out.insert("uld".to_string(), SettingValue::Int(uld));
        Ok(out)
    }
}

#[async_trait]
impl HvControl for DigiDartDriver {
    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        if enabled {
            protocol::cmd_checked(
                &*self.link,
                "ENABLE_HV",
                Opcode::EnableHv,
                &[],
                DEFAULT_TIMEOUT,
            )
            .await?;
        } else {
            protocol::cmd_checked(
                &*self.link,
                "DISABLE_HV",
                Opcode::DisableHv,
                &[],
                DEFAULT_TIMEOUT,
            )
            .await?;
        }
        self.reset_spectrum_locked().await
    }

    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError> {
        if !volts.is_finite() || !(0.0..=MAX_HV_VOLTS).contains(&volts) {
            return Err(DeviceError::Protocol(format!(
                "digiDART HV {volts} V out of range [0, {MAX_HV_VOLTS}]"
            )));
        }
        let _io = self.io_lock.lock().await;
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        protocol::cmd_checked(
            &*self.link,
            "SET_HV",
            Opcode::SetHv,
            &[volts.round() as u32],
            DEFAULT_TIMEOUT,
        )
        .await?;
        self.reset_spectrum_locked().await
    }

    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError> {
        let max_ch = self.channels.load(Ordering::Relaxed) as f64;
        if !lld.is_finite() || !(0.0..=max_ch).contains(&lld) {
            return Err(DeviceError::Protocol(format!(
                "digiDART LLD {lld} out of range [0, {max_ch}]"
            )));
        }
        let _io = self.io_lock.lock().await;
        protocol::cmd_checked(
            &*self.link,
            "SET_LLD",
            Opcode::SetLld,
            &[lld.round() as u32],
            DEFAULT_TIMEOUT,
        )
        .await
    }

    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError> {
        let max_ch = self.channels.load(Ordering::Relaxed) as f64;
        if !uld.is_finite() || !(0.0..=max_ch).contains(&uld) {
            return Err(DeviceError::Protocol(format!(
                "digiDART ULD {uld} out of range [0, {max_ch}]"
            )));
        }
        let val = uld.round() as u32;
        let _io = self.io_lock.lock().await;
        protocol::cmd_checked(
            &*self.link,
            "SET_ULD",
            Opcode::SetUld,
            &[val],
            DEFAULT_TIMEOUT,
        )
        .await?;
        *self
            .last_uld
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(val);
        Ok(())
    }

    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError> {
        let raw = protocol::encode_fine_gain(gain)?;
        let _io = self.io_lock.lock().await;
        protocol::cmd_checked(
            &*self.link,
            "SET_GAIN_FINE",
            Opcode::SetGainFine,
            &[raw],
            DEFAULT_TIMEOUT,
        )
        .await
    }
}
