//! Domain-grouped borrowed control handles for [`DetectiveXHttp`].
//!
//! Each handle borrows `&DetectiveXHttp<T>` with zero allocation, implements
//! `Copy + Clone + Debug` without requiring `T: Copy`/`T: Clone`/`T: Debug`, and
//! delegates through the parent client's serialized async HTTP session.

use std::fmt;

use crate::error::Result;
use crate::http::DetectiveXHttp;
use crate::http::protocol::{HttpInstrumentStatus, HttpSpectrum};
use crate::transport::HttpTransport;
use crate::types::{Calibration, CrystalTelemetry, DoseCountRate, GpsFix};

/// Borrowed acquisition lifecycle and spectrum readout handle for [`DetectiveXHttp`].
pub struct HttpAcquisitionControl<'client, T: HttpTransport = Box<dyn HttpTransport>> {
    client: &'client DetectiveXHttp<T>,
}

impl<'client, T: HttpTransport> HttpAcquisitionControl<'client, T> {
    /// Clears the accumulated spectrum and timers (`PUT /remote/v1/remote/acq/clear`),
    /// resetting cached dead-time and unlocking the session channel count.
    ///
    /// # Errors
    /// Returns transport or non-2xx HTTP errors.
    pub async fn clear(&self) -> Result<()> {
        self.client.clear().await
    }

    /// Returns the most recently computed spectrum dead-time percentage (`0.0..=100.0`), if any.
    pub async fn latest_dead_time_pct(&self) -> Option<f64> {
        self.client.latest_dead_time_pct().await
    }

    /// Returns the currently locked spectrum channel count, or `None` if unlocked.
    pub async fn locked_channels(&self) -> Option<usize> {
        self.client.locked_channels().await
    }

    pub(crate) const fn new(client: &'client DetectiveXHttp<T>) -> Self {
        Self { client }
    }

    /// Fetches the current accumulated spectrum (`GET /remote/v1/measurement/spectrum`).
    ///
    /// Locks the expected channel count on the first valid read and rejects mid-session
    /// channel-count changes with [`crate::DetectiveXError::Protocol`] until [`Self::clear`] or
    /// [`Self::unlock_channel_count`] is called.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors.
    pub async fn read_spectrum(&self) -> Result<HttpSpectrum> {
        self.client.read_spectrum().await
    }

    /// Starts spectrum acquisition (`PUT /remote/v1/remote/acq/start`).
    ///
    /// # Errors
    /// Returns [`crate::DetectiveXError::AlreadyAcquiring`] if the instrument responds with HTTP
    /// `409 Conflict` or `423 Locked`, or transport/HTTP errors on failure.
    pub async fn start(&self) -> Result<()> {
        self.client.start().await
    }

    /// Starts spectrum acquisition if idle, returning `Ok(true)` if newly started or
    /// `Ok(false)` if the instrument was already acquiring (`409`/`423`).
    ///
    /// # Errors
    /// Propagates any transport or non-`409`/`423` HTTP error.
    pub async fn start_or_continue(&self) -> Result<bool> {
        self.client.start_or_continue().await
    }

    /// Stops spectrum acquisition (`PUT /remote/v1/remote/acq/stop`).
    ///
    /// # Errors
    /// Returns transport or non-2xx HTTP errors.
    pub async fn stop(&self) -> Result<()> {
        self.client.stop().await
    }

    /// Unlocks the cached session spectrum channel count so the next read establishes a new length.
    pub async fn unlock_channel_count(&self) {
        self.client.unlock_channel_count().await;
    }
}

impl<T: HttpTransport> Copy for HttpAcquisitionControl<'_, T> {}

impl<T: HttpTransport> Clone for HttpAcquisitionControl<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: HttpTransport> fmt::Debug for HttpAcquisitionControl<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpAcquisitionControl")
            .field("base_url", &self.client.base_url())
            .finish()
    }
}

/// Borrowed telemetry handle for [`DetectiveXHttp`] (`instrumentStatus` and `doseCountRate`).
pub struct HttpTelemetryControl<'client, T: HttpTransport = Box<dyn HttpTransport>> {
    client: &'client DetectiveXHttp<T>,
}

impl<'client, T: HttpTransport> HttpTelemetryControl<'client, T> {
    /// Queries `GET /remote/v1/instrumentStatus` and maps it into [`CrystalTelemetry`].
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors.
    pub async fn crystal_telemetry(&self) -> Result<CrystalTelemetry> {
        self.client.crystal_telemetry().await
    }

    /// Queries `GET /remote/v1/instrumentStatus` and returns the HPGe crystal temperature in °C.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors.
    pub async fn crystal_temperature_c(&self) -> Result<Option<f64>> {
        self.client.crystal_temperature_c().await
    }

    /// Queries `GET /remote/v1/measurement/doseCountRate` for Gamma and optional Neutron rates.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors.
    pub async fn dose_count_rate(&self) -> Result<DoseCountRate> {
        self.client.read_dose_count_rate().await
    }

