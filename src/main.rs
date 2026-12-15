#![cfg_attr(coverage_nightly, feature(coverage_attribute))]
#![allow(
    unknown_lints,
    reason = "allow lint names unavailable on older toolchains"
)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(unfulfilled_lint_expectations, reason = "I know what I want")]
// === Style and Philosophy ===
// #![warn(clippy::arithmetic_side_effects)]
// #![warn(clippy::shadow_reuse, clippy::shadow_same, clippy::shadow_unrelated)]
// #![warn(clippy::indexing_slicing)]
// === Allowed stylistic choices ===
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]
#![expect(
    clippy::missing_docs_in_private_items,
    reason = "self-imposed: prefer explicit documentation control"
)]
#![expect(
    clippy::blanket_clippy_restriction_lints,
    reason = "intentional: want clippy as a second brain"
)]
#![expect(
    clippy::unseparated_literal_suffix,
    reason = "self-imposed style choice"
)]
// #![expect(
//     clippy::missing_trait_methods,
//     reason = "self-imposed: allow partial trait implementations"
// )]
// #![expect(dead_code, reason = "self-imposed: allow staged development")]
#![expect(
    clippy::implicit_return,
    reason = "self-imposed: prefer explicit returns for clarity"
)]
#![expect(
    clippy::min_ident_chars,
    reason = "self-imposed: allow short identifiers"
)]
#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "self-imposed: prefer logical grouping over ordering"
)]
#![expect(
    clippy::multiple_inherent_impl,
    reason = "self-imposed: can improve readability if unconnected parts of impl are in separate impls across files"
)]
#![expect(
    clippy::partial_pub_fields,
    reason = "self-imposed: allow mixed pub and priv"
)]
// === Explicitly allowed runtime patterns ===
#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "self-imposed: allow printing for diagnostics"
)]
// === Platform and environment ===
#![expect(
    clippy::host_endian_bytes,
    reason = "intentional: allow endian-specific code"
)]
#![expect(
    clippy::little_endian_bytes,
    reason = "intentional: allow endian-specific code"
)]
#![expect(
    clippy::big_endian_bytes,
    reason = "intentional: allow endian-specific code"
)]
#![expect(
    clippy::std_instead_of_alloc,
    reason = "intentional: prefer std over alloc"
)]
// === Language constructs ===
#![expect(
    clippy::question_mark_used,
    reason = "intentional: prefer ? for readability"
)]
#![expect(
    clippy::as_conversions,
    reason = "intentional: Other lints will warn for weird casts"
)]
// === Cryptographically important ===
#![expect(
    clippy::integer_division_remainder_used,
    reason = "intentional: Comment out if intent is to be cryptographically sound"
)]
#![expect(clippy::float_arithmetic, reason = "Allow float ops")]
#![expect(clippy::expect_used, reason = "Allow float ops")]

//! LuRaCs entry point.
//!
//! Bootstrap sequence:
//!
//! 1. Parse CLI (`--headless`, `--debug`).
//! 2. Initialise logging with an in-memory ring buffer.
//! 3. Load settings from disk (missing file → defaults).
//! 4. Construct `RunManager`, `SpectrumManager`, `IoManager`, `ThemeManager`.
//! 5. Run the file indexer once and dispatch discovered instruments to the
//!    libraries (startup discovery).
//! 6. Either:
//!    - GUI: `eframe::run_native` with `EguiApp` (shutdown via `on_exit`).
//!    - Headless: a tokio poll loop until Ctrl+C (shutdown inline).
//!
//! ## Splash screen
//!
//! Python has a `QSplashScreen` because building the Qt window is slow.
//! eframe shows the window on the first frame, so a splash would be a
//! visual delay, not a cover for delay. Not implemented; add a deferred
//! viewport later if branding matters.
//!
//! ## Not ported here
//!
//! - `parse_cli_args(win, script_engine)` — script-engine commands. Not
//!   relevant without the script engine.
//! - `ascii_art.logo(...)` welcome banner — cosmetic. Add later if wanted.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use clap::Parser;

use luracs_core::settings::{Settings, SharedSettings, SharedSettingsExt};
use luracs_core::{IoManager, NewRoi, RunManager, SpectrogramManager, SpectrumManager};

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Parser, Debug)]
#[command(name = "LuRaCs", version = env!("CARGO_PKG_VERSION"))]
struct Cli {
    #[arg(long)]
    headless: bool,

    #[arg(long)]
    debug: bool,

    // Underscore aliases keep the Python-era flag spellings (`--map_url`, ...)
    // working alongside clap's default kebab-case (`--map-url`, ...).
    #[arg(long, alias = "import_spectrum", num_args = 1..)]
    import_spectrum: Option<Vec<PathBuf>>,

    #[arg(long, num_args = 1..)]
    nuclides: Option<Vec<String>>,

    #[arg(long, alias = "clear_local_cache")]
    clear_local_cache: bool,

    #[arg(long, alias = "map_url")]
    map_url: Option<String>,

    #[arg(long, alias = "map_file")]
    map_file: Option<PathBuf>,

    #[arg(long, alias = "import_rois")]
    import_rois: Option<PathBuf>,

    /// `-roi <lower> <upper>`, repeatable.
    #[arg(long = "roi", num_args = 2, value_names = ["LOWER", "UPPER"], action = clap::ArgAction::Append)]
    roi: Option<Vec<f64>>,

