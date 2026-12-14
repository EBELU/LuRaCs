//! Multi-resolution and large-font layout regression suite for `luracs-egui`.
//!
//! Pins the four required viewport/font matrices across the main shell (all 4
//! top screens + bottom tabs) and representative secondary windows
//! (`Resolution`, `Efficiency`, `Calibration`, `Settings`, `Deconvolution`,
//! `USB`):
//! - `800×600` (minimum main window)
//! - `1280×800` (default main window)
//! - `1920×1080` (large main window)
//! - `font_size = 24.0` (large-font accessibility scaling)

#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use luracs_clients::PollConfig;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt};
use luracs_core::spectrogram::{SpectrogramState, WrappedSpectrogramData};
use luracs_core::theme::ColorScheme;
use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};
use luracs_egui::app::{BottomTab, EguiApp, TopTab};
use luracs_egui::gui::chrome::{BASE_FONT_SIZE, WindowPolicy};
use luracs_egui::gui::layout::{ScrollMode, SizeSpec, Split};
use luracs_egui::gui::{
    CalibrationWindow, DeconvolutionWindow, EfficiencyWindow, Modal, ResolutionWindow,
    SettingsDialog, UsbWindow,
};
use ndarray::Array1;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("luracs_layout_reg_{}_{}", name, std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).expect("create test temp dir");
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

fn make_sample_spectrogram(name: &str) -> Arc<WrappedSpectrogramData> {
    let row0 = Array1::from_vec(vec![1.0, 4.0, 2.0, 0.5]);
    let row1 = Array1::from_vec(vec![2.0, 8.0, 3.0, 1.0]);
    Arc::new(WrappedSpectrogramData {
        db_name: name.to_string(),
        instrument: "MockDet".to_string(),
        calibration_coefficients: vec![100.0, 0.0],
        start_date: 1_700_000_000.0,
        duration: 65.0,
        concat: 1,
        spect_channels: 4,
        save_interval: 1.0,
        latest_spectrum: Some(row1.clone()),
        spectrogram: vec![row0, row1],
        timestamp_deque: vec![1_700_000_000.0, 1_700_000_010.0],
        time_delta: 10.0,
        estimated_dose: 0.25,
        status: SpectrogramState::Active,
        gps_queue: vec![None, None],
        count_rate_queue: vec![10.0, 14.0],
        dose_rate_queue: vec![0.1, 0.15],
    })
}

fn make_headless_app(dir: &Path, font_size: Option<u32>) -> EguiApp {
    let paths = Paths::with_overrides(
        PathOverrides::default()
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.to_path_buf()),
    )
    .expect("build test paths");

    let mut settings_val = Settings::builder()
        .paths(paths)
        .build()
        .expect("build test settings");
    if let Some(fs) = font_size {
        settings_val.theme.font_size = fs;
    }
    let settings = Arc::new(std::sync::RwLock::new(settings_val));

    let mut sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.join("app").join("unique_instrument_library"),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .expect("create spectrum manager");
    sm.create_spectrum("RegSpec", 1024, None, false)
        .expect("seed spectrum");

    let io = IoManager::from_settings(&settings.read_settings());
    let rm = RunManager::new(16, PollConfig::default()).expect("create run manager");
    let mut sg = SpectrogramManager::new();
    sg.spectrogram_registry.insert("sg_reg".to_string());
    let log_buffer = Arc::new(LogBuffer::new(100));

    let mut app = EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer);
    app.gui
        .spectrogram_data
        .insert("sg_reg".to_string(), make_sample_spectrogram("sg_reg"));
    app
}

fn apply_font_size(ctx: &egui::Context, size: f32) {
    ctx.all_styles_mut(move |style| {
        style.text_styles = [
            (
                egui::TextStyle::Heading,
                egui::FontId::proportional(size * 1.4),
            ),
            (egui::TextStyle::Body, egui::FontId::proportional(size)),
            (egui::TextStyle::Button, egui::FontId::proportional(size)),
            (egui::TextStyle::Monospace, egui::FontId::monospace(size)),
            (
                egui::TextStyle::Small,
                egui::FontId::proportional(size * 0.85),
            ),
        ]
        .into_iter()
        .collect();
    });
}

