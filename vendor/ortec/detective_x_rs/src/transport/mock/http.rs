//! Stateful in-memory `/remote/v1/...` HTTP/JSON mock transport.

use std::collections::VecDeque;
use std::sync::Mutex;

use crate::error::{DetectiveXError, Result};
use crate::transport::{
    BoxFuture, HttpMethod, HttpResponse, HttpTransport, normalize_base_url,
};
use crate::types::{GpsFix, RetryPolicy};

/// Wire-level record of a single [`HttpTransport::request`] call captured by [`MockHttpTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedHttpRequest {
    /// HTTP method (`GET` or `PUT`).
    pub method: HttpMethod,
    /// Relative REST path requested.
    pub path: String,
    /// Retry policy requested by the caller.
    pub retry: RetryPolicy,
}

/// Simulated detector channel entry for `GET /remote/v1/measurement/doseCountRate`.
#[derive(Debug, Clone, PartialEq)]
pub struct MockHttpDoseChannel {
    /// Count rate unit string (typically `"cps"`).
    pub count_unit: String,
    /// Count rate numeric value.
    pub count_value: f64,
    /// Detector type string (`"Gamma"` or `"Neutron"`).
    pub detector_type: String,
    /// Dose rate unit string (for example, `"µSv/h"`, `"nSv/h"`, `"mRem/h"`, or mojibake `"ÂµSv/h"`).
    pub dose_unit: String,
    /// Dose rate numeric value in [`Self::dose_unit`].
    pub dose_value: f64,
    /// Remark string (`"Current"`).
    pub remark: String,
}

#[derive(Debug)]
struct MockHttpState {
    acquiring: bool,
    already_acquiring_status: u16,
    battery_pct: f64,
    calibration_coeffs: Option<Vec<f64>>,
    calibration_model: String,
    channel_data: Vec<f64>,
    crystal_temp_k: f64,
    gamma: MockHttpDoseChannel,
    gps: Option<GpsFix>,
    live_time_iso: String,
    neutron: Option<MockHttpDoseChannel>,
    next_results: VecDeque<Result<HttpResponse>>,
    real_time_iso: String,
    requests: Vec<RecordedHttpRequest>,
}

/// Stateful in-memory `/remote/v1/...` HTTP/JSON responder implementing [`HttpTransport`].
///
/// Faithfully models every `Detective-X` REST endpoint in
/// `docs/architecture/detective-x-protocol.md` §3.1–§3.5, including `PascalCase` JSON schemas,
/// Kelvin crystal temperature, optional GPS coordinates, missing calibration (`404`),
/// already-acquiring `409`/`423` rejection, transient `503` fault injection, and full
/// request recording.
#[derive(Debug)]
pub struct MockHttpTransport {
    base_url: String,
    state: Mutex<MockHttpState>,
}

impl Default for MockHttpTransport {
    fn default() -> Self {
        Self::new("192.168.1.50")
    }
}

impl MockHttpTransport {
    /// Clears the recorded HTTP request log.
    pub fn clear_requests(&self) {
        self.lock_state().requests.clear();
    }

    /// Enqueues a raw [`DetectiveXError`] to be returned on the next [`HttpTransport::request`] call.
    pub fn inject_next_error(&self, err: DetectiveXError) {
        self.lock_state().next_results.push_back(Err(err));
    }

    /// Enqueues an arbitrary [`HttpResponse`] to be returned on the next request.
    pub fn inject_next_response(&self, response: HttpResponse) {
        self.lock_state().next_results.push_back(Ok(response));
    }

    /// Enqueues a retryable HTTP `503 Service Unavailable` error on the next request.
    pub fn inject_transient_503(&self) {
        self.inject_next_error(DetectiveXError::Http {
            status: Some(503),
            message: "Service Unavailable".to_owned(),
            retryable: true,
        });
    }

