//! [`craft_ui_panels::docking::DockPanels`] bridging [`PanelId`] tabs to `LuRaCs` screens and dock panels.

use std::collections::HashMap;
use std::sync::Arc;

use craft_behavior::dock::Permissions;
use craft_ui_contract::contract::{BodyCx, PlainData};
use craft_ui_panels::docking::{DockPanels, PanelSpec, PanelSpecs};
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use luracs_core::AppCore;
use luracs_core::settings::SharedSettingsExt;
use luracs_core::spectrogram::WrappedSpectrogramData;

use crate::gui::{
    CalibrationWindow, ConsoleTab, DataLibraryWindow, DeconvolutionWindow, DetectorsTab,
    EfficiencyWindow, GuiAction, IsotopicsTab, MapScreen, MeasureScreen, Modal, PeakFeaturesWindow,
    PhotofractionWindow, PlotMode, RealTimeValuesTab, ResolutionWindow, SnipWindow,
    SpectrogramRoisTab, SpectrogramScreen, SpectrumInfoTab, SpectrumRoisTab, SpectrumScreen,
    SystemLogTab,
};

use super::{InspectorContext, PanelId, SelectionContext, render_inspector};

/// Per-frame modal interaction state forwarded into [`WorkbenchTabViewer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DockModalState {
    /// `true` when a root-viewport modal or foreground overlay (Command Palette / Connections Hub) is open.
    pub root_modal_open: bool,
    /// Panel that currently owns an active in-panel `ModalShell`, if any.
    pub active_modal_panel: Option<PanelId>,
}

/// [`PanelSpecs`] model supplying panel titles, vector icons, `host_body` flags, and lock permissions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PlainData)]
pub struct WorkbenchPanelSpecs {
    /// `true` when the active workspace preset is locked (SI Mode).
    pub locked: bool,
}

impl PanelSpecs<PanelId> for WorkbenchPanelSpecs {
    fn spec(&self, panel: &PanelId) -> PanelSpec {
        let mut spec = PanelSpec::new(panel.title());
        spec.icon = Some(panel.icon().spec());
        spec.host_body = true;
        spec
    }

    fn permissions(&self, _panel: &PanelId) -> Permissions {
        if self.locked {
            Permissions::PROTECTED
        } else {
            Permissions::ALL
        }
    }
}

/// [`DockPanels`] rendering all `LuRaCs` workbench panels.
pub struct WorkbenchTabViewer<'a> {
    /// Core managers, settings, theme registry, and log buffer.
    pub core: &'a AppCore,
    /// Shared `wgpu` render state for retained `rsplot` plot widgets.
    pub render_state: Option<&'a RenderState>,
    /// Root-viewport modal stack shared with screens and tabs.
    pub modal_stack: &'a mut Vec<Modal>,

    /// Primary 1D spectrum screen state.
    pub spectrum_screen: &'a mut SpectrumScreen,
    /// 2D spectrogram waterfall screen state.
    pub spectrogram_screen: &'a mut SpectrogramScreen,
    /// Geospatial map screen state.
    pub map_screen: &'a mut MapScreen,
    /// Guided timed-measurement screen state.
    pub measure_screen: &'a mut MeasureScreen,

    /// Spectrum metadata summary tab state.
    pub spectrum_info_tab: &'a mut SpectrumInfoTab,
    /// Spectrum ROIs table tab state.
    pub spectrum_roi_tab: &'a mut SpectrumRoisTab,
    /// Spectrogram ROIs table tab state.
    pub spectrogram_roi_tab: &'a mut SpectrogramRoisTab,
    /// Real-time CPS and dose-rate strip-chart tab state.
    pub real_time_values_tab: &'a mut RealTimeValuesTab,
    /// Connected detectors telemetry tab state.
    pub devices_tab: &'a mut DetectorsTab,
    /// Nuclide identification and derivatives tab state.
    pub isotopics_tab: &'a mut IsotopicsTab,
    /// Interactive command console tab state.
    pub console_tab: &'a mut ConsoleTab,
    /// Application log viewer tab state.
    pub log_tab: &'a mut SystemLogTab,

    /// Dockable Data Library panel state.
    pub data_library: &'a mut DataLibraryWindow,
    /// Dockable Energy Calibration panel state.
    pub calibration_window: &'a mut CalibrationWindow,
    /// Dockable Energy Resolution panel state.
    pub resolution_window: &'a mut ResolutionWindow,
    /// Dockable Efficiency Calibration panel state.
    pub efficiency_window: &'a mut EfficiencyWindow,
    /// Dockable Spectrum Deconvolution panel state.
    pub deconvolution_window: &'a mut DeconvolutionWindow,
    /// Dockable Peak Features panel state.
    pub peak_features_window: &'a mut PeakFeaturesWindow,
    /// Dockable SNIP continuum estimation panel state.
    pub snip_window: &'a mut SnipWindow,
    /// Dockable Photofraction / ROI-peak normalization panel state.
    pub photofraction_window: &'a mut PhotofractionWindow,

    /// Latest immutable spectrogram payloads keyed by logger name.
    pub spectrogram_data: &'a HashMap<String, Arc<WrappedSpectrogramData>>,
    /// Whether the Real-Time Values chart displays running mean lines.
    pub view_realtime_avg_line: bool,
    /// Whether the Spectrogram ROIs table uses compact row layout.
    pub view_spectrogram_rois_compact: bool,

    /// `true` when the active workspace preset is locked (disables tab closing).
    pub locked: bool,
    /// Per-frame modal blocking state gating sibling panels.
    pub modals: DockModalState,
    /// Current selection context rendered by [`PanelId::Inspector`].
    pub selection: &'a SelectionContext,
    /// Actions emitted by [`PanelId::Inspector`] during this frame.
    pub inspector_actions: Vec<GuiAction>,
    /// Panels whose in-body footer `Close` button was clicked this frame.
    pub close_requested_panels: Vec<PanelId>,
    /// Recorded rendered screen rects per [`PanelId`] for layout diagnostics and tests.
    pub panel_rects: &'a mut HashMap<PanelId, egui::Rect>,
}