fn assert_positive_rect(rect: egui::Rect, label: &str) {
    assert!(
        rect.width() > 0.0 && rect.height() > 0.0,
        "{label} must have positive width & height, got {rect:?}"
    );
}

fn assert_no_overlap(a: egui::Rect, b: egui::Rect, name_a: &str, name_b: &str) {
    let overlap = a.intersect(b);
    let area = overlap.width().max(0.0) * overlap.height().max(0.0);
    assert!(
        area <= 1e-2,
        "sibling panes '{name_a}' ({a:?}) and '{name_b}' ({b:?}) overlap by {area:.2} px²"
    );
}

fn assert_button_visible_in_viewport<T>(
    harness: &Harness<'_, T>,
    label: &str,
    viewport_size: egui::Vec2,
    context: &str,
) {
    let node = harness.get_by_label(label);
    let rect = node.rect();
    assert_positive_rect(rect, &format!("{context} button '{label}'"));
    assert!(
        rect.min.x >= -1.0
            && rect.min.y >= -1.0
            && rect.max.x <= viewport_size.x + 1.0
            && rect.max.y <= viewport_size.y + 1.0,
        "{context} button '{label}' ({rect:?}) clipped outside viewport {viewport_size:?}"
    );
}

const ALL_TOP_TABS: [TopTab; 4] = [
    TopTab::Spectrum,
    TopTab::Spectrogram,
    TopTab::Map,
    TopTab::Measure,
];

const KEY_BOTTOM_TABS: [BottomTab; 8] = [
    BottomTab::SpectrumInfo,
    BottomTab::SpectrumRois,
    BottomTab::SpectrogramRois,
    BottomTab::RealTimeValues,
    BottomTab::Detectors,
    BottomTab::Isotopics,
    BottomTab::Console,
    BottomTab::SystemLog,
];

// ===========================================================================
// Matrix 1: 800×600 (minimum main window)
// ===========================================================================

#[test]
fn main_app_800x600_all_screens_and_tabs_positive_non_overlapping_panes() {
    let tmp = TempDirGuard::new("main_800x600");
    let app = make_headless_app(tmp.path(), None);
    let size = egui::vec2(800.0, 600.0);

    let mut harness = Harness::builder()
        .with_size(size)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, app: &mut EguiApp| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                app.render_ui(ui);
            },
            app,
        );

    for top in ALL_TOP_TABS {
        harness.state_mut().gui.top_tab = top;
        harness.run();

        let central = harness.state().gui.last_central_rect;
        let top_rect = harness.state().gui.last_top_pane_rect;
        let bottom_rect = harness.state().gui.last_bottom_pane_rect;

        assert_positive_rect(central, &format!("800x600 {top:?} central"));
        assert_positive_rect(top_rect, &format!("800x600 {top:?} top pane"));
        assert_positive_rect(bottom_rect, &format!("800x600 {top:?} bottom pane"));
        assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");

        if top == TopTab::Spectrogram {
            let bar = harness.state().gui.spectrogram_screen.last_bar_rect;
            let wf = harness.state().gui.spectrogram_screen.last_waterfall_rect;
            let lut = harness.state().gui.spectrogram_screen.last_lut_rect;
            assert_positive_rect(bar, "800x600 spectrogram bar");
            assert_positive_rect(wf, "800x600 spectrogram waterfall");
            assert_positive_rect(lut, "800x600 spectrogram lut");
            assert_no_overlap(bar, wf, "spectrogram_bar", "spectrogram_waterfall");
            assert_no_overlap(wf, lut, "spectrogram_waterfall", "spectrogram_lut");
        }
    }

    harness.state_mut().gui.top_tab = TopTab::Spectrum;
    for bottom in KEY_BOTTOM_TABS {
        harness.state_mut().gui.bottom_tab = bottom;
        harness.run();

        let top_rect = harness.state().gui.last_top_pane_rect;
        let bottom_rect = harness.state().gui.last_bottom_pane_rect;
        assert_positive_rect(top_rect, &format!("800x600 {bottom:?} top pane"));
        assert_positive_rect(bottom_rect, &format!("800x600 {bottom:?} bottom pane"));
        assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");
    }
}

