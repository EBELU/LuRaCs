//! Ignored, strictly non-destructive hardware smoke tests for real attached ORTEC
//! `digiBASE`, `digiBASE-RH`, and `digiBASE-E` units.
//!
//! Run against physical instruments with:
//! - USB:
//!   `cargo test --test hardware_smoke usb_digibase_hardware_smoke -- --ignored --nocapture`
//!   (Optionally set `DIGIBASE_RBF_DIR=/path/to/rbf/dir` if connecting to a cold, unconfigured unit.)
//! - Ethernet:
//!   `cargo test --test hardware_smoke ethernet_digibase_e_hardware_smoke -- --ignored --nocapture`
//!   (Optionally set `DIGIBASE_E_ADDR=192.168.1.50:41598` to skip UDP broadcast discovery.)

#[cfg(test)]
mod tests {
    #[cfg(any(feature = "usb", feature = "ethernet"))]
    use std::io::Write as _;

    #[cfg(feature = "ethernet")]
    const fn eth_mode_label(mode: digibase::EthernetAcquisitionMode) -> &'static str {
        match mode {
            digibase::EthernetAcquisitionMode::Pha => "Pha",
            digibase::EthernetAcquisitionMode::List => "List",
            digibase::EthernetAcquisitionMode::Sample => "Sample",
            digibase::EthernetAcquisitionMode::Test => "Test",
        }
    }

    #[cfg(feature = "usb")]
    const fn usb_mode_label(mode: digibase::AcquisitionMode) -> &'static str {
        match mode {
            digibase::AcquisitionMode::Pha => "Pha",
            digibase::AcquisitionMode::List => "List",
            digibase::AcquisitionMode::Sample => "Sample",
        }
    }

    #[cfg(feature = "usb")]
    #[tokio::test]
    #[ignore = "requires a physically attached ORTEC digiBASE or digiBASE-RH USB device"]
    async fn usb_digibase_hardware_smoke() {
        use std::path::PathBuf;

        use digibase::{AcquisitionMode, DigiBaseUsb, FpgaSource};

        let devices = DigiBaseUsb::list_devices().expect("USB enumeration failed");
        assert!(
            !devices.is_empty(),
            "no ORTEC digiBASE (PID 0x000F) or digiBASE-RH (PID 0x001F) USB device found"
        );
        let mut stdout = std::io::stdout().lock();
        drop(writeln!(
            stdout,
            "Found {} USB digiBASE device(s)",
            devices.len()
        ));

        let fpga_source = std::env::var_os("DIGIBASE_RBF_DIR")
            .map(PathBuf::from)
            .map(FpgaSource::Directory);

        let dev = DigiBaseUsb::connect_first(fpga_source.as_ref())
            .await
            .expect("failed to connect to USB digiBASE");

        let configured = dev
            .fpga()
            .is_configured()
            .await
            .expect("IsFPGAConfigured failed");
        assert!(
            configured,
            "USB digiBASE FPGA is unconfigured; set DIGIBASE_RBF_DIR to a directory containing digiBase.rbf / digiBaseRH.rbf"
        );

        let info = dev.device_info().await.expect("device_info query failed");
        let hv = dev.hv().status().await.expect("hv().status() failed");
        let status = dev
            .acquisition()
            .status()
            .await
            .expect("acquisition().status() failed");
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
            assert_eq!(spectrum.len(), 1024);
            drop(writeln!(
                stdout,
                "USB OK: model={} serial={} fw={} mode={} hv_en={} hv_target={:.1}V hv_act={:.1}V running={} lt={:.2}s rt={:.2}s ch0={} ch512={} ch1023={}",
                info.model,
                info.serial.as_deref().unwrap_or("-"),
                info.firmware_version.as_deref().unwrap_or("-"),
                usb_mode_label(mode),
                hv.enabled,
                hv.target_volts,
                hv.actual_volts,
                status.is_running(),
                status.live_time.as_secs_f64(),
                status.real_time.as_secs_f64(),
                spectrum.counts.first().copied().unwrap_or(0),
                spectrum.counts.get(512).copied().unwrap_or(0),
                spectrum.counts.get(1023).copied().unwrap_or(0),
            ));
        } else {
            drop(writeln!(
                stdout,
                "USB OK: model={} serial={} fw={} mode={} hv_en={} hv_target={:.1}V hv_act={:.1}V running={} lt={:.2}s rt={:.2}s (skipping PHA read_spectrum to avoid draining non-PHA buffer/FIFO)",
                info.model,
                info.serial.as_deref().unwrap_or("-"),
                info.firmware_version.as_deref().unwrap_or("-"),
                usb_mode_label(mode),
                hv.enabled,
                hv.target_volts,
                hv.actual_volts,
                status.is_running(),
                status.live_time.as_secs_f64(),
                status.real_time.as_secs_f64(),
            ));
        }
    }

    #[cfg(feature = "ethernet")]
    #[tokio::test]
    #[ignore = "requires a reachable ORTEC digiBASE-E Ethernet device (or DIGIBASE_E_ADDR)"]
    async fn ethernet_digibase_e_hardware_smoke() {
        use std::time::Duration;

        use digibase::{DigiBaseE, EthernetAcquisitionMode, EthernetConfig};

        let mut stdout = std::io::stdout().lock();
        let target = if let Ok(addr) = std::env::var("DIGIBASE_E_ADDR") {
            addr
        } else {
            let found = DigiBaseE::discover(Duration::from_secs(2))
                .await
                .expect("UDP discovery failed");
            let first = found.first().expect(
                "no ORTEC digiBASE-E discovered via UDP broadcast; set DIGIBASE_E_ADDR=ip:41598",
            );
            drop(writeln!(
                stdout,
                "Discovered {} digiBASE-E unit(s) (first={} at {}:{})",
                found.len(),
                first.name,
                first.addr,
                first.tcp_port,
            ));
            format!("{}:{}", first.addr, first.tcp_port)
        };

        let dev = DigiBaseE::connect(&target, EthernetConfig::default())
            .await
            .expect("failed to connect to digiBASE-E");

        let info = dev
            .telemetry()
            .device_info()
            .await
            .expect("device_info query failed");
        let det_c = dev
            .telemetry()
            .detector_temperature_c()
            .await
            .expect("detector_temperature_c failed");
        let pcb_c = dev
            .telemetry()
            .pcb_temperature_c()
            .await
            .expect("pcb_temperature_c failed");
        let hv = dev.hv().status().await.expect("hv().status() failed");
        let status = dev
            .acquisition()
            .status()
            .await
            .expect("acquisition().status() failed");
        let mode = dev
            .acquisition()
            .mode()
            .await
            .expect("acquisition().mode() failed");

        if mode == EthernetAcquisitionMode::Pha {
            let spectrum = dev
                .acquisition()
                .read_spectrum()
                .await
                .expect("read_spectrum() failed");
            assert_ne!(spectrum.len(), 0);
            drop(writeln!(
                stdout,
                "Ethernet OK: target={target} model={} fw={} mode={} det_c={det_c:.2}C pcb_c={pcb_c:.2}C hv_en={} hv_target={:.1}V hv_act={:.1}V running={} lt={:.2}s rt={:.2}s channels={} ch0={}",
                info.model,
                info.firmware_version.as_deref().unwrap_or("-"),
                eth_mode_label(mode),
                hv.enabled,
                hv.target_volts,
                hv.actual_volts,
                status.is_running(),
                status.live_time.as_secs_f64(),
                status.real_time.as_secs_f64(),
                spectrum.len(),
                spectrum.counts.first().copied().unwrap_or(0),
            ));
        } else {
            drop(writeln!(
                stdout,
                "Ethernet OK: target={target} model={} fw={} mode={} det_c={det_c:.2}C pcb_c={pcb_c:.2}C hv_en={} hv_target={:.1}V hv_act={:.1}V running={} lt={:.2}s rt={:.2}s (skipping PHA read_spectrum to avoid draining non-PHA buffer/FIFO)",
                info.model,
                info.firmware_version.as_deref().unwrap_or("-"),
                eth_mode_label(mode),
                hv.enabled,
                hv.target_volts,
                hv.actual_volts,
                status.is_running(),
                status.live_time.as_secs_f64(),
                status.real_time.as_secs_f64(),
            ));
        }
    }
}
