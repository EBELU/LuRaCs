#![cfg_attr(coverage_nightly, feature(coverage_attribute))]

//! `LuRaCs` binary entry point.
//!
//! Bootstrap sequence:
//!
//! 1. Install the process-wide `rustls` crypto provider.
//! 2. Parse CLI arguments (`--headless`, `--debug`, device/GPS/ROI/map options).
//! 3. Initialize structured logging with an in-memory ring buffer.
//! 4. Load user settings from disk (falling back to defaults if absent).
//! 5. Construct `RunManager`, `SpectrumManager`, `RoiManager`,
//!    `SpectrogramManager`, and `IoManager`.
//! 6. Run startup file indexing and load discovered instruments.
//! 7. Dispatch startup CLI flags (mock/Bluetooth/USB/network devices, ROIs,
//!    serial GPS).
//! 8. Delegate to either `luracs_headless::run_headless` (`--headless`) or
//!    `luracs_egui::run_gui` (default desktop GUI).

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use clap::Parser;

use luracs_core::settings::{Settings, SharedSettings, SharedSettingsExt as _};
use luracs_core::{
    DebugMockKind, IoManager, NewRoi, RunManager, SpectrogramManager, SpectrumManager,
};

#[derive(Parser, Debug)]
#[command(name = "LuRaCs", version = env!("CARGO_PKG_VERSION"))]
struct Cli {
    // NOTE: Underscore aliases preserve backward-compatible flag spellings
    // alongside clap's default kebab-case flags.
    #[arg(long = "bluetooth", alias = "ble", num_args = 1..)]
    bluetooth: Option<Vec<String>>,

    #[arg(long, alias = "clear_local_cache")]
    clear_local_cache: bool,

    /// Connect stateful in-memory mock detector(s) to test settings and UI without hardware.
    ///
    /// Defaults to `all` (every supported client: generic mock, RadiaCode 101/102/103/103G/110/Zero,
    /// RaySID, digiBASE USB/RH/E, digiDART USB/LF/Serial, Detective-X HTTP/USB, Micro-Detective USB,
    /// and identiFINDER R400). Pass a comma-separated subset such as `--debug radiacode-103g,raysid`.
    #[arg(
        long,
        num_args = 0..=1,
        default_missing_value = "all",
        value_name = "CLIENTS"
    )]
    debug: Option<String>,

    #[arg(long)]
    headless: bool,

    #[arg(long, alias = "import_rois")]
    import_rois: Option<PathBuf>,

    #[arg(long, alias = "import_spectrum", num_args = 1..)]
    import_spectrum: Option<Vec<PathBuf>>,

    #[arg(long, alias = "map_file")]
    map_file: Option<PathBuf>,

    #[arg(long, alias = "map_url")]
    map_url: Option<String>,

    #[arg(long = "network", alias = "nw", num_args = 1..)]
    network: Option<Vec<String>>,

    #[arg(long, num_args = 1..)]
    nuclides: Option<Vec<String>>,

    /// `--roi <LOWER> <UPPER>`, repeatable.
    #[arg(long = "roi", num_args = 2, value_names = ["LOWER", "UPPER"], action = clap::ArgAction::Append)]
    roi: Option<Vec<f64>>,

    #[arg(long, alias = "serial_gps")]
    serial_gps: Option<String>,

    #[arg(long = "usb", num_args = 1..)]
    usb: Option<Vec<String>>,
}

fn scan_and_log_usb_devices() {
    let devices = luracs_core::scan_usb_devices();
    tracing::info!(count = devices.len(), "--usb: scanned USB devices");
    for dev in devices {
        // TODO(cli): Match scanned USB devices against registered detector wrappers and connect.
        tracing::debug!(?dev, "USB device found");
    }
}

fn add_network_devices(ips: &[String], run_manager: &mut RunManager) {
    for ip in ips {
        run_manager.add_network_detective_x(ip);
        tracing::info!(ip, "--network: added Detective-X device");
    }
}

fn import_cli_spectra(paths: &[PathBuf]) {
    for path in paths {
        if path.is_file() {
            // TODO(cli): Parse and import spectrum via IoManager and SpectrumManager.
            tracing::info!(path = %path.display(), "--import_spectrum: dispatch via IoManager");
        } else {
            tracing::warn!(path = %path.display(), "--import_spectrum: path is not a file, skipping");
        }
    }
}

