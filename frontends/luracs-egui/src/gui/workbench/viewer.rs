//! [`luracs_ui_kit::dock::DockTabViewer`] bridging [`PanelId`] tabs to LuRaCs screens and dock panels.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use luracs_core::AppCore;
use luracs_core::settings::SharedSettingsExt;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_ui_kit::IconId;
use luracs_ui_kit::dock::DockTabViewer;

use crate::gui::{
    CalibrationWindow, ConsoleTab, DataLibraryWindow, DeconvolutionWindow, DetectorsTab,
    EfficiencyWindow, GuiAction, IsotopicsTab, MapScreen, MeasureScreen, Modal, PeakFeaturesWindow,
    RealTimeValuesTab, ResolutionWindow, SpectrogramRoisTab, SpectrogramScreen, SpectrumInfoTab,
    SpectrumRoisTab, SpectrumScreen, SystemLogTab,
};

use super::{InspectorContext, PanelId, SelectionContext, render_inspector};

/// Per-frame modal interaction flags forwarded into [`WorkbenchTabViewer`].
#[derive(Debug, Clone, Copy)]
pub struct DockModalFlags {
    pub root_modal_open: bool,
    pub spectrum_modal_open: bool,
    pub spectrogram_modal_open: bool,
    pub spectrum_roi_modal_open: bool,
    pub data_library_modal_open: bool,
    pub deconvolution_modal_open: bool,
    pub isotopics_filter_open: bool,
}

impl DockModalFlags {
    #[must_use]
    pub const fn any_open(self) -> bool {
        self.root_modal_open
            || self.spectrum_modal_open
            || self.spectrogram_modal_open
            || self.spectrum_roi_modal_open
            || self.data_library_modal_open
            || self.deconvolution_modal_open
            || self.isotopics_filter_open
    }
}

/// [`DockTabViewer`] rendering all LuRaCs workbench panels.
pub struct WorkbenchTabViewer<'a> {
    pub core: &'a AppCore,
    pub render_state: Option<&'a RenderState>,
    pub modal_stack: &'a mut Vec<Modal>,

    pub spectrum_screen: &'a mut SpectrumScreen,
    pub spectrogram_screen: &'a mut SpectrogramScreen,
    pub map_screen: &'a mut MapScreen,
    pub measure_screen: &'a mut MeasureScreen,

    pub spectrum_info_tab: &'a mut SpectrumInfoTab,
    pub spectrum_roi_tab: &'a mut SpectrumRoisTab,
    pub spectrogram_roi_tab: &'a mut SpectrogramRoisTab,
    pub real_time_values_tab: &'a mut RealTimeValuesTab,
    pub devices_tab: &'a mut DetectorsTab,
    pub isotopics_tab: &'a mut IsotopicsTab,
    pub console_tab: &'a mut ConsoleTab,
    pub log_tab: &'a mut SystemLogTab,

    pub data_library: &'a mut DataLibraryWindow,
    pub calibration_window: &'a mut CalibrationWindow,
    pub resolution_window: &'a mut ResolutionWindow,
    pub efficiency_window: &'a mut EfficiencyWindow,
    pub deconvolution_window: &'a mut DeconvolutionWindow,
    pub peak_features_window: &'a mut PeakFeaturesWindow,

    pub spectrogram_data: &'a HashMap<String, Arc<WrappedSpectrogramData>>,
    pub view_realtime_avg_line: bool,
    pub view_spectrogram_rois_compact: bool,

    pub locked: bool,
    pub modal_flags: DockModalFlags,
    pub selection: &'a SelectionContext,
    pub inspector_actions: Vec<GuiAction>,
    pub close_requested_panels: Vec<PanelId>,
    pub panel_rects: &'a mut HashMap<PanelId, egui::Rect>,
}

impl std::fmt::Debug for WorkbenchTabViewer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkbenchTabViewer")
            .field("locked", &self.locked)
            .field("modal_flags", &self.modal_flags)
            .finish_non_exhaustive()
    }
}

