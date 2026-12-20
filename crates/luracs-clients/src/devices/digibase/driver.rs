//! [`DeviceDriver`] and [`HvControl`] implementation for ORTEC/AMETEK `digiBase` and `digiBase-RH`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

use super::protocol::{self, ExtGateMode, NUM_CHANNELS, StatusRegister};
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
use std::collections::HashMap;

const DEFAULT_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_CHANNEL: f64 = (NUM_CHANNELS - 1) as f64;
const MAX_DRAIN_CHUNKS: usize = 16;

/// ORTEC/AMETEK digiBase protocol driver.
pub struct DigiBaseDriver {
    link: Arc<dyn DeviceLink>,
    device_name: String,
    io_lock: tokio::sync::Mutex<()>,
    status_reg: Mutex<Option<StatusRegister>>,
    cps_estimator: Mutex<CpsEstimator>,
    hv_ramping: AtomicBool,
    needs_drain: AtomicBool,
}

impl DigiBaseDriver {
    async fn clear_counters_locked(&self) -> Result<(), DeviceError> {
        let mut reg = self.ensure_status_locked().await?;
        reg.set_bit(608, true);
        self.sync_write_status(&reg).await?;
        reg.set_bit(608, false);
        self.sync_write_status(&reg).await
    }

    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    // INVARIANT: Never write an uninitialized all-zero `StatusRegister` to hardware;
    // read the live register first whenever the cache is empty.
    async fn ensure_status_locked(&self) -> Result<StatusRegister, DeviceError> {
        let cached = self
            .status_reg
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(reg) = cached {
            return Ok(reg);
        }
        self.sync_read_status().await
    }

    /// Returns the shared [`DeviceLink`] owned by this driver.
    #[must_use]
    pub fn link(&self) -> &Arc<dyn DeviceLink> {
        &self.link
    }

    /// Constructs a new `digiBase` driver wrapping an active [`DeviceLink`].
    pub fn new(link: Arc<dyn DeviceLink>, device_name: impl Into<String>) -> Self {
        Self {
            link,
            device_name: device_name.into(),
            io_lock: tokio::sync::Mutex::new(()),
            status_reg: Mutex::new(None),
            cps_estimator: Mutex::new(CpsEstimator::new()),
            hv_ramping: AtomicBool::new(false),
            needs_drain: AtomicBool::new(false),
        }
    }