// ===========================================================================
// Matrix 2 & 3: 1280×800 (default) and 1920×1080 (large)
// ===========================================================================

#[test]
fn main_app_1280x800_and_1920x1080_clamping_and_primary_workspace_growth() {
    let measure_at = |name: &str, size: egui::Vec2| -> (egui::Rect, egui::Rect, egui::Rect) {
        let tmp = TempDirGuard::new(name);
        let app = make_headless_app(tmp.path(), None);

        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );

        // Render all 4 screens & verify positive non-overlapping panes.
        for top in ALL_TOP_TABS {
            harness.state_mut().gui.top_tab = top;
            harness.run();
            let top_rect = harness.state().gui.last_top_pane_rect;
            let bottom_rect = harness.state().gui.last_bottom_pane_rect;
            assert_positive_rect(top_rect, &format!("{name} {top:?} top pane"));
            assert_positive_rect(bottom_rect, &format!("{name} {top:?} bottom pane"));
            assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");
        }

        // Render key bottom tabs.
        for bottom in KEY_BOTTOM_TABS {
            harness.state_mut().gui.bottom_tab = bottom;
            harness.run();
            assert_no_overlap(
                harness.state().gui.last_top_pane_rect,
                harness.state().gui.last_bottom_pane_rect,
                "top_pane",
                "bottom_pane",
            );
        }

        // Measure Spectrogram bar plot + main shell panes.
        harness.state_mut().gui.top_tab = TopTab::Spectrogram;
        harness.run();

        let top_rect = harness.state().gui.last_top_pane_rect;
        let bottom_rect = harness.state().gui.last_bottom_pane_rect;
        let bar_rect = harness.state().gui.spectrogram_screen.last_bar_rect;
        let wf_rect = harness.state().gui.spectrogram_screen.last_waterfall_rect;
        let lut_rect = harness.state().gui.spectrogram_screen.last_lut_rect;

        let central_h = harness.state().gui.last_central_rect.height();
        assert!(
            (100.0..=220.0).contains(&bar_rect.height()),
            "{name}: spectrogram bar plot height ({}) must be clamped to [100, 220]",
            bar_rect.height()
        );
        assert!(
            bottom_rect.height() >= 180.0 && bottom_rect.height() <= central_h.mul_add(0.40, 1e-2),
            "{name}: bottom dock height ({}) must be proportional (~36%, >= 180px) of ({central_h})",
            bottom_rect.height()
        );
        assert_positive_rect(wf_rect, &format!("{name} waterfall"));
        assert_positive_rect(lut_rect, &format!("{name} lut"));
        assert_no_overlap(
            bar_rect,
            wf_rect,
            "spectrogram_bar",
            "spectrogram_waterfall",
        );
        assert_no_overlap(
            wf_rect,
            lut_rect,
            "spectrogram_waterfall",
            "spectrogram_lut",
        );

        (top_rect, bottom_rect, bar_rect)
    };

    let (top_default, bottom_default, _bar_default) =
        measure_at("main_1280x800", egui::vec2(1280.0, 800.0));
    let (top_large, bottom_large, _bar_large) =
        measure_at("main_1920x1080", egui::vec2(1920.0, 1080.0));

    let total_growth = (top_large.height() + bottom_large.height())
        - (top_default.height() + bottom_default.height());
    let top_growth = top_large.height() - top_default.height();
    assert!(
        top_growth > 0.0 && top_growth >= total_growth * 0.60,
        "primary workspace must absorb majority of growth from 1280x800 to 1920x1080 \
         (top_growth={top_growth:.1}, total_growth={total_growth:.1})"
    );
}