fn add_cli_rois(bounds: &[f64], roi_manager: &mut luracs_core::RoiManager) {
    let chunks = bounds.as_chunks::<2>().0;
    for chunk in chunks {
        roi_manager.add_roi(NewRoi::new(chunk[0], chunk[1]));
    }
    tracing::info!(count = chunks.len(), "--roi: added ROIs");
}

fn dispatch_device_flags(
    cli: &Cli,
    run_manager: &mut RunManager,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(spec) = &cli.debug {
        let kinds = DebugMockKind::parse_list(spec)?;
        for &kind in &kinds {
            drop(run_manager.add_debug_mock(kind));
        }
        tracing::info!(count = kinds.len(), clients = %spec, "--debug: mock client(s) added");
    }

    if let Some(names) = &cli.bluetooth {
        tracing::info!(count = names.len(), "--bluetooth: connecting devices");
        run_manager.connect_bluetooth_list(names, Duration::from_secs(5))?;
    }

    if cli.usb.is_some() {
        scan_and_log_usb_devices();
    }

    if let Some(ips) = &cli.network {
        add_network_devices(ips, run_manager);
    }

    Ok(())
}

fn dispatch_input_flags(cli: &Cli, roi_manager: &mut luracs_core::RoiManager) {
    if let Some(paths) = &cli.import_spectrum {
        import_cli_spectra(paths);
    }

    if let Some(bounds) = &cli.roi {
        add_cli_rois(bounds, roi_manager);
    }

    if cli.map_url.is_some() && cli.map_file.is_some() {
        tracing::warn!("Both --map_url and --map_file given; ignoring both");
    }
}

fn dispatch_cli_args(
    cli: &Cli,
    _shared_settings: &SharedSettings,
    run_manager: &mut RunManager,
    roi_manager: &mut luracs_core::RoiManager,
) -> Result<(), Box<dyn std::error::Error>> {
    dispatch_device_flags(cli, run_manager)?;
    dispatch_input_flags(cli, roi_manager);

    if let Some(port) = &cli.serial_gps {
        tracing::info!(port = %port, "--serial_gps: connecting");
        run_manager.connect_serial_gps(port, 9600)?;
    }

    Ok(())
}

// NOTE: Touches the user's real $HOME settings file; excluded from coverage.
#[cfg_attr(coverage_nightly, coverage(off))]
fn load_settings(headless: bool) -> Result<SharedSettings, Box<dyn std::error::Error>> {
    let mut settings = Settings::new()?;
    if let Err(err) = settings.load() {
        // First run is not an error, but a corrupt file should still surface.
        tracing::warn!("Settings load warning: {err}");
    }
    settings.headless = headless;
    Ok(Arc::new(RwLock::new(settings)))
}