    /// Returns `true` if simulated acquisition is currently running.
    #[must_use]
    pub fn is_acquiring(&self) -> bool {
        self.lock_state().acquiring
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, MockHttpState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Creates a new stateful [`MockHttpTransport`] normalized from `address` with healthy
    /// default telemetry, polynomial calibration, 8-channel sample spectrum, and Gamma +
    /// Neutron dose/count rates.
    #[must_use]
    pub fn new(address: &str) -> Self {
        Self {
            base_url: normalize_base_url(address),
            state: Mutex::new(MockHttpState {
                acquiring: false,
                already_acquiring_status: 409,
                battery_pct: 87.6_f64,
                crystal_temp_k: 85.15_f64,
                gps: Some(GpsFix {
                    latitude: 52.52,
                    longitude: 13.405,
                }),
                calibration_model: "Polynomial".to_owned(),
                calibration_coeffs: Some(vec![0.12, 0.1831, 1.2e-7]),
                channel_data: vec![0.0, 4.0, 12.0, 25.0, 18.0, 7.0, 2.0, 0.0],
                live_time_iso: "PT42.5S".to_owned(),
                real_time_iso: "PT43.0S".to_owned(),
                gamma: MockHttpDoseChannel {
                    detector_type: "Gamma".to_owned(),
                    remark: "Current".to_owned(),
                    dose_unit: "µSv/h".to_owned(),
                    dose_value: 0.15,
                    count_unit: "cps".to_owned(),
                    count_value: 88.0,
                },
                neutron: Some(MockHttpDoseChannel {
                    detector_type: "Neutron".to_owned(),
                    remark: "Current".to_owned(),
                    dose_unit: "uSv/h".to_owned(),
                    dose_value: 0.02,
                    count_unit: "cps".to_owned(),
                    count_value: 1.5,
                }),
                next_results: VecDeque::new(),
                requests: Vec::new(),
            }),
        }
    }

    /// Returns a snapshot of all recorded HTTP requests in chronological order.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedHttpRequest> {
        self.lock_state().requests.clone()
    }

    /// Sets whether acquisition is currently running.
    pub fn set_acquiring(&self, acquiring: bool) {
        self.lock_state().acquiring = acquiring;
    }

    /// Sets the HTTP status code returned by `PUT /remote/v1/remote/acq/start` when already
    /// acquiring (defaults to `409`; can be set to `423`).
    pub fn set_already_acquiring_status(&self, status: u16) {
        self.lock_state().already_acquiring_status = status;
    }

    /// Sets simulated battery percentage (`f64`).
    pub fn set_battery_pct(&self, pct: f64) {
        self.lock_state().battery_pct = pct;
    }

    /// Sets or clears polynomial calibration coefficients (`None` causes `GET /calibration`
    /// to return HTTP `404 Not Found`).
    pub fn set_calibration_coefficients(&self, coeffs: Option<Vec<f64>>) {
        self.lock_state().calibration_coeffs = coeffs;
    }

    /// Overrides the calibration `"Model"` string (defaults to `"Polynomial"`).
    pub fn set_calibration_model<Model: Into<String>>(&self, model: Model) {
        self.lock_state().calibration_model = model.into();
    }

    /// Sets simulated HPGe crystal temperature in Kelvin (`f64`).
    pub fn set_crystal_temp_k(&self, temp_k: f64) {
        self.lock_state().crystal_temp_k = temp_k;
    }

    /// Sets simulated Gamma and optional Neutron dose/count rate entries.
    pub fn set_dose_count_rate(
        &self,
        gamma: MockHttpDoseChannel,
        neutron: Option<MockHttpDoseChannel>,
    ) {
        let mut st = self.lock_state();
        st.gamma = gamma;
        st.neutron = neutron;
    }

    /// Sets or clears simulated GPS coordinates (`None` omits `"Coordinates"` from JSON).
    pub fn set_gps(&self, gps: Option<GpsFix>) {
        self.lock_state().gps = gps;
    }

    /// Sets the simulated spectrum channel counts and ISO-8601 live/real durations.
    pub fn set_spectrum<Live: Into<String>, Real: Into<String>>(
        &self,
        channel_data: Vec<f64>,
        live_time_iso: Live,
        real_time_iso: Real,
    ) {
        let mut st = self.lock_state();
        st.channel_data = channel_data;
        st.live_time_iso = live_time_iso.into();
        st.real_time_iso = real_time_iso.into();
    }
}

impl HttpTransport for MockHttpTransport {
    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn request<'fut>(
        &'fut self,
        method: HttpMethod,
        path: &'fut str,
        retry: RetryPolicy,
    ) -> BoxFuture<'fut, Result<HttpResponse>> {
        Box::pin(async move {
            let mut st = self.lock_state();
            st.requests.push(RecordedHttpRequest {
                method,
                path: path.to_owned(),
                retry,
            });
            if let Some(injected) = st.next_results.pop_front() {
                drop(st);
                return injected;
            }
            let response = handle_mock_http_request(&mut st, method, path);
            drop(st);
            response
        })
    }
}

