//! Reproducible `egui_kittest` UI performance benchmarks covering:
//! 1. Steady-state / hover frame cost (`tokens_from_ctx`, chrome, table layout)
//! 2. Multi-screen `Plot1D` rendering (`Spectrogram`, `SpectrogramRois`, `RealTimeValues`, `Measure`)
//! 3. Live GPS survey + synchronous 2D GP Kriging on the `Map` screen
//!
//! Run directly:
//! ```bash
//! cargo test --profile profiling -p luracs-egui --test ui_perf_repro -- --ignored --nocapture
//! ```

#![expect(
    clippy::print_stderr,
    clippy::use_debug,
    reason = "benchmark suite reports per-screen frame timings to stderr"
)]

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, RwLock};
    use std::time::{Duration, Instant};

    use eframe::egui;
    use eframe::egui_wgpu::{RenderState, RendererOptions, WgpuConfiguration, wgpu};
    use egui_kittest::Harness;
    use luracs_clients::{GpsData, PollConfig};
    use luracs_core::logging::LogBuffer;
    use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt as _};
    use luracs_core::spectrogram::{SpectrogramState, WrappedSpectrogramData};
    use luracs_core::{
        DebugMockKind, IoManager, MappingBuffer, RunManager, SpectrogramManager, SpectrumManager,
    };
    use luracs_egui::app::EguiApp;
    use luracs_egui::gui::workbench::PanelId;
    use luracs_egui_screens::MapFieldLayer;
    use ndarray::Array1;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("luracs_{name}_{}", std::process::id()));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    fn create_headless_render_state() -> RenderState {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime for wgpu init");
        let config = WgpuConfiguration::default();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        rt.block_on(RenderState::create_without_surface(
            &config,
            &instance,
            |_adapter| wgpu::TextureFormat::Bgra8UnormSrgb,
            RendererOptions::default(),
        ))
        .expect("create headless wgpu RenderState")
    }

    fn make_perf_harness(dir: &Path, with_mocks: bool) -> Harness<'static, EguiApp> {
        let render_state = create_headless_render_state();
        let wgpu_device = render_state.device.clone();

        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.to_path_buf()),
        )
        .expect("build paths");
        let settings_val = Settings::builder()
            .paths(paths)
            .build()
            .expect("build settings");
        let settings = Arc::new(RwLock::new(settings_val));

        let sm = SpectrumManager::new(
            luracs_core::theme::ColorScheme::default(),
            dir.join("app").join("unique_instrument_library"),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .expect("create spectrum manager");
        let io = IoManager::from_settings(&settings.read_settings());
        let mut rm = RunManager::new(32, PollConfig::default()).expect("create run manager");
        if with_mocks {
            let kinds = DebugMockKind::parse_list("all").expect("parse debug all");
            for &kind in &kinds {
                drop(rm.add_debug_mock(kind));
            }
        }
        let sg = SpectrogramManager::new();
        let log_buffer = Arc::new(LogBuffer::new(200));

        let app = EguiApp::new_headless_with_render_state(
            Some(render_state),
            settings,
            rm,
            sm,
            sg,
            io,
            log_buffer,
        );

        Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, egui_app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui_app.render_ui(ui);
                    drop(wgpu_device.poll(wgpu::PollType::Poll));
                },
                app,
            )
    }

    fn seed_spectrogram(name: &str, rows: usize, channels: usize) -> Arc<WrappedSpectrogramData> {
        let mut spectrogram = Vec::with_capacity(rows);
        let mut timestamps = Vec::with_capacity(rows);
        let mut gps_queue = Vec::with_capacity(rows);
        let mut cps_queue = Vec::with_capacity(rows);
        let mut dr_queue = Vec::with_capacity(rows);

        for row_idx in 0..rows {
            let rf = f64::from(u32::try_from(row_idx).unwrap_or(0_u32));
            let row = Array1::from_vec(
                (0..channels)
                    .map(|ch| {
                        let cf = f64::from(u32::try_from(ch).unwrap_or(0_u32));
                        let z_score = (cf - 331.0_f64) / 14.0_f64;
                        let ripple = f64::from(u32::try_from(ch % 7).unwrap_or(0_u32))
                            .mul_add(0.1_f64, 2.0_f64);
                        (rf * 0.05_f64).mul_add((-0.5_f64 * z_score * z_score).exp(), ripple)
                    })
                    .collect(),
            );
            spectrogram.push(row);
            timestamps.push(1_700_000_000.0_f64 + rf);
            gps_queue.push(Some(GpsData {
                valid: true,
                latitude: Some(rf.mul_add(1e-5_f64, 48.10_f64)),
                longitude: Some(rf.mul_add(1e-5_f64, 11.50_f64)),
                ..Default::default()
            }));
            cps_queue.push(rf.mul_add(0.2_f64, 120.0_f64));
            dr_queue.push(rf.mul_add(1e-4_f64, 0.12_f64));
        }

        let latest = spectrogram.last().cloned();
        Arc::new(WrappedSpectrogramData {
            db_name: name.to_owned(),
            instrument: "MockDet".to_owned(),
            calibration_coefficients: vec![2.0_f64, 0.0_f64],
            start_date: 1_700_000_000.0_f64,
            duration: f64::from(u32::try_from(rows).unwrap_or(1_u32)),
            concat: 1,
            spect_channels: channels,
            save_interval: 1.0_f64,
            latest_spectrum: latest,
            spectrogram,
            timestamp_deque: timestamps,
            time_delta: 1.0_f64,
            estimated_dose: 0.25_f64,
            status: SpectrogramState::Active,
            gps_queue,
            count_rate_queue: cps_queue,
            dose_rate_queue: dr_queue,
        })
    }

    #[test]
    #[ignore = "UI steady-state & hover perf benchmark; run with --ignored --nocapture"]
    fn ui_idle_and_hover_frame_perf() {
        let dir = TempDirGuard::new("ui_idle_perf");
        let mut harness = make_perf_harness(dir.path(), true);

        let warmup = Instant::now();
        while warmup.elapsed() < Duration::from_secs(2) {
            harness.step();
            std::thread::sleep(Duration::from_millis(16));
        }

        let frames = 120_u32;
        let t_start = Instant::now();
        let mut max_frame = Duration::ZERO;
        for idx in 0..frames {
            let x_pos = f32::from(u16::try_from(idx % 60).unwrap_or(0_u16)).mul_add(8.0_f32, 200.0_f32);
            harness.event(egui::Event::PointerMoved(egui::pos2(x_pos, 320.0_f32)));
            let f_start = Instant::now();
            harness.step();
            let dt = f_start.elapsed();
            if dt > max_frame {
                max_frame = dt;
            }
        }
        let total = t_start.elapsed();
        let avg_ms = total.as_secs_f64() * 1_000.0_f64 / f64::from(frames);
        eprintln!(
            "[ui_idle_and_hover_frame_perf] frames={frames} total={total:.2?} avg={avg_ms:.2}ms/frame max={max_frame:.2?}"
        );
        harness.state_mut().shutdown();
    }

    #[test]
    #[ignore = "multi-screen Plot1D clear/rebuild perf benchmark; run with --ignored --nocapture"]
    fn ui_multi_screen_plot_clear_perf() {
        let dir = TempDirGuard::new("ui_multiscreen_perf");
        let mut harness = make_perf_harness(dir.path(), true);

        let warmup = Instant::now();
        while warmup.elapsed() < Duration::from_secs(2) {
            harness.step();
            std::thread::sleep(Duration::from_millis(16));
        }

        // Seed a realistic 200-row x 1024-channel spectrogram for Spectrogram / SpectrogramRois.
        harness
            .state_mut()
            .gui
            .spectrogram_data
            .insert("sg_perf".to_owned(), seed_spectrogram("sg_perf", 200, 1_024));

        for panel in [
            PanelId::Spectrogram,
            PanelId::SpectrogramRois,
            PanelId::RealTimeValues,
            PanelId::Measure,
        ] {
            harness.state_mut().gui.workbench.focus_or_open(panel);
            harness.step();

            let frames = 60_u32;
            let t_start = Instant::now();
            let mut max_frame = Duration::ZERO;
            for _ in 0..frames {
                let f_start = Instant::now();
                harness.step();
                let dt = f_start.elapsed();
                if dt > max_frame {
                    max_frame = dt;
                }
            }
            let total = t_start.elapsed();
            let avg_ms = total.as_secs_f64() * 1_000.0_f64 / f64::from(frames);
            eprintln!(
                "[ui_multi_screen_plot_clear_perf] panel={panel:?} frames={frames} total={total:.2?} avg={avg_ms:.2}ms/frame max={max_frame:.2?}"
            );
        }

        harness.state_mut().shutdown();
    }

    #[test]
    #[ignore = "Map screen live GP Kriging perf benchmark; run with --ignored --nocapture"]
    fn ui_map_live_kriging_perf() {
        let dir = TempDirGuard::new("ui_map_kriging_perf");
        let mut harness = make_perf_harness(dir.path(), false);

        harness.state_mut().gui.workbench.focus_or_open(PanelId::Map);
        harness
            .state_mut()
            .gui
            .map_screen
            .set_field_layer(MapFieldLayer::KrigingMean);
        harness.state_mut().gui.map_screen.on_spectrogram_added("survey_perf");
        harness.step();

        let mut buffer = MappingBuffer {
            count_rate: Vec::new(),
            dose_rate: Vec::new(),
            gps: Vec::new(),
            roi_counts: Arc::new(HashMap::new()),
            timestamps: Vec::new(),
        };

        for target_points in [40_usize, 80_usize, 140_usize, 200_usize] {
            while buffer.timestamps.len() < target_points {
                let idx = buffer.timestamps.len();
                let idx_f = f64::from(u32::try_from(idx).unwrap_or(0_u32));
                let lat = (idx_f * 0.17_f64)
                    .sin()
                    .mul_add(0.002_f64, idx_f.mul_add(1e-4_f64, 48.10_f64));
                let lon = (idx_f * 0.23_f64)
                    .cos()
                    .mul_add(0.002_f64, idx_f.mul_add(1e-4_f64, 11.50_f64));
                buffer.timestamps.push(1_700_000_000.0_f64 + idx_f);
                buffer.count_rate.push((idx_f * 0.1_f64).sin().mul_add(30.0_f64, 120.0_f64));
                buffer.dose_rate.push(0.15_f64);
                buffer.gps.push(Some(GpsData {
                    valid: true,
                    latitude: Some(lat),
                    longitude: Some(lon),
                    ..Default::default()
                }));
            }

            harness
                .state_mut()
                .gui
                .map_screen
                .on_map_buffer_updated("survey_perf", &buffer);

            let f_start = Instant::now();
            harness.step();
            let rebuild_ms = f_start.elapsed();

            let cached_start = Instant::now();
            harness.step();
            let cached_ms = cached_start.elapsed();

            eprintln!(
                "[ui_map_live_kriging_perf] points={target_points:>3} kriging_rebuild_frame={rebuild_ms:.2?} cached_frame={cached_ms:.2?}"
            );
        }

        harness.state_mut().shutdown();
    }
}