#[cfg_attr(coverage_nightly, coverage(off))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // INVARIANT: Install the process-wide rustls crypto provider before any
    // TLS client (map tile fetcher, network detectors) initializes. Ignoring
    // `Err` is safe because it only indicates a provider is already installed.
    drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
    let cli = Cli::parse();

    let log_buffer = luracs_core::logging::init_logging(cli.debug.is_some())?;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        headless = cli.headless,
        "LuRaCs starting"
    );

    let shared_settings = load_settings(cli.headless)?;

    let (mut run_manager, spectrum_manager, mut roi_manager, spectrogram_manager, mut io_manager) = {
        let settings = shared_settings.read_settings();
        (
            RunManager::from_settings(&settings)?,
            SpectrumManager::from_settings(&settings)?,
            luracs_core::RoiManager::new(),
            SpectrogramManager::new(),
            IoManager::from_settings(&settings),
        )
    };

    io_manager.file_index.run_index_all();
    io_manager.load_indexed_instruments();

    dispatch_cli_args(&cli, &shared_settings, &mut run_manager, &mut roi_manager)?;

    if cli.headless {
        luracs_headless::run_headless(
            run_manager,
            spectrum_manager,
            roi_manager,
            spectrogram_manager,
            io_manager,
            shared_settings,
        )?;
    } else {
        let (map_url, map_file) = if cli.map_url.is_some() && cli.map_file.is_some() {
            (None, None)
        } else {
            (cli.map_url, cli.map_file)
        };
        luracs_egui::run_gui(
            shared_settings,
            run_manager,
            spectrum_manager,
            roi_manager,
            spectrogram_manager,
            io_manager,
            log_buffer,
            map_url,
            map_file,
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_core::settings::{PathOverrides, Paths};

    #[test]
    fn bootstrap_helpers_dispatch_cli_and_shutdown() {
        let (shared, dir) = test_settings("bootstrap");

        let (_spectrum_manager, mut io_manager, mut run_manager) = {
            let settings = shared.read_settings();
            (
                SpectrumManager::from_settings(&settings).unwrap(),
                IoManager::from_settings(&settings),
                RunManager::from_settings(&settings).unwrap(),
            )
        };
        let mut roi_manager = luracs_core::RoiManager::new();

        let spectrum_file = dir.join("dummy.n42");
        std::fs::write(&spectrum_file, b"").unwrap();
        let missing_file = dir.join("missing.n42");
        let tiles_file = dir.join("tiles.pmtiles");

        let args: [&std::ffi::OsStr; 16] = [
            "LuRaCs".as_ref(),
            "--debug".as_ref(),
            "--roi".as_ref(),
            "100".as_ref(),
            "200".as_ref(),
            "--network".as_ref(),
            "192.168.0.10".as_ref(),
            "--import_spectrum".as_ref(),
            spectrum_file.as_os_str(),
            missing_file.as_os_str(),
            "--map_url".as_ref(),
            "https://example/{z}/{x}/{y}.png".as_ref(),
            "--map_file".as_ref(),
            tiles_file.as_os_str(),
            "--serial_gps".as_ref(),
            "Mock".as_ref(),
        ];
        let cli = Cli::try_parse_from(args).unwrap();

        dispatch_cli_args(&cli, &shared, &mut run_manager, &mut roi_manager).unwrap();

        let roi = roi_manager.get_roi("ROI_0").expect("ROI from --roi");
        assert_eq!(roi.roi_bound, (100.0_f64, 200.0_f64));
        assert!(run_manager.has_gps());

        // Startup discovery path with nothing indexed is a no-op
        io_manager.file_index.run_index_all();
        io_manager.load_indexed_instruments();

        let mut spectrogram_manager = SpectrogramManager::new();
        luracs_core::shutdown_all(&mut run_manager, &mut spectrogram_manager, &shared);
        assert!(shared.read_settings().paths.settings_file.exists());

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn cli_parsing() {
        let cli = Cli::try_parse_from([
            "LuRaCs",
            "--headless",
            "--debug",
            "--roi",
            "10",
            "20",
            "--roi",
            "30",
            "40",
            "--ble",
            "RadiaCode-102",
            "--nw",
            "10.0.0.1",
            "--map_url",
            "https://tiles/{z}/{x}/{y}.pbf",
            "--serial_gps",
            "Mock",
        ])
        .unwrap();
        assert!(cli.headless);
        assert_eq!(cli.debug.as_deref(), Some("all"));
        assert_eq!(cli.roi, Some(vec![10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64]));

        let subset = Cli::try_parse_from(["LuRaCs", "--debug", "radiacode,raysid"]).unwrap();
        assert_eq!(subset.debug.as_deref(), Some("radiacode,raysid"));
        assert_eq!(cli.bluetooth, Some(vec!["RadiaCode-102".to_owned()]));
        assert_eq!(cli.network, Some(vec!["10.0.0.1".to_owned()]));
        assert_eq!(cli.serial_gps.as_deref(), Some("Mock"));
        assert!(cli.map_file.is_none());

        // --roi requires exactly two values
        drop(Cli::try_parse_from(["LuRaCs", "--roi", "1"]).unwrap_err());
        // Kebab-case spellings are accepted too
        let kebab = Cli::try_parse_from([
            "LuRaCs",
            "--map-file",
            "tiles.pmtiles",
            "--serial-gps",
            "/dev/ttyUSB0",
            "--clear-local-cache",
        ])
        .unwrap();
        assert_eq!(kebab.map_file, Some(PathBuf::from("tiles.pmtiles")));
        assert_eq!(kebab.serial_gps.as_deref(), Some("/dev/ttyUSB0"));
        assert!(kebab.clear_local_cache);
    }

    fn test_settings(tag: &str) -> (SharedSettings, PathBuf) {
        let dir = std::env::temp_dir().join(format!("luracs_test_main_{tag}"));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(PathBuf::from(env!("CARGO_MANIFEST_DIR")))
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Settings::builder()
            .headless(true)
            .paths(paths)
            .build()
            .unwrap();
        (Arc::new(RwLock::new(settings)), dir)
    }
}