// ===========================================================================
// Secondary Windows: 800×600 minimum / default / large & footer visibility
// ===========================================================================

#[test]
fn secondary_windows_footer_visibility_at_minimum_and_standard_sizes() {
    let tmp = TempDirGuard::new("sec_windows_std");
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");

    // 1. Resolution (Resizable: min 720×480, tested at 800×600 and 1280×800)
    for size in [egui::vec2(800.0, 600.0), egui::vec2(1280.0, 800.0)] {
        let app = make_headless_app(tmp.path(), None);
        let mut win = ResolutionWindow::new(None);
        win.open();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, app): &mut (ResolutionWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    w.render(ui, app.core.spectrum_manager(), app.core.io_manager());
                },
                (win, app),
            );
        harness.run();
        for label in [
            "Close",
            "Assign to Instrument Model",
            "Assign to Selected Instrument",
        ] {
            assert_button_visible_in_viewport(&harness, label, size, "Resolution");
        }
    }

    // 2. Efficiency (Resizable: min 860×580, tested at 860×580 and 1280×800)
    for size in [egui::vec2(860.0, 580.0), egui::vec2(1280.0, 800.0)] {
        let app = make_headless_app(tmp.path(), None);
        let mut win = EfficiencyWindow::new(None);
        win.open();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, app): &mut (EfficiencyWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    w.render(ui, app.core.spectrum_manager(), app.core.io_manager());
                },
                (win, app),
            );
        harness.run();
        // Open a source form so the full body (peaks table + sources toolbar + 4-col form + plot) is active.
        harness.get_by_label("Add Source").click();
        harness.run();
        let controls_rect = harness.state().0.last_controls_rect;
        let plot_rect = harness.state().0.last_plot_rect;
        assert_positive_rect(controls_rect, &format!("Efficiency {size:?} controls"));
        assert_positive_rect(plot_rect, &format!("Efficiency {size:?} plot"));
        assert_no_overlap(controls_rect, plot_rect, "eff_controls", "eff_plot");
        assert!(
            plot_rect.max.x <= size.x + 1.0 && plot_rect.max.y <= size.y + 1.0,
            "Efficiency {size:?} plot {plot_rect:?} clipped outside viewport {size:?}"
        );
        for label in [
            "Add Source",
            "Remove Source",
            "From JSON",
            "To JSON",
            "Close",
            "Assign to Instrument Model",
            "Assign to Selected Instrument",
        ] {
            assert_button_visible_in_viewport(&harness, label, size, "Efficiency");
        }
    }

    // 3. Calibration (Resizable: min 720×480, tested at 800×600 and 1280×800)
    for size in [egui::vec2(800.0, 600.0), egui::vec2(1280.0, 800.0)] {
        let app = make_headless_app(tmp.path(), None);
        let mut win = CalibrationWindow::new(None);
        win.open();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, app): &mut (CalibrationWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    w.render(ui, app.core.spectrum_manager(), app.core.io_manager());
                },
                (win, app),
            );
        harness.run();
        for label in ["Close", "Assign to spectrum", "Assign to instrument"] {
            assert_button_visible_in_viewport(&harness, label, size, "Calibration");
        }
    }

    // 4. Settings (Resizable: min 600×460, tested at 800×600 and 1280×800)
    for size in [egui::vec2(800.0, 600.0), egui::vec2(1280.0, 800.0)] {
        let app = make_headless_app(tmp.path(), None);
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (d, app, modals): &mut (SettingsDialog, EguiApp, Vec<Modal>)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    d.render(
                        ui,
                        &app.core.settings,
                        app.core.theme_manager().expect("theme manager"),
                        app.core.run_manager(),
                        modals,
                    );
                },
                (dlg, app, Vec::new()),
            );
        harness.run();
        for label in ["Close", "Apply"] {
            assert_button_visible_in_viewport(&harness, label, size, "Settings");
        }
    }

    // 5. Deconvolution (Fixed: DeconvolutionWindow::BASE_SIZE)
    {
        let size = egui::Vec2::from(DeconvolutionWindow::BASE_SIZE);
        let app = make_headless_app(tmp.path(), None);
        let mut win = DeconvolutionWindow::new();
        win.open = true;
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, app): &mut (DeconvolutionWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    w.render(
                        ui,
                        app.core.spectrum_manager(),
                        app.core.io_manager(),
                        &app.core.settings,
                    );
                },
                (win, app),
            );
        harness.run();
        for label in ["Close", "Calculate"] {
            assert_button_visible_in_viewport(&harness, label, size, "Deconvolution");
        }
    }

    // 6. USB (Fixed: UsbWindow::BASE_SIZE)
    {
        let size = egui::Vec2::from(UsbWindow::BASE_SIZE);
        let mut win = UsbWindow::new();
        win.open = true;
        let handle = rt.handle().clone();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, w: &mut UsbWindow| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    w.render(ui, &handle);
                },
                win,
            );
        harness.run();
        for label in ["Rescan", "Cancel", "Connect"] {
            assert_button_visible_in_viewport(&harness, label, size, "USB");
        }
    }
}