    /// Queries `GET /remote/v1/instrumentStatus` and returns the validated GPS fix, if available.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors.
    pub async fn gps(&self) -> Result<Option<GpsFix>> {
        Ok(self.client.instrument_status().await?.gps)
    }

    /// Queries `GET /remote/v1/instrumentStatus` for battery, HPGe crystal temperature, and GPS.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors.
    pub async fn instrument_status(&self) -> Result<HttpInstrumentStatus> {
        self.client.instrument_status().await
    }

    pub(crate) const fn new(client: &'client DetectiveXHttp<T>) -> Self {
        Self { client }
    }
}

impl<T: HttpTransport> Copy for HttpTelemetryControl<'_, T> {}

impl<T: HttpTransport> Clone for HttpTelemetryControl<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: HttpTransport> fmt::Debug for HttpTelemetryControl<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTelemetryControl")
            .field("base_url", &self.client.base_url())
            .finish()
    }
}

/// Borrowed energy calibration handle for [`DetectiveXHttp`].
pub struct HttpCalibrationControl<'client, T: HttpTransport = Box<dyn HttpTransport>> {
    client: &'client DetectiveXHttp<T>,
}

impl<'client, T: HttpTransport> HttpCalibrationControl<'client, T> {
    /// Returns the most recently cached energy calibration, if available.
    pub async fn cached(&self) -> Option<Calibration> {
        self.client.cached_calibration().await
    }

    /// Fetches fresh polynomial calibration from `GET /remote/v1/calibration` and updates the cache.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors.
    pub async fn fetch(&self) -> Result<Calibration> {
        self.client.fetch_calibration().await
    }

    pub(crate) const fn new(client: &'client DetectiveXHttp<T>) -> Self {
        Self { client }
    }
}

impl<T: HttpTransport> Copy for HttpCalibrationControl<'_, T> {}

impl<T: HttpTransport> Clone for HttpCalibrationControl<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: HttpTransport> fmt::Debug for HttpCalibrationControl<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpCalibrationControl")
            .field("base_url", &self.client.base_url())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::MockHttpTransport;

    fn assert_copy_clone_debug<T: Copy + Clone + fmt::Debug>() {}

    #[test]
    fn http_handles_are_copy_clone_debug() {
        assert_copy_clone_debug::<HttpAcquisitionControl<'_, MockHttpTransport>>();
        assert_copy_clone_debug::<HttpTelemetryControl<'_, MockHttpTransport>>();
        assert_copy_clone_debug::<HttpCalibrationControl<'_, MockHttpTransport>>();
        assert_copy_clone_debug::<HttpAcquisitionControl<'_, Box<dyn HttpTransport>>>();
        assert_copy_clone_debug::<HttpTelemetryControl<'_, Box<dyn HttpTransport>>>();
        assert_copy_clone_debug::<HttpCalibrationControl<'_, Box<dyn HttpTransport>>>();
    }

    #[tokio::test]
    async fn handles_delegate_acquisition_telemetry_and_calibration_cleanly() {
        let mock = MockHttpTransport::new("10.0.0.50");
        let client = DetectiveXHttp::connect_transport(mock).await.unwrap();

        let acq = client.acquisition();
        let acq_copy = acq;
        assert!(format!("{acq_copy:?}").contains("http://10.0.0.50"));

        let tel = client.telemetry();
        let tel_copy = tel;
        assert!(format!("{tel_copy:?}").contains("http://10.0.0.50"));

        let cal = client.calibration();
        let cal_copy = cal;
        assert!(format!("{cal_copy:?}").contains("http://10.0.0.50"));

        // Calibration cached during connect_transport and refreshable via handle
        assert!(cal.cached().await.is_some());
        let fetched_cal = cal.fetch().await.unwrap();
        assert_eq!(fetched_cal.model, "Polynomial");

        // Telemetry handle methods
        let status = tel.instrument_status().await.unwrap();
        assert_eq!(status.battery_pct, Some(88));
        let crystal = tel.crystal_telemetry().await.unwrap();
        assert_eq!(crystal.battery_pct, Some(88));
        let temp_c = tel.crystal_temperature_c().await.unwrap().unwrap();
        assert!((temp_c - (85.15 - 273.15)).abs() < 1e-9_f64);
        let gps = tel.gps().await.unwrap().unwrap();
        assert!((gps.latitude - 52.52).abs() < 1e-12_f64);
        let rates = tel.dose_count_rate().await.unwrap();
        assert!((rates.gamma.count_rate_cps - 88.0).abs() < 1e-12_f64);

        // Acquisition handle methods
        assert!(acq.start_or_continue().await.unwrap());
        assert!(!acq.start_or_continue().await.unwrap());
        let spec = acq.read_spectrum().await.unwrap();
        assert_eq!(spec.len(), 8);
        assert_eq!(acq.locked_channels().await, Some(8));
        assert!(acq.latest_dead_time_pct().await.is_some());
        acq.unlock_channel_count().await;
        assert_eq!(acq.locked_channels().await, None);
        acq.stop().await.unwrap();
        acq.clear().await.unwrap();
        assert_eq!(acq.latest_dead_time_pct().await, None);
    }
}