    fn mark_desynced(&self) {
        self.needs_drain.store(true, Ordering::Release);
        *self
            .status_reg
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    async fn drain_if_needed(&self) -> Result<(), DeviceError> {
        if !self.needs_drain.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        for _ in 0..MAX_DRAIN_CHUNKS {
            match self.link.recv(protocol::ACK_TIMEOUT).await {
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

    async fn read_spectrum_locked(&self) -> Result<Vec<f64>, DeviceError> {
        self.drain_if_needed().await?;
        let res = protocol::read_spectrum_counts(&*self.link, DEFAULT_TIMEOUT).await;
        if res.is_err() {
            self.mark_desynced();
        }
        res
    }

    async fn clear_spectrum_locked(&self) -> Result<(), DeviceError> {
        self.drain_if_needed().await?;
        let res = protocol::clear_spectrum(&*self.link, protocol::ACK_TIMEOUT).await;
        if res.is_err() {
            self.mark_desynced();
        }
        res
    }

    // NOTE: Hardware quirk — `digiBase` only refreshes the HV ADC readback bits after a
    // rising edge on bit 610 followed by a ~10 ms ADC conversion settle window.
    async fn read_hv_adc_locked(&self) -> Result<StatusRegister, DeviceError> {
        let mut reg = self.ensure_status_locked().await?;
        reg.set_bit(610, false);
        self.sync_write_status(&reg).await?;
        reg.set_bit(610, true);
        self.sync_write_status(&reg).await?;
        tokio::time::sleep(Duration::from_millis(10)).await;
        self.sync_read_status().await
    }

    async fn reset_spectrum_locked(&self) -> Result<(), DeviceError> {
        self.clear_counters_locked().await?;
        self.clear_spectrum_locked().await?;
        self.cps_estimator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset();
        Ok(())
    }

    async fn sync_read_status(&self) -> Result<StatusRegister, DeviceError> {
        self.drain_if_needed().await?;
        let reg = match protocol::read_status_register(&*self.link, DEFAULT_TIMEOUT).await {
            Ok(r) => r,
            Err(err) => {
                self.mark_desynced();
                return Err(err);
            }
        };
        *self
            .status_reg
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reg.clone());
        Ok(reg)
    }

    async fn sync_write_status(&self, reg: &StatusRegister) -> Result<(), DeviceError> {
        self.drain_if_needed().await?;
        if let Err(err) =
            protocol::write_status_register(&*self.link, reg, protocol::ACK_TIMEOUT).await
        {
            self.mark_desynced();
            return Err(err);
        }
        let mut cached = reg.clone();
        // Clear one-shot fine-gain latch bit 151 in local cache after writing.
        cached.set_bit(151, false);
        *self
            .status_reg
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cached);
        Ok(())
    }
}

#[async_trait]
impl DeviceDriver for DigiBaseDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        if id == "ext_gate_mode" {
            let SettingValue::Choice(mode_str) = value else {
                return Err(DeviceError::Protocol(
                    "digiBase ext_gate_mode expects SettingValue::Choice".into(),
                ));
            };
            let mode = ExtGateMode::from_setting_str(&mode_str)?;
            let _io = self.io_lock.lock().await;
            let mut reg = self.sync_read_status().await?;
            reg.set_ext_gate_mode(mode);
            return self.sync_write_status(&reg).await;
        }
        apply_standard_setting(self, id, value).await
    }

    fn hv_control(&self) -> Option<&dyn HvControl> {
        Some(self)
    }