// ===========================================================================
// Matrix 4: font_size = 24.0 (large-font scaling, Split stability, Fixed dialogs)
// ===========================================================================

#[test]
fn large_font_24_main_app_and_split_never_panic_or_collapse() {
    let tmp = TempDirGuard::new("font24_main");
    let app = make_headless_app(tmp.path(), Some(24));
    let size = egui::vec2(1280.0, 800.0);

    let mut harness = Harness::builder()
        .with_size(size)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, app: &mut EguiApp| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                apply_font_size(ui.ctx(), 24.0);
                app.render_ui(ui);
            },
            app,
        );

    for top in ALL_TOP_TABS {
        harness.state_mut().gui.top_tab = top;
        harness.run();

        let top_rect = harness.state().gui.last_top_pane_rect;
        let bottom_rect = harness.state().gui.last_bottom_pane_rect;
        assert_positive_rect(top_rect, &format!("font24 {top:?} top pane"));
        assert_positive_rect(bottom_rect, &format!("font24 {top:?} bottom pane"));
        assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");

        if top == TopTab::Spectrogram {
            let bar = harness.state().gui.spectrogram_screen.last_bar_rect;
            let wf = harness.state().gui.spectrogram_screen.last_waterfall_rect;
            let lut = harness.state().gui.spectrogram_screen.last_lut_rect;
            assert_positive_rect(bar, "font24 spectrogram bar");
            assert_positive_rect(wf, "font24 spectrogram waterfall");
            assert_positive_rect(lut, "font24 spectrogram lut");
            assert_no_overlap(bar, wf, "spectrogram_bar", "spectrogram_waterfall");
            assert_no_overlap(wf, lut, "spectrogram_waterfall", "spectrogram_lut");
        }
    }

    harness.state_mut().gui.top_tab = TopTab::Spectrum;
    for bottom in KEY_BOTTOM_TABS {
        harness.state_mut().gui.bottom_tab = bottom;
        harness.run();
        let top_rect = harness.state().gui.last_top_pane_rect;
        let bottom_rect = harness.state().gui.last_bottom_pane_rect;
        assert_positive_rect(top_rect, &format!("font24 {bottom:?} top pane"));
        assert_positive_rect(bottom_rect, &format!("font24 {bottom:?} bottom pane"));
        assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");
    }

    // Stress Split directly under tight 800×600 with font_size = 24.0.
    let mut split_rects = (
        egui::Rect::NOTHING,
        egui::Rect::NOTHING,
        egui::Rect::NOTHING,
    );
    let mut split_harness = Harness::builder()
        .with_size(egui::vec2(800.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, rects: &mut (egui::Rect, egui::Rect, egui::Rect)| {
                apply_font_size(ui.ctx(), 24.0);
                Split::vertical("font24_stress_split")
                    .pane(SizeSpec::Fixed(64.0), ScrollMode::None, |ui| {
                        rects.0 = ui.max_rect();
                        ui.label("Header");
                    })
                    .pane(SizeSpec::Fill { min: 160.0 }, ScrollMode::Vertical, |ui| {
                        rects.1 = ui.max_rect();
                        ui.label("Primary");
                    })
                    .pane(
                        SizeSpec::Fraction {
                            ratio: 0.30,
                            min: 140.0,
                            max: Some(260.0),
                        },
                        ScrollMode::Vertical,
                        |ui| {
                            rects.2 = ui.max_rect();
                            ui.label("Dock");
                        },
                    )
                    .show(ui);
            },
            split_rects,
        );
    split_harness.run();
    split_rects = *split_harness.state();
    assert_positive_rect(split_rects.0, "font24 split pane 0");
    assert_positive_rect(split_rects.1, "font24 split pane 1");
    assert_positive_rect(split_rects.2, "font24 split pane 2");
    assert_no_overlap(split_rects.0, split_rects.1, "pane_0", "pane_1");
    assert_no_overlap(split_rects.1, split_rects.2, "pane_1", "pane_2");
}