impl DockTabViewer for WorkbenchTabViewer<'_> {
    type Tab = PanelId;

    fn title(&mut self, tab: &Self::Tab) -> String {
        tab.title().to_owned()
    }

    fn icon(&mut self, tab: &Self::Tab) -> Option<IconId> {
        Some(tab.icon())
    }

    fn closable(&self, tab: &Self::Tab) -> bool {
        !self.locked && tab.closable()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        self.panel_rects.insert(*tab, ui.max_rect());

        let m = self.modal_flags;
        match *tab {
            PanelId::Spectrum => {
                let enabled = !(m.root_modal_open
                    || m.spectrum_roi_modal_open
                    || m.spectrogram_modal_open
                    || m.data_library_modal_open
                    || m.deconvolution_modal_open
                    || m.isotopics_filter_open);
                ui.add_enabled_ui(enabled, |ui| {
                    let theme_def = self
                        .core
                        .theme_manager()
                        .as_ref()
                        .expect("GUI AppCore has theme_manager")
                        .current();
                    let settings_guard = self.core.settings.read_settings();
                    self.spectrum_screen.render(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.roi_manager(),
                        &settings_guard,
                        theme_def,
                        self.render_state,
                    );
                });
            }
            PanelId::Spectrogram => {
                let enabled = !(m.root_modal_open
                    || m.spectrum_roi_modal_open
                    || m.spectrum_modal_open
                    || m.data_library_modal_open
                    || m.deconvolution_modal_open
                    || m.isotopics_filter_open);
                ui.add_enabled_ui(enabled, |ui| {
                    let devices = self.core.run_manager().list_devices();
                    let theme = self
                        .core
                        .theme_manager()
                        .as_ref()
                        .expect("GUI AppCore has theme_manager")
                        .current();
                    let settings_guard = self.core.settings.read_settings();
                    self.spectrogram_screen.render(
                        ui,
                        self.core.spectrogram_manager(),
                        self.spectrogram_data,
                        &settings_guard,
                        theme,
                        &devices,
                    );
                });
            }
            PanelId::Map => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    self.map_screen
                        .render(ui, &self.core.settings, self.modal_stack);
                });
            }
            PanelId::Measure => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    self.measure_screen
                        .render(ui, &self.core.settings, self.modal_stack);
                });
            }
            PanelId::Isotopics => {
                let enabled = !(m.root_modal_open
                    || m.spectrum_modal_open
                    || m.spectrogram_modal_open
                    || m.spectrum_roi_modal_open
                    || m.data_library_modal_open
                    || m.deconvolution_modal_open);
                ui.add_enabled_ui(enabled, |ui| {
                    let settings_guard = self.core.settings.read_settings();
                    let active_tab = self.spectrum_screen.current_owner();
                    self.isotopics_tab.render(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.roi_manager(),
                        &settings_guard,
                        active_tab,
                    );
                });
            }
            PanelId::SpectrumDerivatives => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    self.isotopics_tab.render_derivatives(ui);
                });
            }
            PanelId::SpectrumRois => {
                let enabled = !(m.root_modal_open
                    || m.spectrum_modal_open
                    || m.spectrogram_modal_open
                    || m.data_library_modal_open
                    || m.deconvolution_modal_open
                    || m.isotopics_filter_open);
                ui.add_enabled_ui(enabled, |ui| {
                    let use_chi2 = self.core.settings.read_settings().optimizer.use_chi2_weight;
                    self.spectrum_roi_tab.render(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.roi_manager(),
                        self.modal_stack,
                        use_chi2,
                    );
                });
            }
            PanelId::SpectrogramRois => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    let settings_guard = self.core.settings.read_settings();
                    self.spectrogram_roi_tab.render_impl(
                        ui,
                        self.core.spectrogram_manager(),
                        &settings_guard,
                        self.render_state,
                        self.view_spectrogram_rois_compact,
                    );
                });
            }
            PanelId::SpectrumInfo => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    self.spectrum_info_tab.render(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.run_manager(),
                    );
                });
            }
            PanelId::RealTimeValues => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    let settings_guard = self.core.settings.read_settings();
                    self.real_time_values_tab.render(
                        ui,
                        self.view_realtime_avg_line,
                        &settings_guard,
                    );
                });
            }
            PanelId::Detectors => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    self.devices_tab.render(ui, self.core.run_manager());
                });
            }
            PanelId::Console => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    self.console_tab.render(ui, self.core);
                });
            }
            PanelId::SystemLog => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    self.log_tab.render(ui, &self.core.log_buffer);
                });
            }
            PanelId::DataLibrary => {
                let enabled = !(m.root_modal_open
                    || m.spectrum_modal_open
                    || m.spectrogram_modal_open
                    || m.spectrum_roi_modal_open
                    || m.deconvolution_modal_open
                    || m.isotopics_filter_open);
                let mut close_req = false;
                ui.add_enabled_ui(enabled, |ui| {
                    close_req = self.data_library.render_contents(
                        ui,
                        self.core.io_manager(),
                        self.core.spectrum_manager(),
                        self.core.spectrogram_manager(),
                        &self.core.settings,
                        !self.locked,
                    );
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::DataLibrary);
                }
            }
            PanelId::Calibration => {
                let mut close_req = false;
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    close_req = self.calibration_window.render_contents(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.io_manager(),
                        !self.locked,
                    );
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::Calibration);
                }
            }
            PanelId::Resolution => {
                let mut close_req = false;
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    close_req = self.resolution_window.render_contents(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.io_manager(),
                        !self.locked,
                    );
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::Resolution);
                }
            }
            PanelId::Efficiency => {
                let mut close_req = false;
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    close_req = self.efficiency_window.render_contents(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.io_manager(),
                        !self.locked,
                    );
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::Efficiency);
                }
            }
            PanelId::Deconvolution => {
                let enabled = !(m.root_modal_open
                    || m.spectrum_modal_open
                    || m.spectrogram_modal_open
                    || m.spectrum_roi_modal_open
                    || m.data_library_modal_open
                    || m.isotopics_filter_open);
                let mut close_req = false;
                ui.add_enabled_ui(enabled, |ui| {
                    close_req = self.deconvolution_window.render_contents(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.io_manager(),
                        &self.core.settings,
                        !self.locked,
                    );
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::Deconvolution);
                }
            }
            PanelId::PeakFeatures => {
                let mut close_req = false;
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    close_req = self.peak_features_window.render_contents(
                        ui,
                        self.spectrum_screen,
                        !self.locked,
                    );
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::PeakFeatures);
                }
            }
            PanelId::Inspector => {
                ui.add_enabled_ui(!m.any_open(), |ui| {
                    let mut inspector_ctx = InspectorContext {
                        core: self.core,
                        spectrum_screen: self.spectrum_screen,
                        spectrogram_screen: self.spectrogram_screen,
                        map_screen: self.map_screen,
                        devices_tab: self.devices_tab,
                        spectrogram_data: self.spectrogram_data,
                    };
                    let actions = render_inspector(ui, self.selection, &mut inspector_ctx);
                    self.inspector_actions.extend(actions);
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    use super::*;
    use crate::app::EguiApp;
    use crate::app::tests::make_headless_app;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "luracs_workbench_viewer_{label}_{}",
                std::process::id()
            ));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).expect("create temp test directory");
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    fn promoted_analytical_and_library_panels_render_docked() {
        let promoted: [(PanelId, &str); 6] = [
            (PanelId::DataLibrary, "Spectrum Library"),
            (PanelId::Calibration, "Assign to spectrum"),
            (PanelId::Resolution, "Assign to Instrument Model"),
            (PanelId::Efficiency, "Assign to Selected Instrument"),
            (PanelId::Deconvolution, "Algorithm"),
            (PanelId::PeakFeatures, "Backscatter"),
        ];

        for (size_label, size) in [
            ("1280x800", egui::vec2(1280.0, 800.0)),
            ("800x600", egui::vec2(800.0, 600.0)),
        ] {
            let dir = TempDirGuard::new(&format!("promoted_{size_label}"));
            let app = make_headless_app(&dir.0);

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

            for (panel, expected_label) in promoted {
                harness.state_mut().gui.workbench.focus_or_open(panel);
                harness.run();

                let rect = harness
                    .state()
                    .gui
                    .last_panel_rects
                    .get(&panel)
                    .copied()
                    .unwrap_or(egui::Rect::NOTHING);
                assert!(
                    rect.width() > 0.0 && rect.height() > 0.0,
                    "{panel:?} at {size_label} must have positive rect, got {rect:?}"
                );
                assert!(
                    harness.query_by_label(expected_label).is_some(),
                    "{panel:?} at {size_label} must render real panel UI containing {expected_label:?}"
                );
            }
        }
    }

    #[test]
    fn menu_and_action_routing_opens_promoted_panels_and_preserves_efficiency_state() {
        use crate::gui::{DataLibraryTab, GuiAction, MenuBarCommand};

        let dir = TempDirGuard::new("menu_routing");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder()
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

        let ctx = harness.ctx.clone();
        for (cmd, expected_panel) in [
            (MenuBarCommand::OpenDataLibrary, PanelId::DataLibrary),
            (MenuBarCommand::OpenCalibration, PanelId::Calibration),
            (MenuBarCommand::OpenResolution, PanelId::Resolution),
            (MenuBarCommand::OpenEfficiency, PanelId::Efficiency),
            (MenuBarCommand::OpenDeconvolution, PanelId::Deconvolution),
            (MenuBarCommand::OpenPeakFeatures, PanelId::PeakFeatures),
        ] {
            let app = harness.state_mut();
            app.gui.handle_menu_command(&ctx, &app.core, cmd);
            assert!(
                app.gui.workbench.is_panel_open(expected_panel),
                "{expected_panel:?} should be open after menu command"
            );
        }

        // Render Efficiency once so initial setup clears `needs_init`.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Efficiency);
        harness.run();
        assert!(
            !harness.state().gui.efficiency_window.needs_init_for_test(),
            "Efficiency should clear needs_init after first render"
        );

        // Re-invoking OpenEfficiency on an already-open tab must not re-arm needs_init.
        {
            let app = harness.state_mut();
            app.gui
                .handle_menu_command(&ctx, &app.core, MenuBarCommand::OpenEfficiency);
        }
        assert!(
            !harness.state().gui.efficiency_window.needs_init_for_test(),
            "OpenEfficiency must not clobber selections when Efficiency tab is already open"
        );

        // GuiAction::OpenDataLibrary(Some(tab)) selects the requested tab and focuses DataLibrary.
        {
            let app = harness.state_mut();
            app.gui.handle_gui_actions(
                &ctx,
                &app.core,
                vec![GuiAction::OpenDataLibrary(Some(DataLibraryTab::Roi))],
            );
        }
        assert_eq!(
            harness.state().gui.data_library.active_tab,
            DataLibraryTab::Roi
        );
        assert!(
            harness
                .state()
                .gui
                .workbench
                .is_panel_open(PanelId::DataLibrary)
        );
    }

    #[test]
    fn docked_footer_close_removes_tab_and_respects_locked_preset() {
        let dir = TempDirGuard::new("footer_close_lock");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder()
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

        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Calibration);
        harness.run();
        assert!(
            harness
                .state()
                .gui
                .workbench
                .is_panel_open(PanelId::Calibration)
        );

        harness.get_by_label("Close").click();
        harness.run();
        assert!(
            !harness
                .state()
                .gui
                .workbench
                .is_panel_open(PanelId::Calibration),
            "Footer Close button must close the docked tab when unlocked"
        );

        // Re-open, lock the active preset, and verify footer Close is suppressed.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Calibration);
        harness.state_mut().gui.workbench.active_preset_mut().locked = true;
        harness.run();
        assert!(
            harness.query_by_label("Close").is_none(),
            "Footer Close button must be suppressed when preset is locked"
        );
    }

    #[test]
    fn promoted_panel_modals_gate_sibling_panels() {
        let dir = TempDirGuard::new("promoted_modals");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder()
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

        // Trigger DataLibrary's ConfirmDeletion ModalShell.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::DataLibrary);
        harness
            .state_mut()
            .gui
            .data_library
            .selected_spectrums
            .insert(PathBuf::from("dummy.xml"));
        harness.run();
        harness.get_by_label("Delete").click();
        harness.run();
        assert!(
            harness.state().gui.data_library.has_open_modal(),
            "DataLibrary Delete must open its ModalShell"
        );
        assert!(
            harness
                .get_by_label("Export to CSV")
                .accesskit_node()
                .is_disabled(),
            "Sibling SpectrumRois controls must be disabled while DataLibrary modal is open"
        );
        harness.get_by_label("No").click();
        harness.run();
        assert!(!harness.state().gui.data_library.has_open_modal());

        // Trigger Deconvolution's error ModalShell (no spectrum selected).
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Deconvolution);
        harness.run();
        harness.get_by_label("Calculate").click();
        harness.run();
        harness.run();
        assert!(
            harness.state().gui.deconvolution_window.has_open_modal(),
            "Deconvolution Calculate without spectrum must open its error ModalShell"
        );
        assert!(
            harness
                .get_by_label("Export to CSV")
                .accesskit_node()
                .is_disabled(),
            "Sibling SpectrumRois controls must be disabled while Deconvolution modal is open"
        );
        harness.get_by_label("OK").click();
        harness.run();
        assert!(!harness.state().gui.deconvolution_window.has_open_modal());
    }

    #[test]
    fn analysis_preset_inspector_collapses_to_icon_strip_and_focus_or_open_reveals_it() {
        let dir = TempDirGuard::new("analysis_collapse_inspector");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder()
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

        let dock = &harness.state().gui.workbench.active_preset().dock_state;
        assert!(
            !dock.has_collapsible_left(),
            "Analysis main Spectrum+Bottom column must not be collapsible"
        );
        assert!(
            dock.has_collapsible_right(),
            "Analysis right Inspector column must be collapsible"
        );

        let spec_before = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Spectrum)
            .copied()
            .expect("Spectrum rendered");

        // Collapse right Inspector pane via the tab strip button.
        harness.get_by_label("Collapse right panel").click();
        harness.run();
        assert!(
            harness
                .state()
                .gui
                .workbench
                .active_preset()
                .dock_state
                .collapsed_right,
            "Clicking Collapse right panel must set collapsed_right = true"
        );
        let spec_after = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Spectrum)
            .copied()
            .expect("Spectrum rendered after collapse");
        assert!(
            spec_after.width() > spec_before.width() + 100.0,
            "Collapsing Inspector must expand Spectrum width ({} -> {})",
            spec_before.width(),
            spec_after.width()
        );

        // focus_or_open(PanelId::Inspector) must automatically expand the collapsed right branch.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Inspector);
        harness.run();
        assert!(
            !harness
                .state()
                .gui
                .workbench
                .active_preset()
                .dock_state
                .collapsed_right,
            "focus_or_open(Inspector) must expand collapsed right branch"
        );
        let insp_rect = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Inspector)
            .copied()
            .unwrap_or(egui::Rect::NOTHING);
        assert!(
            insp_rect.width() > 100.0 && insp_rect.height() > 100.0,
            "Inspector must render visibly after focus_or_open, got {insp_rect:?}"
        );
    }
}
