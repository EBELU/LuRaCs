//! Reproducible `egui_kittest` ROI performance & memory profiling workload.
//!
//! Simulates interactive desktop usage with `--debug all` (all 18 mock
//! detectors streaming live spectra), headless `wgpu` `rsplot` rendering,
//! dense overlapping + separate ROIs, Shift+drag ROI creation, and dragging a
//! single ROI around with pauses.
//!
//! Run directly:
//! ```bash
//! cargo test --profile profiling -p luracs-egui --test roi_perf_repro -- --ignored --nocapture
//! ```

#![expect(
    clippy::print_stderr,
    clippy::use_debug,
    reason = "integration profiling harness reports phase timings to stderr"
)]

#[cfg(test)]
mod tests {

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use eframe::egui;
use eframe::egui_wgpu::{RenderState, RendererOptions, WgpuConfiguration, wgpu};
use egui_kittest::Harness;
use luracs_clients::PollConfig;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt as _};
use luracs_core::{
    AppCommand, DebugMockKind, IoManager, NewRoi, RunManager, SpectrogramManager, SpectrumManager,
};
use luracs_egui::app::EguiApp;

/// 18 initial ROIs targeting dense mock-detector gamma lines:
/// - 3 overlapping groups (triggering ROI multiplet grouping)
/// - 3 separate standalone ROIs
const INITIAL_18_ROIS: [(f64, f64); 18] = [
    // Group A: Ba-133 + Eu-152 (240..400 keV) — overlapping chain
    (235.0, 260.0),
    (265.0, 295.0),
    (285.0, 320.0),
    (315.0, 355.0),
    (340.0, 375.0),
    (368.0, 400.0),
    // Group B: Cs-137 (661.7 keV) — overlapping triplet
    (625.0, 668.0),
    (650.0, 695.0),
    (680.0, 720.0),
    // Group C: Co-60 + Eu-152 + Na-22 (1095..1395 keV) — overlapping pairs + neighbor
    (1_095.0, 1_140.0),
    (1_150.0, 1_200.0),
    (1_190.0, 1_240.0),
    (1_255.0, 1_300.0),
    (1_310.0, 1_360.0),
    (1_345.0, 1_395.0),
    // Separate ROIs: Am-241/Ba-133, Na-22 511, K-40 1460.8
    (45.0, 95.0),
    (490.0, 535.0),
    (1_435.0, 1_485.0),
];

/// 8 additional ROIs created interactively via Shift+drag on the spectrum plot.
/// Spans are >= 250 keV (>= 13 px even at full 16k auto-fit range) and overlap
/// both dense peak areas and neighboring ROIs to exercise grouping.
const SHIFT_DRAG_8_ROIS: [(f64, f64); 8] = [
    (200.0, 460.0),
    (420.0, 680.0),
    (640.0, 900.0),
    (860.0, 1_120.0),
    (1_080.0, 1_340.0),
    (1_300.0, 1_560.0),
    (1_580.0, 1_840.0),
    (1_880.0, 2_140.0),
];

/// 1 final ROI created via Shift+drag (~18 px wide at 16k range so interior grab
/// is unambiguous), then dragged across the spectrum.
const DRAGGABLE_ROI_INITIAL: (f64, f64) = (2_300.0, 2_660.0);

/// Deterministic drag itinerary: `(target_center_kev, drag_steps, stop_frames, release_at_end)`.
const DRAG_SEGMENTS: [(f64, u16, usize, bool); 10] = [
    (1_950.0, 12, 4, false),
    (1_340.0, 14, 6, true),
    (950.0, 12, 5, false),
    (665.0, 14, 8, true),
    (350.0, 14, 5, false),
    (515.0, 10, 4, true),
    (1_180.0, 16, 6, false),
    (1_460.0, 10, 7, true),
    (680.0, 14, 5, false),
    (2_480.0, 16, 6, true),
];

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