#[test]
fn large_font_24_fixed_and_resizable_dialogs_scale_and_keep_footer_clickable() {
    let tmp = TempDirGuard::new("font24_dialogs");
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let font_size = 24.0_f32;
    assert!(font_size > BASE_FONT_SIZE);

    // 1. Fixed dialog: Deconvolution scales up from DeconvolutionWindow::BASE_SIZE and Close is clickable.
    {
        let base = DeconvolutionWindow::BASE_SIZE;
        let scaled = WindowPolicy::Fixed { base_size: base }.scaled_size(font_size);
        assert!(
            scaled[0] > base[0] && scaled[1] > base[1],
            "Deconvolution Fixed dialog must scale up at font_size=24: base={base:?}, scaled={scaled:?}"
        );
        let size = egui::vec2(scaled[0], scaled[1]);
        let app = make_headless_app(tmp.path(), Some(24));
        let mut win = DeconvolutionWindow::new();
        win.open = true;
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, app): &mut (DeconvolutionWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    apply_font_size(ui.ctx(), 24.0);
                    w.render(
                        ui,
                        app.core.spectrum_manager(),
                        app.core.io_manager(),
                        &app.core.settings,
                    );
                },
                (win, app),
            );
        harness.run();
        assert_button_visible_in_viewport(&harness, "Close", size, "Deconvolution@24");
        assert_button_visible_in_viewport(&harness, "Calculate", size, "Deconvolution@24");
        harness.get_by_label("Close").click();
        harness.run();
        assert!(
            !harness.state().0.open,
            "Deconvolution Close button must remain clickable at font_size=24"
        );
    }

    // 2. Fixed dialog: USB scales up from UsbWindow::BASE_SIZE and Cancel is clickable.
    {
        let base = UsbWindow::BASE_SIZE;
        let scaled = WindowPolicy::Fixed { base_size: base }.scaled_size(font_size);
        assert!(
            scaled[0] > base[0] && scaled[1] > base[1],
            "USB Fixed dialog must scale up at font_size=24: base={base:?}, scaled={scaled:?}"
        );
        let size = egui::vec2(scaled[0], scaled[1]);
        let mut win = UsbWindow::new();
        win.open = true;
        let handle = rt.handle().clone();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, w: &mut UsbWindow| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    apply_font_size(ui.ctx(), 24.0);
                    w.render(ui, &handle);
                },
                win,
            );
        harness.run();
        for label in ["Rescan", "Cancel", "Connect"] {
            assert_button_visible_in_viewport(&harness, label, size, "USB@24");
        }
        harness.get_by_label("Cancel").click();
        harness.run();
        assert!(
            !harness.state().open,
            "USB Cancel button must remain clickable at font_size=24"
        );
    }

    // 3. Resizable dialog: Settings keeps Close clickable at font_size = 24.0.
    {
        let size = egui::vec2(900.0, 680.0);
        let app = make_headless_app(tmp.path(), Some(24));
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (d, app, modals): &mut (SettingsDialog, EguiApp, Vec<Modal>)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    apply_font_size(ui.ctx(), 24.0);
                    d.render(
                        ui,
                        &app.core.settings,
                        app.core.theme_manager().expect("theme manager"),
                        app.core.run_manager(),
                        modals,
                    );
                },
                (dlg, app, Vec::new()),
            );
        harness.run();
        assert_button_visible_in_viewport(&harness, "Close", size, "Settings@24");
        assert_button_visible_in_viewport(&harness, "Apply", size, "Settings@24");
        harness.get_by_label("Close").click();
        harness.run();
        assert!(
            !harness.state().0.open,
            "Settings Close button must remain clickable at font_size=24"
        );
    }

    // 4. Resizable dialogs: Resolution, Efficiency, Calibration keep Close clickable at font_size = 24.0.
    {
        let size = egui::vec2(1024.0, 720.0);
        let app = make_headless_app(tmp.path(), Some(24));
        let mut win = ResolutionWindow::new(None);
        win.open();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, app): &mut (ResolutionWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    apply_font_size(ui.ctx(), 24.0);
                    w.render(ui, app.core.spectrum_manager(), app.core.io_manager());
                },
                (win, app),
            );
        harness.run();
        assert_button_visible_in_viewport(&harness, "Close", size, "Resolution@24");
        harness.get_by_label("Close").click();
        harness.run();
        assert!(!harness.state().0.open);
    }

    {
        let size = egui::vec2(1120.0, 760.0);
        let app = make_headless_app(tmp.path(), Some(24));
        let mut win = EfficiencyWindow::new(None);
        win.open();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, app): &mut (EfficiencyWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    apply_font_size(ui.ctx(), 24.0);
                    w.render(ui, app.core.spectrum_manager(), app.core.io_manager());
                },
                (win, app),
            );
        harness.run();
        harness.get_by_label("Add Source").click();
        harness.run();
        let controls_rect = harness.state().0.last_controls_rect;
        let plot_rect = harness.state().0.last_plot_rect;
        assert_positive_rect(controls_rect, "Efficiency@24 controls");
        assert_positive_rect(plot_rect, "Efficiency@24 plot");
        assert_no_overlap(controls_rect, plot_rect, "eff_controls", "eff_plot");
        assert!(
            plot_rect.max.x <= size.x + 1.0 && plot_rect.max.y <= size.y + 1.0,
            "Efficiency@24 plot {plot_rect:?} clipped outside viewport {size:?}"
        );
        for label in [
            "Add Source",
            "Remove Source",
            "From JSON",
            "To JSON",
            "Close",
        ] {
            assert_button_visible_in_viewport(&harness, label, size, "Efficiency@24");
        }
        harness.get_by_label("Close").click();
        harness.run();
        assert!(!harness.state().0.open);
    }

    {
        let size = egui::vec2(960.0, 680.0);
        let app = make_headless_app(tmp.path(), Some(24));
        let mut win = CalibrationWindow::new(None);
        win.open();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, app): &mut (CalibrationWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    apply_font_size(ui.ctx(), 24.0);
                    w.render(ui, app.core.spectrum_manager(), app.core.io_manager());
                },
                (win, app),
            );
        harness.run();
        assert_button_visible_in_viewport(&harness, "Close", size, "Calibration@24");
        harness.get_by_label("Close").click();
        harness.run();
        assert!(!harness.state().0.open);
    }
}

