//! Ignored, strictly non-destructive hardware smoke tests for physically attached
//! ORTEC `Detective-X` and legacy `Detective`-family USB or network HTTP instruments.
//!
//! These tests NEVER disable HV, NEVER clear spectrum memory, and NEVER start or stop
//! acquisition.
//!
//! Run against physical instruments with:
//! - USB:
//!   `cargo test --test hardware_smoke usb_detective_x_hardware_smoke -- --ignored --nocapture`
//! - HTTP:
//!   `DETECTIVE_X_HTTP_URL=192.168.1.50 cargo test --test hardware_smoke http_detective_x_hardware_smoke -- --ignored --nocapture`

#[cfg(test)]
mod tests {
    #[cfg(any(feature = "usb", feature = "http"))]
    use std::io::Write as _;

    #[cfg(feature = "usb")]
    const fn mode_label(mode: detective_x::AcquisitionMode) -> &'static str {
        match mode {
            detective_x::AcquisitionMode::Pha => "Pha",
            detective_x::AcquisitionMode::List => "List",
            detective_x::AcquisitionMode::Sample => "Sample",
        }
    }

    #[cfg(feature = "usb")]
    #[tokio::test]
    #[ignore = "requires a physically attached ORTEC Detective-X or Detective-family USB device"]
    async fn usb_detective_x_hardware_smoke() {
        use detective_x::{AcquisitionMode, DetectiveXUsb};

        let devices = DetectiveXUsb::list_devices().expect("USB enumeration failed");
        assert!(
            !devices.is_empty(),
            "no ORTEC VID 0x0A2D Detective-X or Detective-family USB device found"
        );
        let mut stdout = std::io::stdout().lock();
        drop(writeln!(
            stdout,
            "Found {} USB Detective device(s)",
            devices.len()
        ));

        let dev = DetectiveXUsb::connect_first()
            .await
            .expect("failed to connect non-destructively to USB Detective device");

        let info = dev
            .system()
            .device_info()
            .await
            .expect("device_info query failed");
        let hv = dev.hv().status().await.expect("hv().status() failed");
        let telemetry = dev
            .cooler()
            .telemetry()
            .await
            .expect("cooler().telemetry() failed");
        let mode = dev
            .acquisition()
            .mode()
            .await
            .expect("acquisition().mode() failed");

        if mode == AcquisitionMode::Pha {
            let spectrum = dev
                .acquisition()
                .read_spectrum()
                .await
                .expect("read_spectrum() failed");
            assert!(!spectrum.is_empty());
            let first = spectrum.counts.first().copied().expect("non-empty counts");
            let last = spectrum.counts.last().copied().expect("non-empty counts");
            drop(writeln!(
                stdout,
                "USB OK: model={} serial={} fw={} mode={} hv_en={} hv_target={:.1}V hv_act={:.1}V temp_c={:.2} channels={} ch0={first} ch_last={last}",
                info.model,
                info.serial.as_deref().unwrap_or("-"),
                info.firmware_version.as_deref().unwrap_or("-"),
                mode_label(mode),
                hv.enabled,
                hv.target_volts,
                hv.actual_volts,
                telemetry.crystal_temp_c.unwrap_or(f64::NAN),
                spectrum.len(),
            ));
        } else {
            drop(writeln!(
                stdout,
                "USB OK: model={} serial={} fw={} mode={} hv_en={} hv_target={:.1}V hv_act={:.1}V temp_c={:.2} (skipping read_spectrum to avoid Sample/List disruption)",
                info.model,
                info.serial.as_deref().unwrap_or("-"),
                info.firmware_version.as_deref().unwrap_or("-"),
                mode_label(mode),
                hv.enabled,
                hv.target_volts,
                hv.actual_volts,
                telemetry.crystal_temp_c.unwrap_or(f64::NAN),
            ));
        }
    }

    #[cfg(feature = "http")]
    #[tokio::test]
    #[ignore = "requires a reachable network ORTEC Detective-X unit (set DETECTIVE_X_HTTP_URL)"]
    async fn http_detective_x_hardware_smoke() {
        use detective_x::{DetectiveXHttp, HttpConfig};

        let mut stdout = std::io::stdout().lock();
        let url = match std::env::var("DETECTIVE_X_HTTP_URL") {
            Ok(val) if !val.trim().is_empty() => val,
            _ => {
                drop(writeln!(
                    stdout,
                    "Skipping HTTP smoke test: set DETECTIVE_X_HTTP_URL (for example, DETECTIVE_X_HTTP_URL=192.168.1.50) and re-run with -- --ignored --nocapture"
                ));
                return;
            }
        };

        let dev = DetectiveXHttp::connect(&url, HttpConfig::default())
            .await
            .expect("failed to connect non-destructively to HTTP Detective-X");

        // Read-only GET probes only (never PUT start/stop/clear).
        let status = dev
            .instrument_status()
            .await
            .expect("GET /remote/v1/instrumentStatus failed");
        let calibration = dev.cached_calibration().await;
        let rates = dev
            .read_dose_count_rate()
            .await
            .expect("GET /remote/v1/measurement/doseCountRate failed");
        let spectrum = dev
            .read_spectrum()
            .await
            .expect("GET /remote/v1/measurement/spectrum failed");
        assert!(!spectrum.is_empty());

        drop(writeln!(
            stdout,
            "HTTP OK: base_url={} batt={}% temp_c={:.2} cal_terms={} gamma_cps={:.2} gamma_usv_h={:.4} channels={} live={:.2}s real={:.2}s dead_time_pct={:.2}",
            dev.base_url(),
            status.battery_pct.unwrap_or(0),
            status.crystal_temp_c.unwrap_or(f64::NAN),
            calibration.map_or(0, |cal| cal.coefficients.len()),
            rates.gamma.count_rate_cps,
            rates.gamma.dose_rate_usv_h,
            spectrum.len(),
            spectrum.live_time.as_secs_f64(),
            spectrum.real_time.as_secs_f64(),
            spectrum.dead_time_pct.unwrap_or(0.0_f64),
        ));
    }
}