impl DockModalState {
    /// Returns `true` if either a root modal/overlay or an in-panel modal is open.
    #[must_use]
    pub const fn any_open(self) -> bool {
        self.root_modal_open || self.active_modal_panel.is_some()
    }

    /// Returns `true` if `panel` must be disabled because a root modal or another panel's modal is open.
    #[must_use]
    pub fn is_panel_blocked(self, panel: PanelId) -> bool {
        // INVARIANT: The panel that owns `active_modal_panel` stays enabled so
        // its own `ModalShell` remains interactive, while all sibling panels are disabled.
        self.root_modal_open
            || self
                .active_modal_panel
                .is_some_and(|active| active != panel)
    }
}

impl DockPanels<PanelId> for WorkbenchTabViewer<'_> {
    fn body(&mut self, tab: &PanelId, ui: &mut egui::Ui, _cx: &mut BodyCx<'_>) {
        self.panel_rects.insert(*tab, ui.max_rect());

        let enabled = !self.modals.is_panel_blocked(*tab);
        // INVARIANT: `spec.host_body = true` gives raw `egui` bodies zero inner padding; apply a
        // compact, density-aware inset for non-map panels so toolbars and headers never touch
        // dock dividers without leaving an airy dead band above table headers.
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let pad_x = tokens.size.pad_sm.round().clamp(0.0, 127.0) as i8;
        let pad_y = (tokens.size.pad_sm * 0.5).round().clamp(1.0, 127.0) as i8;
        let margin = match *tab {
            PanelId::Map | PanelId::Console => egui::Margin::ZERO,
            PanelId::SpectrumInfo
            | PanelId::Detectors
            | PanelId::SpectrumRois
            | PanelId::SpectrogramRois => egui::Margin {
                left: pad_x.min(4),
                right: pad_x.min(4),
                top: 0,
                bottom: pad_y.min(2),
            },
            _ => egui::Margin::symmetric(pad_x, pad_y),
        };
        egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
            self.render_panel_body(tab, ui, enabled);
        });
    }
}