#[test]
fn main_shell_split_drag_resize_reset_and_collapsed_lock() {
    let tmp = TempDirGuard::new("main_shell_split_drag");
    let app = make_headless_app(tmp.path(), None);
    let size = egui::vec2(1280.0, 800.0);

    let mut harness = Harness::builder()
        .with_size(size)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, app: &mut EguiApp| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                app.render_ui(ui);
            },
            app,
        );
    harness.run();

    let top_rect_0 = harness.state().gui.last_top_pane_rect;
    let bottom_rect_0 = harness.state().gui.last_bottom_pane_rect;
    let central_rect_0 = harness.state().gui.last_central_rect;
    let top_h_0 = top_rect_0.height();
    let bottom_h_0 = bottom_rect_0.height();

    let divider_mid = egui::pos2(
        central_rect_0.center().x,
        (top_rect_0.max.y + bottom_rect_0.min.y) * 0.5,
    );
    let drag_end = divider_mid + egui::vec2(0.0, -80.0);

    // Drag the main shell divider upward by 80 px.
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(divider_mid));
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: divider_mid,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(drag_end));
    harness.step();
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: drag_end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness.run();

    let top_rect_dragged = harness.state().gui.last_top_pane_rect;
    let bottom_rect_dragged = harness.state().gui.last_bottom_pane_rect;
    assert!(
        bottom_rect_dragged.height() > bottom_h_0 + 40.0,
        "bottom pane should grow by > 40 px after upward drag: initial={bottom_h_0}, after={}",
        bottom_rect_dragged.height()
    );
    assert!(
        top_rect_dragged.height() < top_h_0 - 40.0,
        "top pane should shrink by > 40 px after upward drag: initial={top_h_0}, after={}",
        top_rect_dragged.height()
    );

    // Double-click the new divider midpoint to reset back to default proportions.
    let new_divider_mid = egui::pos2(
        harness.state().gui.last_central_rect.center().x,
        (top_rect_dragged.max.y + bottom_rect_dragged.min.y) * 0.5,
    );
    let t0 = harness.ctx.input(|i| i.time);
    for (idx, pressed) in [true, false, true, false].into_iter().enumerate() {
        harness.input_mut().time = Some(0.02_f64.mul_add((idx + 1) as f64, t0));
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(new_divider_mid));
        harness.input_mut().events.push(egui::Event::PointerButton {
            pos: new_divider_mid,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
    }
    harness.run();

    let bottom_h_reset = harness.state().gui.last_bottom_pane_rect.height();
    assert!(
        (bottom_h_reset - bottom_h_0).abs() <= 2.0,
        "double-click should reset bottom pane height within 2 px of {bottom_h_0}, got {bottom_h_reset}"
    );

    // Collapse bottom dock: split becomes non-resizable and ignores drags.
    harness.state_mut().gui.bottom_dock_collapsed = true;
    harness.run();

    let collapsed_top = harness.state().gui.last_top_pane_rect;
    let collapsed_bottom = harness.state().gui.last_bottom_pane_rect;
    let collapsed_h = collapsed_bottom.height();
    let collapsed_mid = egui::pos2(
        harness.state().gui.last_central_rect.center().x,
        (collapsed_top.max.y + collapsed_bottom.min.y) * 0.5,
    );
    let collapsed_drag_end = collapsed_mid + egui::vec2(0.0, -80.0);

    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(collapsed_mid));
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: collapsed_mid,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(collapsed_drag_end));
    harness.step();
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: collapsed_drag_end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness.run();

    let collapsed_h_after = harness.state().gui.last_bottom_pane_rect.height();
    assert!(
        (collapsed_h_after - collapsed_h).abs() <= 1.0,
        "collapsed bottom dock must stay locked within 1 px of {collapsed_h}, got {collapsed_h_after}"
    );
}