    #[arg(long = "bluetooth", alias = "ble", num_args = 1..)]
    bluetooth: Option<Vec<String>>,

    #[arg(long = "usb", num_args = 1..)]
    usb: Option<Vec<String>>,

    #[arg(long = "network", alias = "nw", num_args = 1..)]
    network: Option<Vec<String>>,

    #[arg(long, alias = "serial_gps")]
    serial_gps: Option<String>,
}

fn dispatch_cli_args(
    cli: &Cli,
    _shared_settings: &SharedSettings,
    run_manager: &mut RunManager,
    roi_manager: &mut luracs_core::RoiManager,
) -> Result<(), Box<dyn std::error::Error>> {
    if cli.debug {
        run_manager.add_mock_device();
        tracing::info!("--debug: mock device added");
    }

    if let Some(names) = &cli.bluetooth {
        tracing::info!(count = names.len(), "--bluetooth: connecting devices");
        run_manager.connect_bluetooth_list(names, Duration::from_secs(5))?;
    }

    if cli.usb.is_some() {
        let devices = luracs_core::scan_usb_devices();
        tracing::info!(count = devices.len(), "--usb: scanned USB devices");
        for dev in devices {
            // Match by product name against registered wrapper types…
            tracing::debug!(?dev, "USB device found");
        }
    }

    if let Some(ips) = &cli.network {
        for ip in ips {
            run_manager.add_network_detective_x(ip);
            tracing::info!(ip, "--network: added Detective-X device");
        }
    }

    if let Some(paths) = &cli.import_spectrum {
        for path in paths {
            if path.is_file() {
                // io_manager.importer.parse_spectrum(path) → spectrum_manager.import_spectrum(...)
                tracing::info!(path = %path.display(), "--import_spectrum: dispatch via IoManager");
            } else {
                tracing::warn!(path = %path.display(), "--import_spectrum: path is not a file, skipping");
            }
        }
    }

    if let Some(bounds) = &cli.roi {
        let chunks = bounds.as_chunks::<2>().0;
        for chunk in chunks {
            roi_manager.add_roi(NewRoi::new(chunk[0], chunk[1]));
        }
        tracing::info!(count = chunks.len(), "--roi: added ROIs");
    }

    if cli.map_url.is_some() && cli.map_file.is_some() {
        tracing::warn!("Both --map_url and --map_file given; ignoring both");
    }

    if let Some(port) = &cli.serial_gps {
        tracing::info!(port = %port, "--serial_gps: connecting");
        run_manager.connect_serial_gps(port, 9600)?;
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Bootstrap helpers
// ---------------------------------------------------------------------------

// Reads/creates the real per-user settings under $HOME.
#[cfg_attr(coverage_nightly, coverage(off))]
fn load_settings(headless: bool) -> Result<SharedSettings, Box<dyn std::error::Error>> {
    let mut settings = Settings::new()?;
    if let Err(e) = settings.load() {
        // First run is not an error; but a corrupt file should surface.
        tracing::warn!("Settings load warning: {e}");
    }
    settings.headless = headless;
    Ok(Arc::new(RwLock::new(settings)))
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

// Process entry point: installs global logging/crypto and launches the GUI or headless loop.
#[cfg_attr(coverage_nightly, coverage(off))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
    let cli = Cli::parse();

    // --- 1. Logging ---
    let log_buffer = luracs_core::logging::init_logging(cli.debug)?;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        headless = cli.headless,
        "LuRaCs starting"
    );

    // --- 2. Settings ---
    let shared_settings = load_settings(cli.headless)?;

    // --- 4. Managers ---
    let (mut run_manager, spectrum_manager, mut roi_manager, spectrogram_manager, mut io_manager) = {
        let s = shared_settings.read_settings();
        (
            RunManager::from_settings(&s)?,
            SpectrumManager::from_settings(&s)?,
            luracs_core::RoiManager::new(),
            SpectrogramManager::new(),
            IoManager::from_settings(&s),
        )
    };

    // --- 5. Startup file discovery ---
    io_manager.file_index.run_index_all();
    io_manager.load_indexed_instruments();

    // --- 6. CLI argument dispatch (was Python's `parse_cli_args` after startup) ---
    dispatch_cli_args(&cli, &shared_settings, &mut run_manager, &mut roi_manager)?;

    // --- 8. Delegate to UI or headless ---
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
    fn test_bootstrap_helpers_dispatch_cli_and_shutdown() {
        let (shared, dir) = test_settings("bootstrap");

        let (_spectrum_manager, mut io_manager, mut run_manager) = {
            let s = shared.read_settings();
            (
                SpectrumManager::from_settings(&s).unwrap(),
                IoManager::from_settings(&s),
                RunManager::from_settings(&s).unwrap(),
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
        assert_eq!(roi.roi_bound, (100.0, 200.0));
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
    fn test_cli_parsing() {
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
        assert!(cli.debug);
        assert_eq!(cli.roi, Some(vec![10.0, 20.0, 30.0, 40.0]));
        assert_eq!(cli.bluetooth, Some(vec!["RadiaCode-102".to_string()]));
        assert_eq!(cli.network, Some(vec!["10.0.0.1".to_string()]));
        assert_eq!(cli.serial_gps.as_deref(), Some("Mock"));
        assert!(cli.map_file.is_none());

        // --roi requires exactly two values
        assert!(Cli::try_parse_from(["LuRaCs", "--roi", "1"]).is_err());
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