impl WorkbenchTabViewer<'_> {
    fn render_panel_body(&mut self, tab: &PanelId, ui: &mut egui::Ui, enabled: bool) {
        match *tab {
            PanelId::Spectrum => {
                ui.add_enabled_ui(enabled, |ui| {
                    let settings_guard = self.core.settings.read_settings();
                    self.spectrum_screen.render(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.roi_manager(),
                        &settings_guard,
                        self.render_state,
                    );
                });
            }
            PanelId::Spectrogram => {
                ui.add_enabled_ui(enabled, |ui| {
                    let devices = self.core.run_manager().list_devices();
                    let settings_guard = self.core.settings.read_settings();
                    self.spectrogram_screen.render(
                        ui,
                        self.core.spectrogram_manager(),
                        self.spectrogram_data,
                        &settings_guard,
                        &devices,
                    );
                });
            }
            PanelId::Map => {
                ui.add_enabled_ui(enabled, |ui| {
                    self.map_screen
                        .render(ui, &self.core.settings, self.modal_stack);
                });
            }
            PanelId::Measure => {
                ui.add_enabled_ui(enabled, |ui| {
                    self.measure_screen
                        .render(ui, &self.core.settings, self.modal_stack);
                });
            }
            PanelId::Isotopics => {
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
                ui.add_enabled_ui(enabled, |ui| {
                    self.isotopics_tab.render_derivatives(ui);
                });
            }
            PanelId::SpectrumRois => {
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
                ui.add_enabled_ui(enabled, |ui| {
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
                ui.add_enabled_ui(enabled, |ui| {
                    self.spectrum_info_tab.render(
                        ui,
                        self.core.spectrum_manager(),
                        self.core.run_manager(),
                    );
                });
            }
            PanelId::RealTimeValues => {
                ui.add_enabled_ui(enabled, |ui| {
                    let settings_guard = self.core.settings.read_settings();
                    self.real_time_values_tab.render(
                        ui,
                        self.view_realtime_avg_line,
                        &settings_guard,
                    );
                });
            }
            PanelId::Detectors => {
                ui.add_enabled_ui(enabled, |ui| {
                    self.devices_tab.render(ui, self.core.run_manager());
                });
            }
            PanelId::Console => {
                ui.add_enabled_ui(enabled, |ui| {
                    self.console_tab.render(ui, self.core);
                });
            }
            PanelId::SystemLog => {
                ui.add_enabled_ui(enabled, |ui| {
                    self.log_tab.render(ui, &self.core.log_buffer);
                });
            }
            PanelId::DataLibrary => {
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
                ui.add_enabled_ui(enabled, |ui| {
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
                ui.add_enabled_ui(enabled, |ui| {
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
            PanelId::Snip => {
                let mut close_req = false;
                ui.add_enabled_ui(enabled, |ui| {
                    close_req = self.snip_window.render(ui, self.core.spectrum_manager());
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::Snip);
                }
            }
            PanelId::Photofraction => {
                let mut close_req = false;
                ui.add_enabled_ui(enabled, |ui| {
                    let plot_state = match self.spectrum_screen.mode {
                        PlotMode::Combined => &mut self.spectrum_screen.combined,
                        PlotMode::Tabbed => self
                            .spectrum_screen
                            .current_tab
                            .as_deref()
                            .and_then(|name| self.spectrum_screen.tabs.get_mut(name))
                            .unwrap_or(&mut self.spectrum_screen.combined),
                    };
                    close_req = self.photofraction_window.render(
                        ui,
                        plot_state,
                        self.core.spectrum_manager(),
                        self.core.roi_manager(),
                    );
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::Photofraction);
                }
            }
            PanelId::Efficiency => {
                let mut close_req = false;
                ui.add_enabled_ui(enabled, |ui| {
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
                ui.add_enabled_ui(enabled, |ui| {
                    close_req = self.peak_features_window.render_contents_with(
                        ui,
                        !self.locked,
                        |label, line_enabled, val, color| {
                            self.spectrum_screen
                                .set_feature_line(label, line_enabled, val, color);
                        },
                    );
                });
                if close_req {
                    self.close_requested_panels.push(PanelId::PeakFeatures);
                }
            }
            PanelId::Inspector => {
                ui.add_enabled_ui(enabled, |ui| {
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

impl std::fmt::Debug for WorkbenchTabViewer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkbenchTabViewer")
            .field("locked", &self.locked)
            .field("modals", &self.modals)
            .finish_non_exhaustive()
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

    #[test]
    fn analysis_preset_inspector_closes_and_focus_or_open_reveals_it() {
        let dir = TempDirGuard::new("analysis_collapse_inspector");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .with_context_setup(crate::app::install_craft_runtime)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        let spec_before = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Spectrum)
            .copied()
            .expect("Spectrum rendered");
        let insp_before = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Inspector)
            .copied()
            .expect("Inspector rendered");
        assert!(
            (insp_before.top() - spec_before.top()).abs() <= 2.0,
            "Inspector body top ({}) must align with Spectrum body top ({}) with no separate column bar above tabs",
            insp_before.top(),
            spec_before.top()
        );

        // Closing the Inspector expands Spectrum across the reclaimed width.
        assert!(
            harness
                .state_mut()
                .gui
                .workbench
                .remove_tab(PanelId::Inspector)
        );
        harness.run();
        let spec_after = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Spectrum)
            .copied()
            .expect("Spectrum rendered after closing Inspector");
        assert!(
            spec_after.width() > spec_before.width() + 100.0,
            "Closing Inspector must expand Spectrum width ({} -> {})",
            spec_before.width(),
            spec_after.width()
        );

        // focus_or_open(PanelId::Inspector) reopens and renders Inspector visibly.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Inspector);
        harness.run();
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

    #[test]
    fn analysis_preset_inspector_collapses_via_chevron_and_expands_on_focus_or_open() {
        let dir = TempDirGuard::new("analysis_collapse_chevron");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .with_context_setup(crate::app::install_craft_runtime)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        let spec_before = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Spectrum)
            .copied()
            .expect("Spectrum rendered");
        let insp_before = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Inspector)
            .copied()
            .expect("Inspector rendered");
        assert!(
            (insp_before.top() - spec_before.top()).abs() <= 2.0,
            "Inspector body top ({}) must align with Spectrum body top ({}) with no separate column bar above tabs",
            insp_before.top(),
            spec_before.top()
        );

        // Collapse the right-hand Inspector dock column via its collapse chevron button.
        harness.get_by_label("Collapse column to icons").click();
        harness.run();

        let spec_after = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Spectrum)
            .copied()
            .expect("Spectrum rendered after collapse");
        assert!(
            spec_after.width() > spec_before.width() + 100.0,
            "Collapsing Inspector column must expand Spectrum width ({} -> {})",
            spec_before.width(),
            spec_after.width()
        );

        // focus_or_open(PanelId::Inspector) must expand the collapsed dock column again.
        harness
            .state_mut()
            .gui
            .workbench
            .focus_or_open(PanelId::Inspector);
        harness.run();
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

    #[test]
    fn dock_modal_state_tracks_root_and_panel_blocking() {
        let idle = DockModalState::default();
        assert!(!idle.any_open());
        assert!(!idle.is_panel_blocked(PanelId::Spectrum));
        assert!(!idle.is_panel_blocked(PanelId::DataLibrary));

        let panel_only = DockModalState {
            root_modal_open: false,
            active_modal_panel: Some(PanelId::DataLibrary),
        };
        assert!(panel_only.any_open());
        assert!(!panel_only.is_panel_blocked(PanelId::DataLibrary));
        assert!(panel_only.is_panel_blocked(PanelId::Spectrum));
        assert!(panel_only.is_panel_blocked(PanelId::Deconvolution));

        let root_only = DockModalState {
            root_modal_open: true,
            active_modal_panel: None,
        };
        assert!(root_only.any_open());
        assert!(root_only.is_panel_blocked(PanelId::Spectrum));
        assert!(root_only.is_panel_blocked(PanelId::DataLibrary));

        let root_and_panel = DockModalState {
            root_modal_open: true,
            active_modal_panel: Some(PanelId::DataLibrary),
        };
        assert!(root_and_panel.any_open());
        assert!(root_and_panel.is_panel_blocked(PanelId::DataLibrary));
        assert!(root_and_panel.is_panel_blocked(PanelId::Spectrum));
    }

    #[test]
    fn docked_footer_close_removes_tab_and_respects_locked_preset() {
        let dir = TempDirGuard::new("footer_close_lock");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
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
    fn menu_and_action_routing_opens_promoted_panels_and_preserves_efficiency_state() {
        use crate::gui::{DataLibraryTab, GuiAction};

        let dir = TempDirGuard::new("menu_routing");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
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
        for (cmd_id, expected_panel) in [
            ("file.data_library.open", PanelId::DataLibrary),
            ("gamma.calibration.open", PanelId::Calibration),
            ("gamma.resolution.open", PanelId::Resolution),
            ("gamma.efficiency.open", PanelId::Efficiency),
            ("gamma.deconvolution.open", PanelId::Deconvolution),
            ("gamma.peak_features.open", PanelId::PeakFeatures),
            ("gamma.photofraction.open", PanelId::Photofraction),
            ("gamma.snip.open", PanelId::Snip),
        ] {
            let app = harness.state_mut();
            assert!(app.gui.execute_command_id(&ctx, &app.core, cmd_id));
            assert!(
                app.gui.workbench.is_panel_open(expected_panel),
                "{expected_panel:?} should be open after command {cmd_id}"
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

        // Re-invoking gamma.efficiency.open on an already-open tab must not re-arm needs_init.
        {
            let app = harness.state_mut();
            assert!(
                app.gui
                    .execute_command_id(&ctx, &app.core, "gamma.efficiency.open")
            );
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

            let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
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
                    harness.query_all_by_label(expected_label).next().is_some(),
                    "{panel:?} at {size_label} must render real panel UI containing {expected_label:?}"
                );
            }
        }
    }

    #[test]
    fn promoted_panel_modals_gate_sibling_panels() {
        let dir = TempDirGuard::new("promoted_modals");
        let app = make_headless_app(&dir.0);

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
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
}