fn make_debug_all_app(dir: &Path, render_state: RenderState) -> EguiApp {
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
    let kinds = DebugMockKind::parse_list("all").expect("parse debug all");
    for &kind in &kinds {
        drop(rm.add_debug_mock(kind));
    }
    let sg = SpectrogramManager::new();
    let log_buffer = Arc::new(LogBuffer::new(200));

    EguiApp::new_headless_with_render_state(Some(render_state), settings, rm, sm, sg, io, log_buffer)
}

fn kev_to_screen_pos(harness: &Harness<'_, EguiApp>, kev: f64) -> egui::Pos2 {
    let plot = &harness.state().gui.spectrum_screen.combined;
    let area = plot
        .last_plot_area
        .expect("spectrum plot must have rendered at least once");
    let (x_min, x_max) = plot.x_range;
    let frac = ((kev - x_min) / (x_max - x_min).max(1e-6_f64)).clamp(0.002_f64, 0.998_f64);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "normalized screen fraction in [0.002, 0.998] fits f32 exactly enough for pixel positioning"
    )]
    let x_pos = (frac as f32).mul_add(area.width(), area.min.x);
    let y_pos = area.center().y;
    egui::pos2(x_pos, y_pos)
}

fn shift_drag_create_roi(harness: &mut Harness<'_, EguiApp>, lo_kev: f64, hi_kev: f64) {
    let start = kev_to_screen_pos(harness, lo_kev);
    let end = kev_to_screen_pos(harness, hi_kev);
    let shift = egui::Modifiers::SHIFT;

    harness.event(egui::Event::ModifiersChanged(shift));
    harness.event(egui::Event::PointerMoved(start));
    harness.step();

    harness.event(egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: shift,
    });
    harness.step();

    let drag_steps = 6_u16;
    for step_idx in 1..=drag_steps {
        let frac = f32::from(step_idx) / f32::from(drag_steps);
        let pos = egui::pos2((end.x - start.x).mul_add(frac, start.x), start.y);
        harness.event(egui::Event::PointerMoved(pos));
        harness.step();
    }

    harness.event(egui::Event::PointerButton {
        pos: end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: shift,
    });
    harness.step();

    harness.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    harness.step();
}