    fn info(&self) -> DeviceInfo {
        let mut settings_schema = hv_and_amp_schema(
            protocol::MAX_HV_VOLTS,
            protocol::FINE_GAIN_MIN,
            protocol::FINE_GAIN_MAX,
            NUM_CHANNELS - 1,
        );
        settings_schema.push(SettingDescriptor {
            id: "ext_gate_mode",
            group: "Gating",
            label: "External Gate Mode",
            kind: SettingKind::Choice {
                options: ExtGateMode::ALL_LABELS
                    .iter()
                    .map(|&s| s.to_string())
                    .collect(),
            },
            default_value: SettingValue::Choice(ExtGateMode::Off.as_setting_str().to_string()),
        });
        DeviceInfo {
            name: self.device_name.clone(),
            model: "digiBase".into(),
            kind: DeviceKind::DigiBase,
            channels: NUM_CHANNELS,
            connection_type: ConnectionType::Usb,
            supported_settings: vec![SupportedSetting::HvAndAmp],
            settings_schema,
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        self.hv_ramping.store(false, Ordering::Release);
        *self
            .status_reg
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let _ = self.sync_read_status().await?;
        self.clear_counters_locked().await?;
        self.clear_spectrum_locked().await?;

        let mut reg = self.ensure_status_locked().await?;
        reg.set_acq_running(true);
        self.sync_write_status(&reg).await?;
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
        let reg = self.read_hv_adc_locked().await?;
        if reg.hv_readback() < 10.0 {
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

        let counts = self.read_spectrum_locked().await?;
        let reg = self.sync_read_status().await?;
        drop(_io);

        let total_counts: f64 = counts.iter().sum();
        let livetime = reg.livetime_secs();
        let realtime = reg.realtime_secs();
        let dead_time = compute_dead_time_pct(livetime, realtime);

        let cps = self
            .cps_estimator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(total_counts, livetime)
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
        let reg = self.sync_read_status().await?;
        let mut out = HashMap::new();
        out.insert(
            "hv_enabled".to_string(),
            SettingValue::Bool(reg.hv_enabled()),
        );
        out.insert("hv_volts".to_string(), SettingValue::Float(reg.hv_target()));
        out.insert(
            "fine_gain".to_string(),
            SettingValue::Float(reg.fine_gain()),
        );
        out.insert("lld".to_string(), SettingValue::Int(i64::from(reg.lld())));
        out.insert("uld".to_string(), SettingValue::Int(i64::from(reg.uld())));
        out.insert(
            "ext_gate_mode".to_string(),
            SettingValue::Choice(reg.ext_gate_mode().as_setting_str().to_string()),
        );
        Ok(out)
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        let _io = self.io_lock.lock().await;
        let counts = self.read_spectrum_locked().await?;
        let reg = self.sync_read_status().await?;
        drop(_io);

        Ok(WrappedSpectrumPackage {
            y_axis: Array1::from_vec(counts),
            live_time: reg.livetime_secs(),
            real_time: Some(reg.realtime_secs()),
            calib_coeff: None,
            timestamp: Self::current_timestamp(),
        })
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        let _io = self.io_lock.lock().await;
        let reg = self.read_hv_adc_locked().await?;
        drop(_io);

        Ok(WrappedStatusPackage {
            voltage: reg.hv_readback(),
            desired_voltage: reg.hv_target(),
            lower_level_discriminator: f64::from(reg.lld()),
            upper_level_discriminator: f64::from(reg.uld()),
            fine_gain: reg.fine_gain(),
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
        let mut reg = self.sync_read_status().await?;
        reg.set_acq_running(true);
        self.sync_write_status(&reg).await
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        let mut reg = self.sync_read_status().await?;
        reg.set_acq_running(false);
        self.sync_write_status(&reg).await
    }
}

#[async_trait]
impl HvControl for DigiBaseDriver {
    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        let mut reg = self.sync_read_status().await?;
        reg.set_fine_gain(gain)?;
        self.sync_write_status(&reg).await
    }

    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError> {
        if !volts.is_finite() || !(0.0..=protocol::MAX_HV_VOLTS).contains(&volts) {
            return Err(DeviceError::Protocol(format!(
                "digiBase HV {volts} V out of range [0, {}]",
                protocol::MAX_HV_VOLTS
            )));
        }
        let _io = self.io_lock.lock().await;
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        let mut reg = self.sync_read_status().await?;
        reg.set_hv_target(volts)?;
        self.sync_write_status(&reg).await?;
        self.reset_spectrum_locked().await
    }

    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError> {
        let _io = self.io_lock.lock().await;
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        let mut reg = self.sync_read_status().await?;
        reg.set_hv_enabled(enabled);
        self.sync_write_status(&reg).await?;
        if enabled {
            self.reset_spectrum_locked().await
        } else {
            self.cps_estimator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reset();
            Ok(())
        }
    }

    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError> {
        if !lld.is_finite() || !(0.0..=MAX_CHANNEL).contains(&lld) {
            return Err(DeviceError::Protocol(format!(
                "digiBase LLD {lld} out of range [0, {MAX_CHANNEL}]"
            )));
        }
        let _io = self.io_lock.lock().await;
        let mut reg = self.sync_read_status().await?;
        reg.set_lld(lld.round() as u32);
        self.sync_write_status(&reg).await
    }

    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError> {
        if !uld.is_finite() || !(0.0..=MAX_CHANNEL).contains(&uld) {
            return Err(DeviceError::Protocol(format!(
                "digiBase ULD {uld} out of range [0, {MAX_CHANNEL}]"
            )));
        }
        let _io = self.io_lock.lock().await;
        let mut reg = self.sync_read_status().await?;
        reg.set_uld(uld.round() as u32);
        self.sync_write_status(&reg).await
    }
}
