//! Ignored, strictly non-destructive read-only hardware smoke tests.
//!
//! Run against a physical instrument with:
//! - USB: `cargo test --test hardware_smoke live_usb_smoke_readonly -- --ignored --nocapture`
//! - RS-232: `DIGIDART_SERIAL_PORT=/dev/ttyUSB0 cargo test --test hardware_smoke live_serial_smoke_readonly -- --ignored --nocapture`

#[cfg(test)]
mod tests {
    #[cfg(any(feature = "usb", feature = "serial"))]
    use std::io::Write as _;

    #[cfg(any(feature = "usb", feature = "serial"))]
    use digidart::{DigiDart, DigiDartModel, PowerUpAlert};

    #[cfg(any(feature = "usb", feature = "serial"))]
    const fn model_label(model: DigiDartModel) -> &'static str {
        match model {
            DigiDartModel::DigiDart => "DigiDart",
            DigiDartModel::DigiDartLf => "DigiDartLf",
        }
    }

    #[cfg(any(feature = "usb", feature = "serial"))]
    fn alert_label(alert: Option<PowerUpAlert>) -> String {
        alert.map_or_else(|| "none".to_owned(), |item| item.to_string())
    }

    #[cfg(feature = "usb")]
    #[tokio::test]
    #[ignore = "requires a physically attached ORTEC digiDART/digiDART-LF USB device"]
    async fn live_usb_smoke_readonly() {
        let devices = DigiDart::list_usb_devices().expect("USB enumeration failed");
        assert!(
            !devices.is_empty(),
            "no ORTEC digiDART/digiDART-LF USB device found"
        );

        let dart = DigiDart::connect_usb()
            .await
            .expect("failed to connect to USB digiDART");
        let version = dart.device().version().await.expect("version query failed");
        let serial = dart
            .device()
            .serial_number()
            .await
            .expect("serial_number query failed");
        let features = dart.device().features();
        let status = dart.status().await.expect("status query failed");
        let conv_gain = dart
            .adc()
            .conversion_gain()
            .await
            .expect("conversion_gain query failed");
        let spectrum = dart
            .read_spectrum(0..8_193)
            .await
            .expect("read_spectrum(0..8193) failed");

        assert_eq!(spectrum.counts.len(), 8_193);
        assert_eq!(spectrum.roi_flags.len(), 8_193);
        let alert = dart.take_power_up_alert().await;
        let warnings = dart.last_warnings().await;
        let mut stdout = std::io::stdout().lock();
        drop(writeln!(
            stdout,
            "USB OK: model={} version={version} serial={serial} features={} conv_gain={conv_gain} active={} live_ticks={} true_ticks={} ch0={} ch8192={} alert={} warnings={warnings}",
            model_label(dart.model()),
            features.count_ones(),
            status.is_active(),
            status.live_ticks,
            status.true_ticks,
            spectrum.counts.first().copied().unwrap_or(0),
            spectrum.counts.get(8_192).copied().unwrap_or(0),
            alert_label(alert),
        ));
    }

    #[cfg(feature = "serial")]
    #[tokio::test]
    #[ignore = "requires a physically attached ORTEC digiDART RS-232 port (DIGIDART_SERIAL_PORT)"]
    async fn live_serial_smoke_readonly() {
        let port = std::env::var("DIGIDART_SERIAL_PORT")
            .expect("set DIGIDART_SERIAL_PORT (e.g. /dev/ttyUSB0) before running");

        let dart = DigiDart::connect_serial(&port)
            .await
            .expect("failed to connect to RS-232 digiDART");
        let version = dart.device().version().await.expect("version query failed");
        let serial = dart
            .device()
            .serial_number()
            .await
            .expect("serial_number query failed");
        let features = dart.device().features();
        let status = dart.status().await.expect("status query failed");
        let spectrum = dart
            .read_spectrum(0..130)
            .await
            .expect("read_spectrum(0..130) failed");

        assert_eq!(spectrum.counts.len(), 130);
        assert_eq!(spectrum.roi_flags.len(), 130);
        let alert = dart.take_power_up_alert().await;
        let warnings = dart.last_warnings().await;
        let mut stdout = std::io::stdout().lock();
        drop(writeln!(
            stdout,
            "Serial OK: port={port} model={} version={version} serial={serial} features={} active={} live_ticks={} true_ticks={} ch0={} ch129={} alert={} warnings={warnings}",
            model_label(dart.model()),
            features.count_ones(),
            status.is_active(),
            status.live_ticks,
            status.true_ticks,
            spectrum.counts.first().copied().unwrap_or(0),
            spectrum.counts.get(129).copied().unwrap_or(0),
            alert_label(alert),
        ));
    }
}
