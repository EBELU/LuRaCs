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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use craft_theme::{RadiusSeed, ShapeSeed};
    use eframe::App as _;
    use eframe::egui;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use luracs_clients::PollConfig;
    use luracs_core::logging::LogBuffer;
    use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt as _};
    use luracs_core::spectrogram::{SpectrogramState, WrappedSpectrogramData};
    use luracs_core::theme::ColorScheme;
    use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};
    use luracs_egui::app::EguiApp;
    use luracs_egui::gui::chrome::{BASE_FONT_SIZE, WindowPolicy};
    use luracs_egui::gui::layout::{ScrollMode, SizeSpec, Split};
    use luracs_egui::gui::workbench::{ConnectionTab, LayoutStore, PanelId, WorkbenchState};
    use luracs_egui::gui::{
        CalibrationWindow, DeconvolutionWindow, EfficiencyWindow, GuiAction, InfoModal, Modal,
        ModalKind, PlotMode, ResolutionWindow, SettingsDialog, SnipWindow,
    };
    use luracs_egui::theme_egui::{
        Brightness, CraftAppearance, Density, Scheme, apply_appearance, apply_tokens_to_ctx,
        tokens_from_ctx,
    };
    use ndarray::Array1;

    const ALL_SCREEN_PANELS: [PanelId; 4] = [
        PanelId::Spectrum,
        PanelId::Spectrogram,
        PanelId::Map,
        PanelId::Measure,
    ];

    const KEY_DOCK_PANELS: [PanelId; 8] = [
        PanelId::SpectrumInfo,
        PanelId::SpectrumRois,
        PanelId::SpectrogramRois,
        PanelId::RealTimeValues,
        PanelId::Detectors,
        PanelId::Isotopics,
        PanelId::Console,
        PanelId::SystemLog,
    ];

    // ===========================================================================
    // Workbench Regression Matrix: Presets, SI Mode, 24 pt Font, Persistence, Overlays
    // ===========================================================================

    const UNLOCKED_PRESETS: [&str; 4] = ["analysis", "survey", "calibration", "measure"];

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "luracs_layout_reg_{}_{}",
                name,
                std::process::id()
            ));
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

    fn apply_font_size(ctx: &egui::Context, size: f32) {
        let tokens = tokens_from_ctx(ctx);
        apply_tokens_to_ctx(ctx, &tokens, size);
    }

    fn assert_all_visible_panels_positive_and_non_overlapping(
        panel_rects: &std::collections::HashMap<PanelId, egui::Rect>,
        context: &str,
    ) {
        assert!(
            !panel_rects.is_empty(),
            "{context}: at least one dock panel must be rendered"
        );
        let entries: Vec<(PanelId, egui::Rect)> =
            panel_rects.iter().map(|(&id, &rect)| (id, rect)).collect();
        for &(id, rect) in &entries {
            assert_positive_rect(rect, &format!("{context} panel {id:?}"));
        }
        for (idx, &(id_a, rect_a)) in entries.iter().enumerate() {
            for &(id_b, rect_b) in entries.get(idx.saturating_add(1)..).unwrap_or_default() {
                assert_no_overlap(
                    rect_a,
                    rect_b,
                    &format!("{context}:{id_a:?}"),
                    &format!("{context}:{id_b:?}"),
                );
            }
        }
    }

    fn assert_button_visible_in_viewport<T>(
        harness: &Harness<'_, T>,
        label: &str,
        viewport_size: egui::Vec2,
        context: &str,
    ) {
        let nodes: Vec<_> = harness.query_all_by_label(label).collect();
        assert!(
            !nodes.is_empty(),
            "{context}: expected at least one node with label '{label}'"
        );
        for node in nodes {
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
    }

    fn assert_no_overlap(rect_a: egui::Rect, rect_b: egui::Rect, name_a: &str, name_b: &str) {
        let overlap = rect_a.intersect(rect_b);
        let area = overlap.width().max(0.0) * overlap.height().max(0.0);
        assert!(
            area <= 1e-2,
            "sibling panes '{name_a}' ({rect_a:?}) and '{name_b}' ({rect_b:?}) overlap by {area:.2} px²"
        );
    }

    fn assert_positive_rect(rect: egui::Rect, label: &str) {
        assert!(
            rect.width() > 0.0 && rect.height() > 0.0,
            "{label} must have positive width & height, got {rect:?}"
        );
    }

    fn first_panel_rect(app: &EguiApp, candidates: &[PanelId]) -> egui::Rect {
        candidates
            .iter()
            .find_map(|panel| app.gui.last_panel_rects.get(panel).copied())
            .unwrap_or(egui::Rect::NOTHING)
    }

    fn verify_font24_deconv_and_usb(dir: &Path, font_size: f32) {
        // 1. Fixed dialog: Deconvolution scales up from DeconvolutionWindow::BASE_SIZE and Close is clickable.
        {
            let base = DeconvolutionWindow::BASE_SIZE;
            let scaled = WindowPolicy::Fixed { base_size: base }.scaled_size(font_size);
            assert!(
                scaled[0] > base[0] && scaled[1] > base[1],
                "Deconvolution Fixed dialog must scale up at font_size=24: base={base:?}, scaled={scaled:?}"
            );
            let size = egui::vec2(scaled[0], scaled[1]);
            let app = Box::new(make_headless_app(dir, Some(24)));
            let win = DeconvolutionWindow::new();
            let mut harness =
                Harness::builder()
                    .with_context_setup(luracs_egui::app::install_craft_runtime)
                    .with_size(size)
                    .with_accessibility_check(false)
                    .build_ui_state(
                        |ui,
                         (window, egui_app, closed): &mut (
                            DeconvolutionWindow,
                            Box<EguiApp>,
                            bool,
                        )| {
                            ui.ctx().set_missing_glyph_policy(
                                egui::epaint::text::MissingGlyphPolicy::Tofu,
                            );
                            apply_font_size(ui.ctx(), 24.0);
                            if !*closed
                                && window.render_contents(
                                    ui,
                                    egui_app.core.spectrum_manager(),
                                    egui_app.core.io_manager(),
                                    &egui_app.core.settings,
                                    true,
                                )
                            {
                                *closed = true;
                            }
                        },
                        (win, app, false),
                    );
            harness.run();
            assert_button_visible_in_viewport(&harness, "Close", size, "Deconvolution@24");
            assert_button_visible_in_viewport(&harness, "Calculate", size, "Deconvolution@24");
            harness.get_by_label("Close").click();
            harness.run();
            assert!(
                harness.state().2,
                "Deconvolution Close button must remain clickable at font_size=24"
            );
        }

        // 2. Connections Hub USB tab: Cancel stays visible & clickable at font_size = 24.0.
        {
            let size = egui::vec2(1280.0, 800.0);
            let mut app = Box::new(make_headless_app(dir, Some(24)));
            app.gui.connections_hub.open_tab(ConnectionTab::Usb);
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, egui_app: &mut Box<EguiApp>| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        apply_font_size(ui.ctx(), 24.0);
                        egui_app.render_ui(ui);
                    },
                    app,
                );
            harness.run();
            for label in ["Rescan", "Cancel", "Connect"] {
                assert_button_visible_in_viewport(&harness, label, size, "USB@24");
            }
            harness.get_by_label("Cancel").click();
            harness.run();
            assert!(
                !harness.state().gui.connections_hub.is_open(),
                "USB Cancel button must remain clickable at font_size=24"
            );
        }
    }

    fn verify_font24_settings_and_resolution(dir: &Path) {
        // 3. Resizable dialog: Settings keeps Close clickable at font_size = 24.0.
        {
            let size = egui::vec2(900.0, 680.0);
            let app = Box::new(make_headless_app(dir, Some(24)));
            let mut dlg = SettingsDialog::new();
            dlg.open_with(&app.core.settings.read_settings());
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui,
                     (dialog, egui_app, modals): &mut (
                        SettingsDialog,
                        Box<EguiApp>,
                        Vec<Modal>,
                    )| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        apply_font_size(ui.ctx(), 24.0);
                        dialog.render(
                            ui,
                            &egui_app.core.settings,
                            egui_app.core.theme_manager().expect("theme manager"),
                            egui_app.core.run_manager(),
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

        // 4. Resizable dialogs: Resolution keeps Close clickable at font_size = 24.0.
        {
            let size = egui::vec2(1024.0, 720.0);
            let app = Box::new(make_headless_app(dir, Some(24)));
            let win = ResolutionWindow::new(None);
            let mut harness =
                Harness::builder()
                    .with_context_setup(luracs_egui::app::install_craft_runtime)
                    .with_size(size)
                    .with_accessibility_check(false)
                    .build_ui_state(
                        |ui,
                         (window, egui_app, closed): &mut (
                            ResolutionWindow,
                            Box<EguiApp>,
                            bool,
                        )| {
                            ui.ctx().set_missing_glyph_policy(
                                egui::epaint::text::MissingGlyphPolicy::Tofu,
                            );
                            apply_font_size(ui.ctx(), 24.0);
                            if !*closed
                                && window.render_contents(
                                    ui,
                                    egui_app.core.spectrum_manager(),
                                    egui_app.core.io_manager(),
                                    true,
                                )
                            {
                                *closed = true;
                            }
                        },
                        (win, app, false),
                    );
            harness.run();
            assert_button_visible_in_viewport(&harness, "Close", size, "Resolution@24");
            harness.get_by_label("Close").click();
            harness.run();
            assert!(harness.state().2);
        }
    }

    fn verify_font24_snip(dir: &Path) {
        // 4b. SNIP Gamma Tool keeps Close and Apply as Background visible at font_size = 24.0.
        {
            let size = egui::vec2(960.0, 640.0);
            let app = Box::new(make_headless_app(dir, Some(24)));
            let win = SnipWindow::new(None);
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app, closed): &mut (SnipWindow, Box<EguiApp>, bool)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        apply_font_size(ui.ctx(), 24.0);
                        egui::CentralPanel::default().show(ui, |panel_ui| {
                            if !*closed && window.render(panel_ui, egui_app.core.spectrum_manager())
                            {
                                *closed = true;
                            }
                        });
                    },
                    (win, app, false),
                );
            harness.run();
            assert_button_visible_in_viewport(&harness, "Close", size, "Snip@24");
            assert_button_visible_in_viewport(&harness, "Apply as Background", size, "Snip@24");
            harness.get_by_label("Close").click();
            harness.run();
            assert!(harness.state().2);
        }
    }

    fn verify_font24_efficiency(dir: &Path) {
        {
            let size = egui::vec2(1120.0, 760.0);
            let app = Box::new(make_headless_app(dir, Some(24)));
            let mut win = EfficiencyWindow::new(None);
            win.open();
            let mut harness =
                Harness::builder()
                    .with_context_setup(luracs_egui::app::install_craft_runtime)
                    .with_size(size)
                    .with_accessibility_check(false)
                    .build_ui_state(
                        |ui,
                         (window, egui_app, closed): &mut (
                            EfficiencyWindow,
                            Box<EguiApp>,
                            bool,
                        )| {
                            ui.ctx().set_missing_glyph_policy(
                                egui::epaint::text::MissingGlyphPolicy::Tofu,
                            );
                            apply_font_size(ui.ctx(), 24.0);
                            if !*closed
                                && window.render_contents(
                                    ui,
                                    egui_app.core.spectrum_manager(),
                                    egui_app.core.io_manager(),
                                    true,
                                )
                            {
                                *closed = true;
                            }
                        },
                        (win, app, false),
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
            assert!(harness.state().2);
        }
    }

    fn verify_font24_calibration(dir: &Path) {
        {
            let size = egui::vec2(960.0, 680.0);
            let app = Box::new(make_headless_app(dir, Some(24)));
            let win = CalibrationWindow::new(None);
            let mut harness =
                Harness::builder()
                    .with_context_setup(luracs_egui::app::install_craft_runtime)
                    .with_size(size)
                    .with_accessibility_check(false)
                    .build_ui_state(
                        |ui,
                         (window, egui_app, closed): &mut (
                            CalibrationWindow,
                            Box<EguiApp>,
                            bool,
                        )| {
                            ui.ctx().set_missing_glyph_policy(
                                egui::epaint::text::MissingGlyphPolicy::Tofu,
                            );
                            apply_font_size(ui.ctx(), 24.0);
                            if !*closed
                                && window.render_contents(
                                    ui,
                                    egui_app.core.spectrum_manager(),
                                    egui_app.core.io_manager(),
                                    true,
                                )
                            {
                                *closed = true;
                            }
                        },
                        (win, app, false),
                    );
            harness.run();
            assert_button_visible_in_viewport(&harness, "Close", size, "Calibration@24");
            harness.get_by_label("Close").click();
            harness.run();
            assert!(harness.state().2);
        }
    }

    #[test]
    fn large_font_24_fixed_and_resizable_dialogs_scale_and_keep_footer_clickable() {
        let tmp = TempDirGuard::new("font24_dialogs");
        let font_size = 24.0_f32;
        assert!(font_size > BASE_FONT_SIZE);

        verify_font24_deconv_and_usb(tmp.path(), font_size);
        verify_font24_settings_and_resolution(tmp.path());
        verify_font24_snip(tmp.path());
        verify_font24_efficiency(tmp.path());
        verify_font24_calibration(tmp.path());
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
            .with_context_setup(luracs_egui::app::install_craft_runtime)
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

        for top in ALL_SCREEN_PANELS {
            harness.state_mut().gui.focus_or_open_panel(top);
            harness.run();

            let top_rect = harness
                .state()
                .gui
                .last_panel_rects
                .get(&top)
                .copied()
                .unwrap_or(egui::Rect::NOTHING);
            let bottom_rect = first_panel_rect(harness.state(), &KEY_DOCK_PANELS);
            assert_positive_rect(top_rect, &format!("font24 {top:?} top pane"));
            assert_positive_rect(bottom_rect, &format!("font24 {top:?} bottom pane"));
            assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");

            if top == PanelId::Spectrogram {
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

        harness
            .state_mut()
            .gui
            .focus_or_open_panel(PanelId::Spectrum);
        for bottom in KEY_DOCK_PANELS {
            harness.state_mut().gui.focus_or_open_panel(bottom);
            harness.run();
            let top_rect = first_panel_rect(harness.state(), &ALL_SCREEN_PANELS);
            let bottom_rect = harness
                .state()
                .gui
                .last_panel_rects
                .get(&bottom)
                .copied()
                .unwrap_or(egui::Rect::NOTHING);
            assert_positive_rect(top_rect, &format!("font24 {bottom:?} top pane"));
            assert_positive_rect(bottom_rect, &format!("font24 {bottom:?} bottom pane"));
            assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");
        }

        // Stress Split directly under tight 800×600 with font_size = 24.0.
        verify_font24_split_under_800x600();
    }

    fn verify_font24_split_under_800x600() {
        let mut split_rects = (
            egui::Rect::NOTHING,
            egui::Rect::NOTHING,
            egui::Rect::NOTHING,
        );
        let mut split_harness = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, rects: &mut (egui::Rect, egui::Rect, egui::Rect)| {
                    apply_font_size(ui.ctx(), 24.0);
                    Split::vertical("font24_stress_split")
                        .pane(SizeSpec::Fixed(64.0), ScrollMode::None, |pane_ui| {
                            rects.0 = pane_ui.max_rect();
                            pane_ui.label("Header");
                        })
                        .pane(
                            SizeSpec::Fill { min: 160.0 },
                            ScrollMode::Vertical,
                            |pane_ui| {
                                rects.1 = pane_ui.max_rect();
                                pane_ui.label("Primary");
                            },
                        )
                        .pane(
                            SizeSpec::Fraction {
                                ratio: 0.30,
                                min: 140.0,
                                max: Some(260.0),
                            },
                            ScrollMode::Vertical,
                            |pane_ui| {
                                rects.2 = pane_ui.max_rect();
                                pane_ui.label("Dock");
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

    // ===========================================================================
    // Matrix 1: 800×600 (minimum main window)
    // ===========================================================================

    #[test]
    fn main_app_800x600_all_screens_and_tabs_positive_non_overlapping_panes() {
        let tmp = TempDirGuard::new("main_800x600");
        let app = make_headless_app(tmp.path(), None);
        let size = egui::vec2(800.0, 600.0);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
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

        for top in ALL_SCREEN_PANELS {
            harness.state_mut().gui.focus_or_open_panel(top);
            harness.run();

            let central = harness.state().gui.last_central_rect;
            let top_rect = harness
                .state()
                .gui
                .last_panel_rects
                .get(&top)
                .copied()
                .unwrap_or(egui::Rect::NOTHING);
            let bottom_rect = first_panel_rect(harness.state(), &KEY_DOCK_PANELS);

            assert_positive_rect(central, &format!("800x600 {top:?} central"));
            assert_positive_rect(top_rect, &format!("800x600 {top:?} top pane"));
            assert_positive_rect(bottom_rect, &format!("800x600 {top:?} bottom pane"));
            assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");

            if top == PanelId::Spectrogram {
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

        harness
            .state_mut()
            .gui
            .focus_or_open_panel(PanelId::Spectrum);
        for bottom in KEY_DOCK_PANELS {
            harness.state_mut().gui.focus_or_open_panel(bottom);
            harness.run();

            let top_rect = first_panel_rect(harness.state(), &ALL_SCREEN_PANELS);
            let bottom_rect = harness
                .state()
                .gui
                .last_panel_rects
                .get(&bottom)
                .copied()
                .unwrap_or(egui::Rect::NOTHING);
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
                .with_context_setup(luracs_egui::app::install_craft_runtime)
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
            for top in ALL_SCREEN_PANELS {
                harness.state_mut().gui.focus_or_open_panel(top);
                harness.run();
                let top_rect = harness
                    .state()
                    .gui
                    .last_panel_rects
                    .get(&top)
                    .copied()
                    .unwrap_or(egui::Rect::NOTHING);
                let bottom_rect = first_panel_rect(harness.state(), &KEY_DOCK_PANELS);
                assert_positive_rect(top_rect, &format!("{name} {top:?} top pane"));
                assert_positive_rect(bottom_rect, &format!("{name} {top:?} bottom pane"));
                assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");
            }

            // Render key bottom tabs.
            for bottom in KEY_DOCK_PANELS {
                harness.state_mut().gui.focus_or_open_panel(bottom);
                harness.run();
                let top_rect = first_panel_rect(harness.state(), &ALL_SCREEN_PANELS);
                let bottom_rect = harness
                    .state()
                    .gui
                    .last_panel_rects
                    .get(&bottom)
                    .copied()
                    .unwrap_or(egui::Rect::NOTHING);
                assert_no_overlap(top_rect, bottom_rect, "top_pane", "bottom_pane");
            }

            // Measure Spectrogram bar plot + main shell panes.
            harness
                .state_mut()
                .gui
                .focus_or_open_panel(PanelId::Spectrogram);
            harness.run();

            let top_rect = harness
                .state()
                .gui
                .last_panel_rects
                .get(&PanelId::Spectrogram)
                .copied()
                .unwrap_or(egui::Rect::NOTHING);
            let bottom_rect = first_panel_rect(harness.state(), &KEY_DOCK_PANELS);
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
                bottom_rect.height() >= 180.0
                    && bottom_rect.height() <= central_h.mul_add(0.45, 1e-2),
                "{name}: bottom dock height ({}) must be proportional (~38%, >= 180px) of ({central_h})",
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

    #[test]
    fn main_shell_dock_drag_resize_and_si_mode_lock() {
        let tmp = TempDirGuard::new("main_shell_dock_drag");
        let app = make_headless_app(tmp.path(), None);
        let size = egui::vec2(1280.0, 800.0);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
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

        let top_rect_0 = first_panel_rect(harness.state(), &ALL_SCREEN_PANELS);
        let bottom_rect_0 = first_panel_rect(harness.state(), &KEY_DOCK_PANELS);
        let top_h_0 = top_rect_0.height();
        let bottom_h_0 = bottom_rect_0.height();
        assert_positive_rect(top_rect_0, "initial Spectrum dock pane");
        assert_positive_rect(bottom_rect_0, "initial bottom dock pane");
        assert_no_overlap(top_rect_0, bottom_rect_0, "top_pane", "bottom_pane");

        // Drag the horizontal DockArea splitter between top (Spectrum) and bottom leaf upward by 80 px.
        // The hairline splitter sits immediately below top_rect.max.y (above the bottom leaf's tab strip).
        let divider_mid = egui::pos2(top_rect_0.center().x, top_rect_0.max.y + 0.5);
        let drag_end = divider_mid + egui::vec2(0.0, -80.0);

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

        let top_rect_dragged = first_panel_rect(harness.state(), &ALL_SCREEN_PANELS);
        let bottom_rect_dragged = first_panel_rect(harness.state(), &KEY_DOCK_PANELS);
        assert!(
            bottom_rect_dragged.height() > bottom_h_0 + 40.0,
            "bottom dock pane should grow by > 40 px after upward drag: initial={bottom_h_0}, after={}",
            bottom_rect_dragged.height()
        );
        assert!(
            top_rect_dragged.height() < top_h_0 - 40.0,
            "top dock pane should shrink by > 40 px after upward drag: initial={top_h_0}, after={}",
            top_rect_dragged.height()
        );
        assert_no_overlap(
            top_rect_dragged,
            bottom_rect_dragged,
            "top_pane_dragged",
            "bottom_pane_dragged",
        );

        // Enter SI mode: locked preset renders only Measure with positive full-shell rect.
        harness.state_mut().gui.set_si_mode(true);
        harness.run();
        assert!(harness.state().gui.workbench.is_locked());
        let measure_rect = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Measure)
            .copied()
            .expect("Measure panel must be visible in SI mode");
        assert_positive_rect(measure_rect, "SI mode Measure panel");
        assert_eq!(harness.state().gui.last_panel_rects.len(), 1);

        // Exit SI mode: previous analysis preset is restored with non-overlapping panes.
        harness.state_mut().gui.set_si_mode(false);
        harness.run();
        assert!(!harness.state().gui.workbench.is_locked());
        let restored_top = first_panel_rect(harness.state(), &ALL_SCREEN_PANELS);
        let restored_bottom = first_panel_rect(harness.state(), &KEY_DOCK_PANELS);
        assert_positive_rect(restored_top, "restored top dock pane");
        assert_positive_rect(restored_bottom, "restored bottom dock pane");
        assert_no_overlap(
            restored_top,
            restored_bottom,
            "restored_top",
            "restored_bottom",
        );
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
        sg.spectrogram_registry.insert("sg_reg".to_owned());
        let log_buffer = Arc::new(LogBuffer::new(100));

        let mut app = EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer);
        app.gui
            .spectrogram_data
            .insert("sg_reg".to_owned(), make_sample_spectrogram("sg_reg"));
        app
    }

    fn make_sample_spectrogram(name: &str) -> Arc<WrappedSpectrogramData> {
        let row0 = Array1::from_vec(vec![1.0_f64, 4.0_f64, 2.0_f64, 0.5_f64]);
        let row1 = Array1::from_vec(vec![2.0_f64, 8.0_f64, 3.0_f64, 1.0_f64]);
        Arc::new(WrappedSpectrogramData {
            db_name: name.to_owned(),
            instrument: "MockDet".to_owned(),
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

    // ===========================================================================
    // Secondary Windows: 800×600 minimum / default / large & footer visibility
    // ===========================================================================

    fn verify_secondary_resolution_and_efficiency(dir: &Path) {
        // 1. Resolution (Resizable: min 720×480, tested at 800×600 and 1280×800)
        for size in [egui::vec2(800.0, 600.0), egui::vec2(1280.0, 800.0)] {
            let app = Box::new(make_headless_app(dir, None));
            let win = ResolutionWindow::new(None);
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app): &mut (ResolutionWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        let _ = window.render_contents(
                            ui,
                            egui_app.core.spectrum_manager(),
                            egui_app.core.io_manager(),
                            true,
                        );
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
            let app = Box::new(make_headless_app(dir, None));
            let mut win = EfficiencyWindow::new(None);
            win.open();
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app): &mut (EfficiencyWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        let _ = window.render_contents(
                            ui,
                            egui_app.core.spectrum_manager(),
                            egui_app.core.io_manager(),
                            true,
                        );
                    },
                    (win, app),
                );
            harness.run();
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
    }

    fn verify_secondary_calibration_and_settings(dir: &Path) {
        // 3. Calibration (Resizable: min 720×480, tested at 800×600 and 1280×800)
        for size in [egui::vec2(800.0, 600.0), egui::vec2(1280.0, 800.0)] {
            let app = Box::new(make_headless_app(dir, None));
            let win = CalibrationWindow::new(None);
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app): &mut (CalibrationWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        let _ = window.render_contents(
                            ui,
                            egui_app.core.spectrum_manager(),
                            egui_app.core.io_manager(),
                            true,
                        );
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
            let app = Box::new(make_headless_app(dir, None));
            let mut dlg = SettingsDialog::new();
            dlg.open_with(&app.core.settings.read_settings());
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui,
                     (dialog, egui_app, modals): &mut (
                        SettingsDialog,
                        Box<EguiApp>,
                        Vec<Modal>,
                    )| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        dialog.render(
                            ui,
                            &egui_app.core.settings,
                            egui_app.core.theme_manager().expect("theme manager"),
                            egui_app.core.run_manager(),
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
    }

    fn verify_secondary_deconv_and_usb(dir: &Path) {
        // 5. Deconvolution (Fixed: DeconvolutionWindow::BASE_SIZE)
        {
            let size = egui::Vec2::from(DeconvolutionWindow::BASE_SIZE);
            let app = Box::new(make_headless_app(dir, None));
            let win = DeconvolutionWindow::new();
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app): &mut (DeconvolutionWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        let _ = window.render_contents(
                            ui,
                            egui_app.core.spectrum_manager(),
                            egui_app.core.io_manager(),
                            &egui_app.core.settings,
                            true,
                        );
                    },
                    (win, app),
                );
            harness.run();
            for label in ["Close", "Calculate"] {
                assert_button_visible_in_viewport(&harness, label, size, "Deconvolution");
            }
        }

        // 6. Connections Hub USB tab (rendered inside main app overlay)
        {
            let size = egui::vec2(800.0, 600.0);
            let mut app = Box::new(make_headless_app(dir, None));
            app.gui.connections_hub.open_tab(ConnectionTab::Usb);
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, egui_app: &mut Box<EguiApp>| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        egui_app.render_ui(ui);
                    },
                    app,
                );
            harness.run();
            for label in ["Rescan", "Cancel", "Connect"] {
                assert_button_visible_in_viewport(&harness, label, size, "USB");
            }
        }
    }

    #[test]
    fn secondary_windows_footer_visibility_at_minimum_and_standard_sizes() {
        let tmp = TempDirGuard::new("sec_windows_std");
        verify_secondary_resolution_and_efficiency(tmp.path());
        verify_secondary_calibration_and_settings(tmp.path());
        verify_secondary_deconv_and_usb(tmp.path());
    }

    #[test]
    fn workbench_all_presets_and_si_mode_across_viewports() {
        let viewports = [
            ("800x600", egui::vec2(800.0, 600.0)),
            ("1280x800", egui::vec2(1280.0, 800.0)),
            ("1920x1080", egui::vec2(1920.0, 1080.0)),
        ];

        for (vp_name, size) in viewports {
            let tmp = TempDirGuard::new(&format!("wb_presets_{vp_name}"));
            let app = make_headless_app(tmp.path(), None);

            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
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

            for preset_id in UNLOCKED_PRESETS {
                assert!(
                    harness.state_mut().gui.workbench.select_preset(preset_id),
                    "{vp_name}: built-in preset '{preset_id}' must exist"
                );
                harness.run();

                let ctx_label = format!("{vp_name}/{preset_id}");
                assert_positive_rect(harness.state().gui.last_central_rect, &ctx_label);
                assert_all_visible_panels_positive_and_non_overlapping(
                    &harness.state().gui.last_panel_rects,
                    &ctx_label,
                );
            }

            // Enter locked SI mode: full-bleed Measure panel only.
            harness.state_mut().gui.set_si_mode(true);
            harness.run();
            assert!(harness.state().gui.workbench.is_locked());
            assert_eq!(
                harness.state().gui.last_panel_rects.len(),
                1,
                "{vp_name}/si_mode must render exactly 1 panel (Measure)"
            );
            let central = harness.state().gui.last_central_rect;
            let measure_rect = harness
                .state()
                .gui
                .last_panel_rects
                .get(&PanelId::Measure)
                .copied()
                .expect("Measure panel must be visible in si_mode");
            assert_positive_rect(measure_rect, &format!("{vp_name}/si_mode Measure"));
            assert!(
                measure_rect.width() >= central.width() * 0.90
                    && measure_rect.height() >= central.height() * 0.90,
                "{vp_name}/si_mode Measure ({measure_rect:?}) must be full-bleed inside central ({central:?})"
            );

            // Exit SI mode: previous preset ('measure') restored unlocked.
            harness.state_mut().gui.set_si_mode(false);
            harness.run();
            assert!(!harness.state().gui.workbench.is_locked());
            assert_eq!(
                harness.state().gui.workbench.store.active_preset_id(),
                "measure"
            );
            assert_all_visible_panels_positive_and_non_overlapping(
                &harness.state().gui.last_panel_rects,
                &format!("{vp_name}/si_exit"),
            );
        }
    }

    fn verify_palette_and_connections_hub_tabs(harness: &mut Harness<'static, EguiApp>) {
        // 1. Ctrl+K opens Command Palette; Escape closes it.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        assert!(harness.state().gui.command_palette.is_open());

        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(!harness.state().gui.command_palette.is_open());

        // 2. Connections Hub renders all 6 tabs cleanly via both open_tab and clicking tab buttons.
        for tab in ConnectionTab::ALL {
            harness.state_mut().gui.connections_hub.open_tab(tab);
            harness.run();
            assert!(harness.state().gui.connections_hub.is_open());
            assert_eq!(harness.state().gui.connections_hub.active_tab(), tab);
        }
        for (label, expected_tab) in [
            ("USB", ConnectionTab::Usb),
            ("BLE", ConnectionTab::Ble),
            ("Network", ConnectionTab::Network),
            ("Serial", ConnectionTab::Serial),
            ("Serial GPS", ConnectionTab::SerialGps),
            ("Drivers", ConnectionTab::Drivers),
        ] {
            harness.get_by_label(label).click();
            harness.run();
            assert_eq!(
                harness.state().gui.connections_hub.active_tab(),
                expected_tab,
                "clicking Connections Hub '{label}' tab button must switch active_tab"
            );
        }

        // Opening Command Palette via Ctrl+K closes Connections Hub.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        assert!(harness.state().gui.command_palette.is_open());
        assert!(!harness.state().gui.connections_hub.is_open());
    }

    fn verify_palette_fuzzy_search_and_si_mode(harness: &mut Harness<'static, EguiApp>) {
        // 2b. Command Palette fuzzy filtering + keyboard execution switches to Preset: Survey.
        harness.run();
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("Preset: Survey".into()));
        harness.step();
        harness.key_press(egui::Key::Enter);
        harness.step();
        harness.run();
        assert!(!harness.state().gui.command_palette.is_open());
        assert_eq!(
            harness.state().gui.workbench.store.active_preset_id(),
            "survey",
            "Command Palette fuzzy search + Enter must switch to Survey preset"
        );

        // 2c. In locked SI Mode, Ctrl+K must omit Preset switching entries (cannot bypass ExitSiMode confirmation).
        harness.state_mut().gui.set_si_mode(true);
        harness.run();
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        harness.run();
        assert!(harness.state().gui.command_palette.is_open());
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("Preset: Survey".into()));
        harness.step();
        harness.key_press(egui::Key::Enter);
        harness.step();
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.store.active_preset_id(),
            "si_mode",
            "SI Mode must not allow switching presets via Command Palette"
        );
        assert!(harness.state().gui.workbench.is_locked());
        harness.key_press(egui::Key::Escape);
        harness.step();
        harness.state_mut().gui.set_si_mode(false);
        harness.run();
    }

    fn verify_modal_isolation_above_palette_and_hub(harness: &mut Harness<'static, EguiApp>) {
        // Re-open Command Palette for modal isolation checks below.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        assert!(harness.state().gui.command_palette.is_open());

        // 3. Modal input-blocking isolation above Command Palette:
        //    First Escape dismisses only the root modal; Command Palette stays open.
        harness
            .state_mut()
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(
                "Alert",
                "Root modal above palette",
            ))));
        harness.run();
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            harness.state().gui.modal_stack.is_empty(),
            "first Escape must dismiss root ModalShell"
        );
        assert!(
            harness.state().gui.command_palette.is_open(),
            "Command Palette must stay open while blocked by root ModalShell"
        );

        // Second Escape closes the now-unblocked Command Palette.
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(!harness.state().gui.command_palette.is_open());

        // 4. Modal input-blocking isolation above Connections Hub + Ctrl+K blocked by modal.
        harness
            .state_mut()
            .gui
            .connections_hub
            .open_tab(ConnectionTab::Network);
        harness
            .state_mut()
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(
                "Alert",
                "Root modal above connections hub",
            ))));
        harness.run();

        // Ctrl+K must not open Command Palette while a root modal is active.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        assert!(!harness.state().gui.command_palette.is_open());
        assert!(harness.state().gui.connections_hub.is_open());

        // First Escape dismisses only the root modal; Connections Hub remains open.
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(harness.state().gui.modal_stack.is_empty());
        assert!(harness.state().gui.connections_hub.is_open());

        // Second Escape closes Connections Hub.
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(!harness.state().gui.connections_hub.is_open());
    }

    #[test]
    fn workbench_command_palette_connections_hub_and_modal_isolation() {
        let tmp = TempDirGuard::new("wb_overlays_modals");
        let app = make_headless_app(tmp.path(), None);
        let size = egui::vec2(1280.0, 800.0);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, egui_app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui_app.render_ui(ui);
                },
                app,
            );
        harness.run();

        verify_palette_and_connections_hub_tabs(&mut harness);
        verify_palette_fuzzy_search_and_si_mode(&mut harness);
        verify_modal_isolation_above_palette_and_hub(&mut harness);
    }

    #[test]
    fn workbench_craft_quiet_light_and_dark_presets_render_cleanly() {
        for (label, brightness) in [
            ("quiet_light", Brightness::Light),
            ("quiet_dark", Brightness::Dark),
        ] {
            let tmp = TempDirGuard::new(&format!("wb_{label}"));
            let app = make_headless_app(tmp.path(), None);

            // Note: intentionally NOT setting MissingGlyphPolicy::Tofu so any missing-glyph
            // tofu in Craft vector-icon chrome or preset panels would fail the test.
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(egui::vec2(1280.0, 800.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    move |ui, app: &mut EguiApp| {
                        let theme_def = app.core.theme_manager().unwrap().current().clone();
                        apply_appearance(
                            ui.ctx(),
                            &theme_def,
                            CraftAppearance {
                                scheme: Scheme::Quiet,
                                brightness: Some(brightness),
                                density: Density::Comfortable,
                                ..Default::default()
                            },
                            13.5,
                        );
                        app.render_ui(ui);
                    },
                    app,
                );

            for preset_id in UNLOCKED_PRESETS {
                assert!(
                    harness.state_mut().gui.workbench.select_preset(preset_id),
                    "{label}: built-in preset '{preset_id}' must exist"
                );
                harness.run();

                let tokens = tokens_from_ctx(&harness.ctx);
                assert_eq!(tokens.scheme, Scheme::Quiet);
                assert_eq!(tokens.brightness, brightness);
                assert_all_visible_panels_positive_and_non_overlapping(
                    &harness.state().gui.last_panel_rects,
                    &format!("{label}/{preset_id}"),
                );
            }

            // Also verify locked SI Mode under Scheme::Quiet + Light/Dark.
            harness.state_mut().gui.set_si_mode(true);
            harness.run();
            assert!(harness.state().gui.workbench.is_locked());
            assert_eq!(harness.state().gui.last_panel_rects.len(), 1);
            assert_all_visible_panels_positive_and_non_overlapping(
                &harness.state().gui.last_panel_rects,
                &format!("{label}/si_mode"),
            );

            harness.state_mut().gui.set_si_mode(false);
            harness.run();
        }
    }

    fn assert_tabbed_edit_roi_isolation(harness: &mut Harness<'static, EguiApp>) {
        // 2. Exit SI Mode, switch to Tabbed mode (which clears ROIs), create a fresh ROI,
        //    and trigger EditRoi: must open on the matching tab and NOT fall back to combined.
        harness.state_mut().gui.set_si_mode(false);
        harness
            .state_mut()
            .gui
            .spectrum_screen
            .set_mode(PlotMode::Tabbed);
        harness.run();
        let mut tabbed_roi = luracs_core::NewRoi::new(500.0, 700.0);
        tabbed_roi.alias = Some("Cs137_tab".to_owned());
        tabbed_roi.owner_spectrum = Some("RegSpec".to_owned());
        drop(
            harness
                .state_mut()
                .core
                .step_with_commands([luracs_core::AppCommand::AddRoi(Box::new(tabbed_roi))]),
        );
        let tabbed_tag = harness
            .state()
            .core
            .roi_manager()
            .registry()
            .keys()
            .next()
            .cloned()
            .expect("tabbed ROI must exist");
        harness
            .state_mut()
            .gui
            .spectrum_screen
            .gui_actions
            .push(GuiAction::EditRoi {
                spectrum: "RegSpec".to_owned(),
                roi_tag: tabbed_tag,
            });
        harness.run();
        assert!(
            harness
                .state()
                .gui
                .spectrum_screen
                .combined
                .roi_view
                .edit_draft
                .is_none(),
            "Tabbed-mode EditRoi must not populate combined.roi_view.edit_draft"
        );
        assert!(
            harness
                .state()
                .gui
                .spectrum_screen
                .tabs
                .get("RegSpec")
                .is_some_and(|tab| tab.roi_view.edit_draft.is_some()),
            "Tabbed-mode EditRoi must open edit_draft on the matching spectrum tab"
        );

        // 3. Switching mode back to Combined must clear all edit_drafts so no hidden modal remains.
        harness
            .state_mut()
            .gui
            .spectrum_screen
            .set_mode(PlotMode::Combined);
        assert!(!harness.state().gui.spectrum_screen.has_open_modal());
        assert!(
            harness
                .state()
                .gui
                .spectrum_screen
                .tabs
                .values()
                .all(|tab| tab.roi_view.edit_draft.is_none())
        );
    }

    #[test]
    fn workbench_edit_roi_in_si_mode_and_tabbed_mode_no_deadlock() {
        let tmp = TempDirGuard::new("wb_edit_roi_modes");
        let mut app = make_headless_app(tmp.path(), None);
        let mut new_roi = luracs_core::NewRoi::new(500.0, 700.0);
        new_roi.alias = Some("Cs137".to_owned());
        new_roi.owner_spectrum = Some("RegSpec".to_owned());
        drop(
            app.core
                .step_with_commands([luracs_core::AppCommand::AddRoi(Box::new(new_roi))]),
        );
        let roi_tag = app
            .core
            .roi_manager()
            .registry()
            .keys()
            .next()
            .cloned()
            .expect("ROI must exist after AddRoi");

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, egui_app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui_app.render_ui(ui);
                },
                app,
            );
        harness.run();

        // 1. In locked SI Mode (where Spectrum is not open), EditRoi must be skipped cleanly.
        harness.state_mut().gui.set_si_mode(true);
        harness.run();
        harness
            .state_mut()
            .gui
            .spectrum_screen
            .gui_actions
            .push(GuiAction::EditRoi {
                spectrum: "RegSpec".to_owned(),
                roi_tag,
            });
        harness.run();
        assert!(
            !harness.state().gui.spectrum_screen.has_open_modal(),
            "EditRoi in SI Mode must not open a hidden Edit ROI modal"
        );

        assert_tabbed_edit_roi_isolation(&mut harness);
    }

    #[test]
    fn workbench_inactive_deconvolution_error_auto_focuses_or_promotes_in_si_mode() {
        let tmp = TempDirGuard::new("wb_deconv_error");
        let app = make_headless_app(tmp.path(), None);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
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

        // 1. Unlocked preset: Deconvolution is not open; worker error must auto-open/focus it
        //    so the user can see and dismiss the modal without deadlock.
        assert!(
            !harness
                .state()
                .gui
                .workbench
                .is_panel_active(PanelId::Deconvolution)
        );
        harness
            .state_mut()
            .gui
            .deconvolution_window
            .set_error_for_test("Response matrix mismatch");
        harness.run();
        assert!(
            harness
                .state()
                .gui
                .workbench
                .is_panel_active(PanelId::Deconvolution),
            "worker error on inactive Deconvolution panel must auto-focus/open it when unlocked"
        );
        // Dismiss the Deconvolution error modal with Escape.
        harness.key_press(egui::Key::Escape);
        harness.step();
        harness.run();
        assert!(!harness.state().gui.deconvolution_window.has_open_modal());

        // 2. Locked SI Mode: Deconvolution cannot be opened; worker error must be promoted to
        //    the ROOT modal stack and cleared on deconvolution_window.
        harness.state_mut().gui.set_si_mode(true);
        harness.run();
        assert!(harness.state().gui.workbench.is_locked());
        harness
            .state_mut()
            .gui
            .deconvolution_window
            .set_error_for_test("Background worker failed in SI mode");
        harness.run();
        assert!(
            !harness.state().gui.deconvolution_window.has_open_modal(),
            "local Deconvolution error must be cleared after promotion in SI mode"
        );
        assert!(
            !harness.state().gui.modal_stack.is_empty(),
            "Deconvolution error must be promoted to ROOT modal_stack in SI mode"
        );
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(harness.state().gui.modal_stack.is_empty());
    }

    #[test]
    fn workbench_isotopics_filter_overlay_escape_and_modal_isolation() {
        let tmp = TempDirGuard::new("wb_isotopics_overlay");
        let app = make_headless_app(tmp.path(), None);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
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

        // Activate Isotopics tab and open its filter overlay.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Isotopics);
        harness.state_mut().gui.isotopics_tab.filter_menu_open = true;
        harness.run();
        assert!(harness.state().gui.isotopics_tab.is_filter_overlay_open());

        // While the filter overlay is open, Spectrum log shortcut ('L') must be blocked.
        let log_before = harness.state().gui.spectrum_screen.combined.log;
        harness.key_press(egui::Key::L);
        harness.step();
        harness.run();
        assert_eq!(
            harness.state().gui.spectrum_screen.combined.log,
            log_before,
            "Spectrum 'L' shortcut must be blocked while Isotopics filter overlay is open"
        );

        // Push a foreground ROOT modal above the filter overlay:
        // First Escape must dismiss only the ROOT modal; filter overlay must remain open.
        harness
            .state_mut()
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(
                "Alert",
                "Root modal above isotopics filter",
            ))));
        harness.run();
        harness.key_press(egui::Key::Escape);
        harness.step();
        harness.run();
        assert!(harness.state().gui.modal_stack.is_empty());
        assert!(
            harness.state().gui.isotopics_tab.is_filter_overlay_open(),
            "Isotopics filter overlay must not consume Escape while a ROOT modal is open above it"
        );

        // Second Escape closes the now-unblocked Isotopics filter overlay.
        harness.key_press(egui::Key::Escape);
        harness.step();
        harness.run();
        assert!(
            !harness.state().gui.isotopics_tab.is_filter_overlay_open(),
            "second Escape must close the Isotopics filter overlay"
        );
    }

    fn assert_font24_si_mode_ribbon(
        harness: &mut Harness<'static, EguiApp>,
        vp_label: &str,
        size: egui::Vec2,
    ) {
        // Also verify locked SI mode at 24 pt font scale.
        harness.state_mut().gui.set_si_mode(true);
        harness.run();
        assert!(harness.state().gui.workbench.is_locked());
        assert_eq!(harness.state().gui.last_panel_rects.len(), 1);
        let measure_rect = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Measure)
            .copied()
            .expect("Measure must render in SI mode at 24 pt");
        assert_positive_rect(measure_rect, &format!("font24/{vp_label}/si_mode Measure"));
        for label in [
            "File",
            "View",
            "Options",
            "Help",
            "0 dev",
            "Search commands & panels (Ctrl+K)",
            "SI Mode",
            "Exit SI Mode…",
        ] {
            assert_button_visible_in_viewport(
                harness,
                label,
                size,
                &format!("font24/{vp_label}/si_mode"),
            );
        }
        assert!(
            harness.query_by_label("Start").is_none(),
            "font24/{vp_label}/si_mode: Start button must not appear in the top ribbon"
        );
        let dev_rect = harness.get_by_label("0 dev").rect();
        let search_rect = harness
            .get_by_label("Search commands & panels (Ctrl+K)")
            .rect();
        let si_badge_rect = harness.get_by_label("SI Mode").rect();
        let exit_si_rect = harness.get_by_label("Exit SI Mode…").rect();
        assert!(
            dev_rect.max.x <= search_rect.min.x + 1.0,
            "font24/{vp_label}/si_mode: 0 dev ({dev_rect:?}) must not overlap Search ({search_rect:?})"
        );
        assert!(
            search_rect.max.x <= si_badge_rect.min.x + 1.0,
            "font24/{vp_label}/si_mode: Search ({search_rect:?}) must not overlap SI Mode ({si_badge_rect:?})"
        );
        assert!(
            si_badge_rect.max.x <= exit_si_rect.min.x + 1.0,
            "font24/{vp_label}/si_mode: SI Mode ({si_badge_rect:?}) must not overlap Exit SI Mode… ({exit_si_rect:?})"
        );
    }

    #[test]
    fn workbench_large_font_24_presets_and_ribbon() {
        for (vp_label, size) in [
            ("1280x800", egui::vec2(1280.0, 800.0)),
            ("800x600", egui::vec2(800.0, 600.0)),
        ] {
            let tmp = TempDirGuard::new(&format!("wb_font24_presets_{vp_label}"));
            let app = make_headless_app(tmp.path(), Some(24));

            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, egui_app: &mut EguiApp| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        apply_font_size(ui.ctx(), 24.0);
                        egui_app.render_ui(ui);
                    },
                    app,
                );

            for preset_id in UNLOCKED_PRESETS {
                assert!(harness.state_mut().gui.workbench.select_preset(preset_id));
                harness.run();

                let ctx_label = format!("font24/{vp_label}/{preset_id}");
                assert_all_visible_panels_positive_and_non_overlapping(
                    &harness.state().gui.last_panel_rects,
                    &ctx_label,
                );
                for label in [
                    "File",
                    "View",
                    "Options",
                    "Help",
                    "0 dev",
                    "Search commands & panels (Ctrl+K)",
                    "Choose a Workspace",
                ] {
                    assert_button_visible_in_viewport(&harness, label, size, &ctx_label);
                }
                assert!(
                    harness.query_by_label("Start").is_none(),
                    "{ctx_label}: Start button must not appear in the top ribbon"
                );
                let dev_rect = harness.get_by_label("0 dev").rect();
                let search_rect = harness
                    .get_by_label("Search commands & panels (Ctrl+K)")
                    .rect();
                let ws_rect = harness.get_by_label("Choose a Workspace").rect();
                assert!(
                    dev_rect.max.x <= search_rect.min.x + 1.0,
                    "{ctx_label}: 0 dev ({dev_rect:?}) must not overlap Search ({search_rect:?})"
                );
                assert!(
                    search_rect.max.x <= ws_rect.min.x + 1.0,
                    "{ctx_label}: Search ({search_rect:?}) must not overlap Workspace Switcher ({ws_rect:?})"
                );
            }

            assert_font24_si_mode_ribbon(&mut harness, vp_label, size);
        }
    }

    #[test]
    fn workbench_command_registry_availability() {
        let tmp = TempDirGuard::new("wb_cmd_avail");
        let app = make_headless_app(tmp.path(), None);
        let size = egui::vec2(1280.0, 800.0);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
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

        // 1. Command Palette respects live CommandRegistry availability:
        //    with no detector connected, needs_detector commands ("Start Acquisition",
        //    "Disconnect All") must be excluded from the palette.
        assert!(
            harness.state().core.run_manager().list_devices().is_empty(),
            "test fixture must have no connected detectors"
        );
        for detector_only_query in ["Start Acquisition", "Disconnect All"] {
            harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
            harness.step();
            harness.run();
            assert!(harness.state().gui.command_palette.is_open());

            harness
                .input_mut()
                .events
                .push(egui::Event::Text(detector_only_query.into()));
            harness.step();
            harness.run();

            assert!(
                harness.query_by_label(detector_only_query).is_none(),
                "needs_detector command '{detector_only_query}' must be excluded when no detector is connected"
            );

            // Pressing Enter with no matching command must not activate anything or close the palette.
            harness.key_press(egui::Key::Enter);
            harness.step();
            assert!(
                harness.state().gui.command_palette.is_open(),
                "Enter on empty detector-only search '{detector_only_query}' must keep palette open"
            );

            harness.key_press(egui::Key::Escape);
            harness.step();
            assert!(!harness.state().gui.command_palette.is_open());
        }

        // 4. Non-detector commands remain available and executable via Command Palette.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        harness.run();
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("Preset: Calibration".into()));
        harness.step();
        harness.key_press(egui::Key::Enter);
        harness.step();
        harness.run();
        assert!(!harness.state().gui.command_palette.is_open());
        assert_eq!(
            harness.state().gui.workbench.store.active_preset_id(),
            "calibration",
            "available non-detector command must execute cleanly from Command Palette"
        );
    }

    fn assert_corrupt_and_legacy_layout_recovery(dir: &Path, layouts_path: &Path) {
        // 4. Corrupt JSON recovery falls back cleanly to built-in defaults.
        std::fs::write(layouts_path, "{ not valid json !!!").expect("write corrupt layouts.json");
        {
            let app = make_headless_app(dir, None);
            assert_eq!(app.gui.workbench.store.active_preset_id(), "default");
            assert_eq!(app.gui.workbench.store.presets().len(), 6);

            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(egui::vec2(1280.0, 800.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, egui_app: &mut EguiApp| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        egui_app.render_ui(ui);
                    },
                    app,
                );
            harness.run();
            assert_all_visible_panels_positive_and_non_overlapping(
                &harness.state().gui.last_panel_rects,
                "corrupt-recovery/default",
            );
        }

        // 5. Unsupported schema_version also recovers cleanly to built-in defaults.
        std::fs::write(
            layouts_path,
            r#"{"schema_version": 999, "active_preset_id": "analysis", "presets": []}"#,
        )
        .expect("write unsupported schema layouts.json");
        let recovered = LayoutStore::load_or_default(layouts_path);
        assert_eq!(recovered.active_preset_id(), "default");
        assert_eq!(recovered.presets().len(), 6);

        // 6. Legacy schema_version 1 (pre-Craft egui_dock format) cleanly falls back to v2 defaults
        //    without panicking and renders all panels in a fresh EguiApp.
        let legacy_v1_json = r#"{
        "schema_version": 1,
        "active_preset_id": "custom-legacy",
        "presets": [
            {
                "id": "custom-legacy",
                "name": "Custom Legacy",
                "built_in": false,
                "locked": false,
                "dock_state": {
                    "main_surface": {
                        "tree": [
                            { "Leaf": { "rect": { "min": [0.0, 0.0], "max": [1280.0, 800.0] }, "viewport": { "min": [0.0, 0.0], "max": [1280.0, 800.0] }, "tabs": ["Spectrum"], "active": 0 } }
                        ]
                    }
                }
            }
        ]
    }"#;
        std::fs::write(layouts_path, legacy_v1_json).expect("write legacy v1 layouts.json");
        {
            let recovered_v1 = LayoutStore::load_or_default(layouts_path);
            assert_eq!(recovered_v1.active_preset_id(), "default");
            assert_eq!(recovered_v1.presets().len(), 6);

            let app = make_headless_app(dir, None);
            assert_eq!(app.gui.workbench.store.active_preset_id(), "default");
            assert_eq!(app.gui.workbench.store.presets().len(), 6);

            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(egui::vec2(1280.0, 800.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, egui_app: &mut EguiApp| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        egui_app.render_ui(ui);
                    },
                    app,
                );
            harness.run();
            assert_all_visible_panels_positive_and_non_overlapping(
                &harness.state().gui.last_panel_rects,
                "legacy-v1-fallback/analysis",
            );
        }
    }

    #[test]
    fn workbench_user_preset_persistence_corrupt_recovery_and_factory_reset() {
        let tmp = TempDirGuard::new("wb_persistence");

        // 1. Create a user preset with an extra docked panel and persist layouts.json.
        let layouts_path = {
            let mut app = make_headless_app(tmp.path(), None);
            let new_id = app.gui.workbench.store.save_current_as("Field Run");
            app.gui.workbench.focus_or_open(PanelId::PeakFeatures);
            app.gui.workbench.mark_dirty();
            app.gui.workbench.save_if_dirty();
            assert_eq!(app.gui.workbench.store.active_preset_id(), new_id);
            assert!(app.gui.workbench.layouts_path.exists());
            let raw_v2 = std::fs::read_to_string(&app.gui.workbench.layouts_path)
                .expect("read v2 layouts.json");
            let parsed_v2: serde_json::Value =
                serde_json::from_str(&raw_v2).expect("parse v2 layouts.json");
            assert_eq!(
                parsed_v2
                    .get("schema_version")
                    .and_then(serde_json::Value::as_u64),
                Some(u64::from(
                    luracs_egui::gui::workbench::CURRENT_SCHEMA_VERSION
                )),
                "persisted layouts.json must use CURRENT_SCHEMA_VERSION"
            );
            app.gui.workbench.layouts_path.clone()
        };

        // 2. Reload a fresh EguiApp from the same directory: user preset round-trips cleanly.
        {
            let app = make_headless_app(tmp.path(), None);
            assert_eq!(app.gui.workbench.store.active_preset_id(), "field-run");
            assert!(app.gui.workbench.is_panel_open(PanelId::PeakFeatures));

            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(egui::vec2(1280.0, 800.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, egui_app: &mut EguiApp| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        egui_app.render_ui(ui);
                    },
                    app,
                );
            harness.run();
            assert_all_visible_panels_positive_and_non_overlapping(
                &harness.state().gui.last_panel_rects,
                "reloaded/field-run",
            );
        }

        // 3. Factory reset restores modified built-in presets while preserving user presets,
        //    and persists the reset cleanly to disk.
        {
            let mut wb = WorkbenchState::load(layouts_path.clone());
            assert!(wb.select_preset("analysis"));
            wb.focus_or_open(PanelId::Deconvolution);
            assert!(wb.is_panel_open(PanelId::Deconvolution));

            wb.store.reset_all_built_ins();
            wb.mark_dirty();
            wb.save_if_dirty();
            assert!(!wb.is_panel_open(PanelId::Deconvolution));
            assert!(
                wb.store.preset("field-run").is_some(),
                "reset_all_built_ins must preserve user presets"
            );

            let reloaded = WorkbenchState::load(layouts_path.clone());
            assert!(
                !reloaded.is_panel_open(PanelId::Deconvolution),
                "factory reset must persist to disk across reload"
            );
            assert!(
                reloaded.store.preset("field-run").is_some(),
                "user preset must still be preserved after reload"
            );
        }

        assert_corrupt_and_legacy_layout_recovery(tmp.path(), &layouts_path);
    }

    fn visit_capsule_shapes(
        shape: &egui::Shape,
        clip: egui::Rect,
        texts: &mut Vec<(String, egui::Rect, egui::Rect)>,
        rects: &mut Vec<(egui::Rect, egui::Rect)>,
    ) {
        if let egui::Shape::Vec(children) = shape {
            for child in children {
                visit_capsule_shapes(child, clip, texts, rects);
            }
        } else if let egui::Shape::Rect(rs) = shape {
            rects.push((rs.rect, clip));
        } else if let egui::Shape::Text(ts) = shape {
            texts.push((
                ts.galley.text().to_owned(),
                ts.galley.rect.translate(ts.pos.to_vec2()),
                clip,
            ));
        }
    }

    #[test]
    fn survey_preset_under_capsule_theme_does_not_clip_map_status_or_spectrogram_sidebar() {
        let tmp = TempDirGuard::new("survey_capsule_clip");
        let mut capsule_mocha = luracs_core::theme::catppuccin_mocha();
        capsule_mocha.shape = Some(ShapeSeed {
            radius: Some(RadiusSeed {
                button: Some(999.0),
                pill: Some(999.0),
                ..Default::default()
            }),
            radius_offset: None,
            edge: None,
            knob: None,
            wells: None,
        });

        for size in [egui::vec2(1024.0, 575.0), egui::vec2(1280.0, 800.0)] {
            let mut app = make_headless_app(tmp.path(), None);
            assert!(app.gui.workbench.select_preset("survey"));

            let ctx = egui::Context::default();
            luracs_egui::app::install_craft_runtime(&ctx);
            ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
            apply_appearance(
                &ctx,
                &capsule_mocha,
                CraftAppearance {
                    scheme: Scheme::Quiet,
                    brightness: None,
                    density: Density::Comfortable,
                    ..Default::default()
                },
                14.0,
            );

            let mut shapes = Vec::new();
            for frame_idx in 0_u32..3_u32 {
                let mut raw_input = egui::RawInput {
                    time: Some(f64::from(frame_idx) * 0.016_f64),
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                };
                app.raw_input_hook(&ctx, &mut raw_input);
                let mut out = ctx.run_ui(raw_input, |ui| {
                    app.render_ui(ui);
                });
                out.textures_delta.clear();
                shapes = out.shapes;
            }

            let map_rect = *app
                .gui
                .last_panel_rects
                .get(&PanelId::Map)
                .expect("Map panel rendered in survey preset");
            let sg_rect = *app
                .gui
                .last_panel_rects
                .get(&PanelId::Spectrogram)
                .expect("Spectrogram panel rendered in survey preset");

            let mut texts = Vec::new();
            let mut rects = Vec::new();
            for clipped in &shapes {
                visit_capsule_shapes(&clipped.shape, clipped.clip_rect, &mut texts, &mut rects);
            }

            // 1. Map "GPS: Disconnected" must be inset from the Map panel's left border and unclipped.
            let gps_match = texts
                .iter()
                .find(|(text, _, _)| text == "GPS: Disconnected");
            assert!(
                gps_match.is_some(),
                "missing 'GPS: Disconnected' at {size:?}"
            );
            let (_, gps_rect, gps_clip) = gps_match.expect("checked above");
            assert!(
                gps_rect.left() >= map_rect.left() + 4.0,
                "at {size:?}, 'GPS: Disconnected' ({gps_rect:?}) touches/clips left edge of Map panel ({map_rect:?})"
            );
            assert!(
                gps_rect.left() >= gps_clip.left() - 0.5
                    && gps_rect.right() <= gps_clip.right() + 0.5,
                "at {size:?}, 'GPS: Disconnected' ({gps_rect:?}) clipped by {gps_clip:?}"
            );

            // 2. Spectrogram sidebar controls must render without horizontal clipping or elision.
            let sg_sidebar_right = app.gui.spectrogram_screen.last_waterfall_rect.left();
            assert!(
                texts.iter().any(
                    |(text, rect, _)| text.trim() == "Load" && rect.center().x > sg_rect.left()
                ),
                "at {size:?}, Spectrogram 'Load' button must not be elided"
            );
            for (rect, clip) in &rects {
                if rect.left() >= sg_rect.left()
                    && rect.left() < sg_sidebar_right - 4.0
                    && rect.width() < (sg_sidebar_right - sg_rect.left())
                    && rect.width() >= 20.0
                    && rect.height() <= 200.0
                {
                    let over_r = rect.right() - clip.right();
                    let over_l = clip.left() - rect.left();
                    assert!(
                        over_r <= 0.5 && over_l <= 0.5,
                        "at {size:?}, Spectrogram sidebar control rect ({rect:?}) sliced horizontally by clip_rect ({clip:?}) (over_l={over_l:.1}, over_r={over_r:.1})"
                    );
                }
            }
        }
    }
}