fn drag_roi_around(harness: &mut Harness<'_, EguiApp>, roi_tag: &str) {
    let mut holding = false;

    for &(target_center_kev, drag_steps, stop_frames, release_at_end) in &DRAG_SEGMENTS {
        let (cur_lo, cur_hi) = harness
            .state()
            .core
            .roi_manager()
            .get_roi(roi_tag)
            .expect("draggable ROI must exist")
            .roi_bound;
        let cur_center_kev = f64::midpoint(cur_lo, cur_hi);
        let start = kev_to_screen_pos(harness, cur_center_kev);
        let end = kev_to_screen_pos(harness, target_center_kev);

        if !holding {
            harness.event(egui::Event::PointerMoved(start));
            harness.step();
            harness.event(egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            harness.step();
            holding = true;
        }

        for step_idx in 1..=drag_steps {
            let frac = f32::from(step_idx) / f32::from(drag_steps);
            let pos = egui::pos2((end.x - start.x).mul_add(frac, start.x), start.y);
            harness.event(egui::Event::PointerMoved(pos));
            harness.step();
        }

        // Simulate random mid-drag / post-drag stoppage while live spectra keep ticking.
        if release_at_end {
            harness.event(egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            holding = false;
            harness.step();
        }
        for _ in 0..stop_frames {
            std::thread::sleep(Duration::from_millis(25));
            harness.step();
        }
    }

    if holding {
        let (cur_lo, cur_hi) = harness
            .state()
            .core
            .roi_manager()
            .get_roi(roi_tag)
            .expect("draggable ROI must exist")
            .roi_bound;
        let end = kev_to_screen_pos(harness, f64::midpoint(cur_lo, cur_hi));
        harness.event(egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
    }
}

#[test]
#[ignore = "interactive ROI perf/memory profiling workload; run with --ignored --nocapture"]
fn roi_perf_repro_debug_all_and_drag() {
    let dir = TempDirGuard::new("roi_perf_repro");
    let render_state = create_headless_render_state();
    let wgpu_device = render_state.device.clone();
    let app = make_debug_all_app(dir.path(), render_state);

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui::app::install_craft_runtime)
        .with_size(egui::vec2(1280.0, 800.0))
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, egui_app: &mut EguiApp| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                egui_app.render_ui(ui);
                // Reclaim dropped `rsplot` GPU buffers each frame (mirrors `eframe`'s present loop).
                drop(wgpu_device.poll(wgpu::PollType::Poll));
            },
            app,
        );

    // Step 1: Run for 3 seconds with `--debug all` so all 18 mock detectors stream live spectra.
    let t_warmup = Instant::now();
    let mut warmup_frames = 0_usize;
    while t_warmup.elapsed() < Duration::from_secs(3) {
        harness.step();
        warmup_frames += 1;
        std::thread::sleep(Duration::from_millis(16));
    }
    let spec_count = harness
        .state()
        .core
        .spectrum_manager()
        .spectrum_registry
        .len();
    let x_range = harness.state().gui.spectrum_screen.combined.x_range;
    let plot_area = harness.state().gui.spectrum_screen.combined.last_plot_area;
    eprintln!(
        "[phase 1: warmup 3s] frames={warmup_frames} spectra={spec_count} x_range={x_range:?} plot_area={plot_area:?} elapsed={:.2?}",
        t_warmup.elapsed()
    );
    assert!(
        spec_count >= 10,
        "expected mock detectors to populate spectra during 3s warmup, got {spec_count}"
    );

    // Step 2: Add 18 ROIs targeting dense peak areas (overlapping groups + separate ROIs).
    let t_add18 = Instant::now();
    for &(lo, hi) in &INITIAL_18_ROIS {
        harness
            .state_mut()
            .gui
            .pending_commands
            .push(AppCommand::AddRoi(Box::new(NewRoi::new(lo, hi))));
        harness.step();
    }
    harness.step();
    let count_after_18 = harness.state().core.roi_manager().registry().len();
    eprintln!(
        "[phase 2: add 18 ROIs] count={count_after_18} elapsed={:.2?}",
        t_add18.elapsed()
    );
    assert_eq!(count_after_18, 18);

    // Step 3: Create 8 more ROIs using Shift+drag on the spectrum plot.
    let t_shift8 = Instant::now();
    for &(lo, hi) in &SHIFT_DRAG_8_ROIS {
        shift_drag_create_roi(&mut harness, lo, hi);
    }
    let count_after_26 = harness.state().core.roi_manager().registry().len();
    eprintln!(
        "[phase 3: shift+drag 8 ROIs] count={count_after_26} elapsed={:.2?}",
        t_shift8.elapsed()
    );
    assert_eq!(count_after_26, 26);

    // Step 4: Create 1 more ROI via Shift+drag, then drag it around with random stoppage.
    let t_drag = Instant::now();
    let before_tags: std::collections::HashSet<String> = harness
        .state()
        .core
        .roi_manager()
        .registry()
        .keys()
        .cloned()
        .collect();
    shift_drag_create_roi(
        &mut harness,
        DRAGGABLE_ROI_INITIAL.0,
        DRAGGABLE_ROI_INITIAL.1,
    );
    let draggable_tag = harness
        .state()
        .core
        .roi_manager()
        .registry()
        .keys()
        .find(|tag| !before_tags.contains(*tag))
        .cloned()
        .expect("27th ROI must be created by Shift+drag");
    assert_eq!(harness.state().core.roi_manager().registry().len(), 27);

    drag_roi_around(&mut harness, &draggable_tag);
    eprintln!(
        "[phase 4: shift+drag 1 + drag around ({draggable_tag})] elapsed={:.2?}",
        t_drag.elapsed()
    );

    harness.state_mut().shutdown();
}
}
