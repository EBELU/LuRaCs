//! [`DeviceDriver`] and [`HvControl`] implementation for the ORTEC `digiDART` USB MCA.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

use super::protocol::{self, COARSE_GAIN_OPTIONS, CONV_GAIN_OPTIONS, DEFAULT_CHANNELS, Opcode};
use crate::device_wrapper_base::{
    ConnectionType, SettingDescriptor, SettingKind, SettingValue, SupportedSetting,
    WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::driver::{
    CpsEstimator, DeviceDriver, DeviceError, DeviceInfo, HvControl, HvRampingGuard,
    apply_standard_setting, compute_dead_time_pct, hv_and_amp_schema,
};
use crate::link::{DeviceLink, LinkError};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
const DRAIN_TIMEOUT: Duration = Duration::from_millis(50);
const HV_ENABLED_FLAG_BIT: u32 = 0b100;
const MAX_DRAIN_CHUNKS: usize = 16;
const MAX_HV_VOLTS: f64 = 5000.0;
const SPECTRUM_CACHE_TTL: Duration = Duration::from_millis(500);

struct CachedSpectrum {
    counts: Vec<f64>,
    live_time: f64,
    real_time: f64,
    fetched_at: Instant,
}

/// ORTEC digiDART protocol driver.
pub struct DigiDartDriver {
    link: Arc<dyn DeviceLink>,
    device_name: String,
    channels: AtomicUsize,
    channels_locked: AtomicBool,
    needs_drain: AtomicBool,
    io_lock: tokio::sync::Mutex<()>,
    cps_estimator: Mutex<CpsEstimator>,
    cached_spectrum: Mutex<Option<CachedSpectrum>>,
    last_uld: Mutex<Option<u32>>,
    hv_ramping: AtomicBool,
}

impl DigiDartDriver {
    fn clear_cached_spectrum(&self) {
        *self
            .cached_spectrum
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    #[cfg(test)]
    pub(crate) fn is_hv_ramping(&self) -> bool {
        self.hv_ramping.load(Ordering::Acquire)
    }

    /// Returns the shared [`DeviceLink`] owned by this driver.
    #[must_use]
    pub fn link(&self) -> &Arc<dyn DeviceLink> {
        &self.link
    }

    /// Constructs a new `digiDART` driver wrapping an active [`DeviceLink`].
    pub fn new(link: Arc<dyn DeviceLink>, device_name: impl Into<String>) -> Self {
        Self {
            link,
            device_name: device_name.into(),
            channels: AtomicUsize::new(DEFAULT_CHANNELS),
            channels_locked: AtomicBool::new(false),
            needs_drain: AtomicBool::new(false),
            io_lock: tokio::sync::Mutex::new(()),
            cps_estimator: Mutex::new(CpsEstimator::new()),
            cached_spectrum: Mutex::new(None),
            last_uld: Mutex::new(None),
            hv_ramping: AtomicBool::new(false),
        }
    }

    async fn drain_if_needed(&self) -> Result<(), DeviceError> {
        if !self.needs_drain.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        for _ in 0..MAX_DRAIN_CHUNKS {
            match self.link.recv(DRAIN_TIMEOUT).await {
                Ok(_) => {}
                Err(LinkError::Timeout(_)) => return Ok(()),
                Err(err) => {
                    self.needs_drain.store(true, Ordering::Release);
                    return Err(DeviceError::Link(err));
                }
            }
        }
        Ok(())
    }

    async fn run_io<T, F>(&self, fut: F) -> Result<T, DeviceError>
    where
        F: std::future::Future<Output = Result<T, DeviceError>>,
    {
        self.drain_if_needed().await?;
        let res = fut.await;
        if matches!(res, Err(DeviceError::Link(_) | DeviceError::Protocol(_))) {
            self.needs_drain.store(true, Ordering::Release);
        }
        res
    }

    async fn read_spectrum_and_times_locked(&self) -> Result<(Vec<f64>, f64, f64), DeviceError> {
        let count = self.channels.load(Ordering::Relaxed);
        let counts = self
            .run_io(protocol::read_spectrum(&*self.link, 0, count, DEFAULT_TIMEOUT))
            .await?;
        let live_ticks = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_LIVE",
                Opcode::ShowLive,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        let true_ticks = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_TRUE",
                Opcode::ShowTrue,
                DEFAULT_TIMEOUT,
            ))
            .await?;

        // NOTE: digiDART live/true time registers tick at 50 Hz (20 ms per tick).
        let live_time = f64::from(live_ticks) * 0.020;
        let real_time = f64::from(true_ticks) * 0.020;
        Ok((counts, live_time, real_time))
    }

    async fn reset_spectrum_locked(&self) -> Result<(), DeviceError> {
        self.run_io(protocol::cmd_checked(
            &*self.link,
            "CLEAR",
            Opcode::Clear,
            &[0, 0x8000],
            DEFAULT_TIMEOUT,
        ))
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
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match (id, value) {
            ("coarse_gain", SettingValue::Choice(s)) => {
                let coarse = s.trim().parse::<u32>().map_err(|_| {
                    DeviceError::Protocol(format!("invalid digiDART coarse gain {s:?}"))
                })?;
                if !protocol::is_valid_coarse_gain(coarse) {
                    return Err(DeviceError::Protocol(format!(
                        "digiDART coarse gain {coarse} not in {:?}",
                        COARSE_GAIN_OPTIONS
                    )));
                }
                let _io = self.io_lock.lock().await;
                self.run_io(protocol::cmd_checked(
                    &*self.link,
                    "SET_GAIN_COARSE",
                    Opcode::SetGainCoarse,
                    &[coarse],
                    DEFAULT_TIMEOUT,
                ))
                .await
            }
            ("conversion_gain", SettingValue::Choice(s)) => {
                let conv = s.trim().parse::<u32>().map_err(|_| {
                    DeviceError::Protocol(format!("invalid digiDART conversion gain {s:?}"))
                })?;
                if !protocol::is_valid_conv_gain(conv) {
                    return Err(DeviceError::Protocol(format!(
                        "digiDART conversion gain {conv} must be a power of two in {}..={}",
                        protocol::MIN_CONV_GAIN,
                        protocol::MAX_CONV_GAIN
                    )));
                }
                let _io = self.io_lock.lock().await;
                self.run_io(protocol::cmd_checked(
                    &*self.link,
                    "SET_GAIN_CONVERSION",
                    Opcode::SetGainConversion,
                    &[conv],
                    DEFAULT_TIMEOUT,
                ))
                .await?;
                self.channels.store(conv as usize, Ordering::Relaxed);
                self.channels_locked.store(true, Ordering::Release);
                {
                    let mut uld = self
                        .last_uld
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if uld.is_some_and(|u| u >= conv) {
                        *uld = None;
                    }
                }
                self.reset_spectrum_locked().await
            }
            (other_id, other_val) => apply_standard_setting(self, other_id, other_val).await,
        }
    }

    fn hv_control(&self) -> Option<&dyn HvControl> {
        Some(self)
    }

    fn info(&self) -> DeviceInfo {
        let channels = self.channels.load(Ordering::Relaxed);
        let mut settings_schema = hv_and_amp_schema(
            MAX_HV_VOLTS,
            protocol::FINE_GAIN_MIN,
            protocol::FINE_GAIN_MAX,
            channels.saturating_sub(1),
        );
        settings_schema.push(SettingDescriptor {
            id: "coarse_gain",
            group: "Amplifier",
            label: "Coarse Gain",
            kind: SettingKind::Choice {
                options: COARSE_GAIN_OPTIONS.iter().map(u32::to_string).collect(),
            },
            default_value: SettingValue::Choice("1".to_string()),
        });
        settings_schema.push(SettingDescriptor {
            id: "conversion_gain",
            group: "Amplifier",
            label: "Conversion Gain (Channels)",
            kind: SettingKind::Choice {
                options: CONV_GAIN_OPTIONS.iter().map(u32::to_string).collect(),
            },
            default_value: SettingValue::Choice(channels.to_string()),
        });
        DeviceInfo {
            name: self.device_name.clone(),
            model: "digiDART".into(),
            kind: DeviceKind::DigiDart,
            channels,
            connection_type: ConnectionType::Usb,
            supported_settings: vec![SupportedSetting::HvAndAmp],
            settings_schema,
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        self.hv_ramping.store(false, Ordering::Release);
        self.clear_cached_spectrum();
        *self
            .last_uld
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let conv_gain = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_GAIN_CONVERSION",
                Opcode::ShowGainConversion,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        if !protocol::is_valid_conv_gain(conv_gain) {
            return Err(DeviceError::Protocol(format!(
                "digiDART invalid conversion gain {conv_gain}: expected power of two in {}..={}",
                protocol::MIN_CONV_GAIN,
                protocol::MAX_CONV_GAIN
            )));
        }
        let next_channels = conv_gain as usize;
        if self.channels_locked.load(Ordering::Acquire) {
            let prev = self.channels.load(Ordering::Relaxed);
            if next_channels != prev {
                return Err(DeviceError::Protocol(format!(
                    "digiDART conversion gain changed mid-session: expected {prev}, got {next_channels}"
                )));
            }
        } else {
            self.channels.store(next_channels, Ordering::Relaxed);
            self.channels_locked.store(true, Ordering::Release);
        }

        self.run_io(protocol::cmd_checked(
            &*self.link,
            "CLEAR",
            Opcode::Clear,
            &[0, 0x8000],
            DEFAULT_TIMEOUT,
        ))
        .await?;
        // NOTE: Firmware quirk — `START` returns non-zero micro warning bits (0x08/0x10/0x20)
        // under normal conditions (e.g. preset not reached); only `macro_err != 0` is fatal.
        let (macro_err, _) = self
            .run_io(protocol::cmd(&*self.link, Opcode::Start, &[], DEFAULT_TIMEOUT))
            .await?;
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
        let (hv_actual, _) = self
            .run_io(protocol::query_u32_2(
                &*self.link,
                "SHOW_HV_ACTUAL",
                Opcode::ShowHvActual,
                DEFAULT_TIMEOUT,
            ))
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

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        let _io = self.io_lock.lock().await;
        let (hv_target, hv_flags) = self
            .run_io(protocol::query_u32_2(
                &*self.link,
                "SHOW_HV_TARGET",
                Opcode::ShowHvTarget,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        let lld = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_LLD",
                Opcode::ShowLld,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        let fine_raw = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_GAIN_FINE",
                Opcode::ShowGainFine,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        let coarse_gain = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_GAIN_COARSE",
                Opcode::ShowGainCoarse,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        let conv_gain = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_GAIN_CONVERSION",
                Opcode::ShowGainConversion,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        drop(_io);

        let uld = self
            .last_uld
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map_or_else(
                || self.channels.load(Ordering::Relaxed).saturating_sub(1) as i64,
                i64::from,
            );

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
        out.insert(
            "coarse_gain".to_string(),
            SettingValue::Choice(coarse_gain.to_string()),
        );
        out.insert(
            "conversion_gain".to_string(),
            SettingValue::Choice(conv_gain.to_string()),
        );
        out.insert("lld".to_string(), SettingValue::Int(i64::from(lld)));
        out.insert("uld".to_string(), SettingValue::Int(uld));
        Ok(out)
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
        let (hv_actual, _) = self
            .run_io(protocol::query_u32_2(
                &*self.link,
                "SHOW_HV_ACTUAL",
                Opcode::ShowHvActual,
                DEFAULT_TIMEOUT,
            ))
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

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        let _io = self.io_lock.lock().await;
        let (hv_target, _) = self
            .run_io(protocol::query_u32_2(
                &*self.link,
                "SHOW_HV_TARGET",
                Opcode::ShowHvTarget,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        let (hv_actual, _) = self
            .run_io(protocol::query_u32_2(
                &*self.link,
                "SHOW_HV_ACTUAL",
                Opcode::ShowHvActual,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        let lld = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_LLD",
                Opcode::ShowLld,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        let fine_raw = self
            .run_io(protocol::query_u32_1(
                &*self.link,
                "SHOW_GAIN_FINE",
                Opcode::ShowGainFine,
                DEFAULT_TIMEOUT,
            ))
            .await?;
        drop(_io);

        let uld = self
            .last_uld
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map_or(f64::NAN, f64::from);

        Ok(WrappedStatusPackage {
            voltage: f64::from(hv_actual),
            desired_voltage: f64::from(hv_target),
            lower_level_discriminator: f64::from(lld),
            upper_level_discriminator: uld,
            fine_gain: protocol::decode_fine_gain(fine_raw),
            connection_type: Some(ConnectionType::Usb),
            timestamp: Self::current_timestamp(),
            ..Default::default()
        })
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        self.reset_spectrum_locked().await
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        let (macro_err, _) = self
            .run_io(protocol::cmd(&*self.link, Opcode::Start, &[], DEFAULT_TIMEOUT))
            .await?;
        if macro_err != 0 {
            return Err(DeviceError::Hardware(format!(
                "digiDART START error macro=0x{macro_err:02x}"
            )));
        }
        Ok(())
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        let (macro_err, _) = self
            .run_io(protocol::cmd(&*self.link, Opcode::Stop, &[], DEFAULT_TIMEOUT))
            .await?;
        if macro_err != 0 {
            return Err(DeviceError::Hardware(format!(
                "digiDART STOP error macro=0x{macro_err:02x}"
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl HvControl for DigiDartDriver {
    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError> {
        let raw = protocol::encode_fine_gain(gain)?;
        let _io = self.io_lock.lock().await;
        self.run_io(protocol::cmd_checked(
            &*self.link,
            "SET_GAIN_FINE",
            Opcode::SetGainFine,
            &[raw],
            DEFAULT_TIMEOUT,
        ))
        .await
    }

    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError> {
        if !volts.is_finite() || !(0.0..=MAX_HV_VOLTS).contains(&volts) {
            return Err(DeviceError::Protocol(format!(
                "digiDART HV {volts} V out of range [0, {MAX_HV_VOLTS}]"
            )));
        }
        let _io = self.io_lock.lock().await;
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        self.clear_cached_spectrum();
        self.run_io(protocol::cmd_checked(
            &*self.link,
            "SET_HV",
            Opcode::SetHv,
            &[volts.round() as u32],
            DEFAULT_TIMEOUT,
        ))
        .await?;
        self.reset_spectrum_locked().await
    }

    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        self.clear_cached_spectrum();
        if enabled {
            self.run_io(protocol::cmd_checked(
                &*self.link,
                "ENABLE_HV",
                Opcode::EnableHv,
                &[],
                DEFAULT_TIMEOUT,
            ))
            .await?;
            self.reset_spectrum_locked().await
        } else {
            self.run_io(protocol::cmd_checked(
                &*self.link,
                "DISABLE_HV",
                Opcode::DisableHv,
                &[],
                DEFAULT_TIMEOUT,
            ))
            .await?;
            self.cps_estimator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reset();
            Ok(())
        }
    }

    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError> {
        let max_ch = self.channels.load(Ordering::Relaxed).saturating_sub(1) as f64;
        if !lld.is_finite() || !(0.0..=max_ch).contains(&lld) {
            return Err(DeviceError::Protocol(format!(
                "digiDART LLD {lld} out of range [0, {max_ch}]"
            )));
        }
        let _io = self.io_lock.lock().await;
        self.run_io(protocol::cmd_checked(
            &*self.link,
            "SET_LLD",
            Opcode::SetLld,
            &[lld.round() as u32],
            DEFAULT_TIMEOUT,
        ))
        .await
    }

    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError> {
        let max_ch = self.channels.load(Ordering::Relaxed).saturating_sub(1) as f64;
        if !uld.is_finite() || !(0.0..=max_ch).contains(&uld) {
            return Err(DeviceError::Protocol(format!(
                "digiDART ULD {uld} out of range [0, {max_ch}]"
            )));
        }
        let val = uld.round() as u32;
        let _io = self.io_lock.lock().await;
        self.run_io(protocol::cmd_checked(
            &*self.link,
            "SET_ULD",
            Opcode::SetUld,
            &[val],
            DEFAULT_TIMEOUT,
        ))
        .await?;
        *self
            .last_uld
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(val);
        Ok(())
    }
}