fn handle_mock_http_request(
    st: &mut MockHttpState,
    method: HttpMethod,
    path: &str,
) -> Result<HttpResponse> {
    match method {
        HttpMethod::Get => handle_mock_http_get(st, path),
        HttpMethod::Put => Ok(handle_mock_http_put(st, path)),
    }
}

fn handle_mock_http_get(st: &MockHttpState, path: &str) -> Result<HttpResponse> {
    match path {
        "/remote/v1/instrumentStatus" => {
            let mut inner = serde_json::Map::new();
            inner.insert("Battery".to_owned(), serde_json::json!(st.battery_pct));
            inner.insert(
                "CrystalTemperature".to_owned(),
                serde_json::json!(st.crystal_temp_k),
            );
            if let Some(gps) = st.gps {
                inner.insert(
                    "Coordinates".to_owned(),
                    serde_json::json!([gps.latitude, gps.longitude]),
                );
            }
            let payload = serde_json::json!({ "InstrumentStatus": inner });
            let body = serde_json::to_vec(&payload).map_err(|err| {
                DetectiveXError::Protocol(format!("failed to serialize mock HTTP response: {err}"))
            })?;
            Ok(HttpResponse { status: 200, body })
        }
        "/remote/v1/calibration" => match &st.calibration_coeffs {
            Some(coeffs) => {
                let payload = serde_json::json!({
                    "CalibrationType": {
                        "EquationModel": {
                            "Model": st.calibration_model,
                            "Coefficients": coeffs,
                        }
                    }
                });
                let body = serde_json::to_vec(&payload).map_err(|err| {
                    DetectiveXError::Protocol(format!(
                        "failed to serialize mock HTTP response: {err}"
                    ))
                })?;
                Ok(HttpResponse { status: 200, body })
            }
            None => Ok(HttpResponse {
                status: 404,
                body: b"Calibration not available".to_vec(),
            }),
        },
        "/remote/v1/measurement/spectrum" => {
            let payload = serde_json::json!({
                "Measurement": {
                    "Spectrum": {
                        "ChannelData": st.channel_data,
                        "LiveTime": st.live_time_iso,
                        "RealTime": st.real_time_iso,
                    }
                }
            });
            let body = serde_json::to_vec(&payload).map_err(|err| {
                DetectiveXError::Protocol(format!("failed to serialize mock HTTP response: {err}"))
            })?;
            Ok(HttpResponse { status: 200, body })
        }
        "/remote/v1/measurement/doseCountRate" => {
            let mut entries = vec![dose_channel_json(&st.gamma)];
            if let Some(neutron) = &st.neutron {
                entries.push(dose_channel_json(neutron));
            }
            let payload = serde_json::json!({
                "Measurement": {
                    "CountDoseData": entries
                }
            });
            let body = serde_json::to_vec(&payload).map_err(|err| {
                DetectiveXError::Protocol(format!("failed to serialize mock HTTP response: {err}"))
            })?;
            Ok(HttpResponse { status: 200, body })
        }
        _ => Ok(HttpResponse {
            status: 404,
            body: b"Not Found".to_vec(),
        }),
    }
}

fn handle_mock_http_put(st: &mut MockHttpState, path: &str) -> HttpResponse {
    match path {
        "/remote/v1/remote/acq/start" => {
            if st.acquiring {
                HttpResponse {
                    status: st.already_acquiring_status,
                    body: b"Acquisition already running".to_vec(),
                }
            } else {
                st.acquiring = true;
                HttpResponse {
                    status: 200,
                    body: Vec::new(),
                }
            }
        }
        "/remote/v1/remote/acq/stop" => {
            st.acquiring = false;
            HttpResponse {
                status: 200,
                body: Vec::new(),
            }
        }
        "/remote/v1/remote/acq/clear" => {
            st.channel_data.fill(0.0_f64);
            "PT0S".clone_into(&mut st.live_time_iso);
            "PT0S".clone_into(&mut st.real_time_iso);
            HttpResponse {
                status: 200,
                body: Vec::new(),
            }
        }
        _ => HttpResponse {
            status: 404,
            body: b"Not Found".to_vec(),
        },
    }
}

fn dose_channel_json(ch: &MockHttpDoseChannel) -> serde_json::Value {
    serde_json::json!({
        "DetectorType": ch.detector_type,
        "Remark": ch.remark,
        "DoseRate": [
            { "unit": ch.dose_unit, "value": ch.dose_value }
        ],
        "CountRate": { "unit": ch.count_unit, "value": ch.count_value }
    })
}
