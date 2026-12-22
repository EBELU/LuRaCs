//! Headless quantitative UI crowding & geometry auditor for `luracs-egui`.
//!
//! Uses `egui_kittest::Harness` (AccessKit widget bounding boxes) and
//! `egui::Context::run_ui` (`FullOutput::shapes` painted text galleys) to
//! quantitatively measure:
//! 1. Interactive widget overlaps (`OVERLAP`)
//! 2. Tight vertical/horizontal gaps between adjacent interactive siblings (`TIGHT_VGAP`, `TIGHT_HGAP`)
//! 3. Interactive widgets pressed against panel edges (`EDGE_INSET`)
//! 4. Clipped or elided text galleys (`TEXT_CLIPPED`, `TEXT_ELIDED`)
//!
//! Run with
//! `cargo test -p luracs-egui --test ui_crowding_audit -- --nocapture`.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use eframe::egui;
    use egui_kittest::kittest::NodeT as _;
    use egui_kittest::{Harness, Node};
    use luracs_clients::PollConfig;
    use luracs_core::logging::LogBuffer;
    use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt as _};
    use luracs_core::theme::ColorScheme;
    use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};
    use luracs_egui::app::EguiApp;
    use luracs_egui::gui::workbench::PanelId;
    use luracs_egui::gui::{
        CalibrationWindow, EfficiencyWindow, ResolutionWindow, SettingsDialog, SnipWindow,
    };

    const MIN_VGAP_PX: f32 = 3.0;
    const MIN_HGAP_PX: f32 = 4.0;
    const MIN_EDGE_INSET_PX: f32 = 3.0;
    const TEXT_CLIP_TOL_PX: f32 = 1.5;

    type SummaryEntry = (usize, f32, f32, String);
    type SummaryKey<'row> = (&'row str, &'row str, &'row str);

    #[derive(Debug, Clone)]
    struct Finding {
        actual_px: f32,
        detail: String,
        metric: &'static str,
        panel: String,
        scene: String,
        threshold_px: f32,
    }

    struct ShapeAuditCollector<'ctx> {
        bg_rects: Vec<(egui::Rect, egui::Rect)>,
        fallback_panel: &'ctx str,
        findings: &'ctx mut Vec<Finding>,
        framed_boxes: Vec<(egui::Rect, String)>,
        panel_rects: &'ctx [(PanelId, egui::Rect)],
        scene: &'ctx str,
        text_rects: Vec<egui::Rect>,
    }

    struct TempDirGuard(PathBuf);

    #[derive(Debug, Clone)]
    struct WidgetBox {
        ancestor_indices: Vec<usize>,
        idx: usize,
        label: String,
        panel: String,
        parent_rect: Option<egui::Rect>,
        rect: egui::Rect,
        role: String,
    }

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("luracs_ui_crowding_{tag}_{}", std::process::id()));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).expect("create temp audit dir");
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

    fn analyze_widgets(
        widgets: &[WidgetBox],
        panel_rects: &[(PanelId, egui::Rect)],
        scene: &str,
        findings: &mut Vec<Finding>,
    ) {
        let mut by_panel: BTreeMap<&str, Vec<&WidgetBox>> = BTreeMap::new();
        for widget in widgets {
            by_panel
                .entry(widget.panel.as_str())
                .or_default()
                .push(widget);
        }

        for (panel, list) in by_panel {
            let maybe_panel_rect = panel_rects
                .iter()
                .find(|(pid, _)| format!("{pid:?}") == panel)
                .map(|(_, rect)| *rect);
            if let Some(panel_rect) = maybe_panel_rect {
                check_panel_edge_insets(&list, panel, panel_rect, scene, findings);
            }
            check_parent_clipping_and_combo_width(&list, panel, scene, findings);
            for (idx, first) in list.iter().enumerate() {
                for second in list.get(idx.saturating_add(1)..).unwrap_or_default() {
                    check_sibling_pair_crowding(first, second, panel, scene, findings);
                }
            }
        }
    }

    fn audit_tool_windows(findings: &mut Vec<Finding>) {
        let tmp = TempDirGuard::new("tools");
        let empty: Vec<(PanelId, egui::Rect)> = Vec::new();

        // Efficiency
        {
            let app = Box::new(make_seeded_app(tmp.path()));
            let size = egui::vec2(1020.0, 680.0);
            let win = EfficiencyWindow::new(None);
            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app): &mut (EfficiencyWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        window.render_contents(
                            ui,
                            egui_app.core.spectrum_manager(),
                            egui_app.core.io_manager(),
                            true,
                        );
                    },
                    (win, app),
                );
            harness.run();
            let mut widgets = Vec::new();
            collect_widgets(
                harness.root(),
                &empty,
                "EfficiencyWindow",
                None,
                &[],
                &mut widgets,
            );
            analyze_widgets(&widgets, &empty, "Efficiency@1020x680", findings);
        }

        // Resolution
        {
            let app2 = Box::new(make_seeded_app(tmp.path()));
            let win2 = ResolutionWindow::new(None);
            let mut harness2 = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(egui::vec2(860.0, 620.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app): &mut (ResolutionWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        window.render_contents(
                            ui,
                            egui_app.core.spectrum_manager(),
                            egui_app.core.io_manager(),
                            true,
                        );
                    },
                    (win2, app2),
                );
            harness2.run();
            let mut widgets2 = Vec::new();
            collect_widgets(
                harness2.root(),
                &empty,
                "ResolutionWindow",
                None,
                &[],
                &mut widgets2,
            );
            analyze_widgets(&widgets2, &empty, "Resolution@860x620", findings);
        }

        // Calibration
        {
            let app3 = Box::new(make_seeded_app(tmp.path()));
            let win3 = CalibrationWindow::new(None);
            let mut harness3 = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(egui::vec2(900.0, 640.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app): &mut (CalibrationWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        window.render_contents(
                            ui,
                            egui_app.core.spectrum_manager(),
                            egui_app.core.io_manager(),
                            true,
                        );
                    },
                    (win3, app3),
                );
            harness3.run();
            let mut widgets3 = Vec::new();
            collect_widgets(
                harness3.root(),
                &empty,
                "CalibrationWindow",
                None,
                &[],
                &mut widgets3,
            );
            analyze_widgets(&widgets3, &empty, "Calibration@900x640", findings);
        }

        // Settings
        audit_settings_dialog_window(tmp.path(), findings);
    }

    fn audit_settings_dialog_window(dir: &Path, findings: &mut Vec<Finding>) {
        let empty: Vec<(PanelId, egui::Rect)> = Vec::new();
        let app4 = Box::new(make_seeded_app(dir));
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app4.core.settings.read_settings());
        let mut harness4 = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
            .with_size(egui::vec2(900.0, 680.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (dialog, egui_app): &mut (SettingsDialog, Box<EguiApp>)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let mut modals = Vec::new();
                    dialog.render(
                        ui,
                        &egui_app.core.settings,
                        egui_app.core.theme_manager().expect("theme manager"),
                        egui_app.core.run_manager(),
                        &mut modals,
                    );
                },
                (dlg, app4),
            );
        harness4.run();
        let mut widgets4 = Vec::new();
        collect_widgets(
            harness4.root(),
            &empty,
            "SettingsDialog",
            None,
            &[],
            &mut widgets4,
        );
        analyze_widgets(&widgets4, &empty, "Settings@900x680", findings);
    }

    fn audit_workbench_scene(
        scene_name: &str,
        size: egui::Vec2,
        preset: &str,
        focus_panel: Option<PanelId>,
        findings: &mut Vec<Finding>,
    ) {
        let tmp = TempDirGuard::new(scene_name);
        let mut app = make_seeded_app(tmp.path());
        app.gui.workbench.select_preset(preset);
        if let Some(pid) = focus_panel {
            app.gui.workbench.focus_or_open(pid);
        }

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

        let mut panel_rects: Vec<(PanelId, egui::Rect)> = harness
            .state()
            .gui
            .last_panel_rects
            .iter()
            .map(|(&pid, &rect)| (pid, rect))
            .collect();
        panel_rects.sort_by_key(|(pid, _)| format!("{pid:?}"));

        let mut widgets = Vec::new();
        collect_widgets(
            harness.root(),
            &panel_rects,
            "Shell",
            None,
            &[],
            &mut widgets,
        );
        analyze_widgets(&widgets, &panel_rects, scene_name, findings);

        // Run one raw frame on the same context to inspect painted text & frame shapes.
        let ctx = harness.ctx.clone();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw_input, |ui| {
            harness.state_mut().render_ui(ui);
        });
        collect_shape_findings(
            &output.shapes,
            &widgets,
            &panel_rects,
            scene_name,
            "Shell",
            findings,
        );
        output.textures_delta.clear();
    }

    fn check_panel_edge_insets(
        list: &[&WidgetBox],
        panel: &str,
        panel_rect: egui::Rect,
        scene: &str,
        findings: &mut Vec<Finding>,
    ) {
        for widget in list {
            let left = widget.rect.left() - panel_rect.left();
            let right = panel_rect.right() - widget.rect.right();
            let top = widget.rect.top() - panel_rect.top();
            let bottom = panel_rect.bottom() - widget.rect.bottom();
            for (side, dist) in [
                ("left", left),
                ("right", right),
                ("top", top),
                ("bottom", bottom),
            ] {
                if (-0.5..MIN_EDGE_INSET_PX).contains(&dist) {
                    findings.push(Finding {
                        scene: scene.to_owned(),
                        panel: panel.to_owned(),
                        metric: "EDGE_INSET",
                        detail: format!("{} '{}' near {side} edge", widget.role, widget.label),
                        actual_px: dist,
                        threshold_px: MIN_EDGE_INSET_PX,
                    });
                }
            }
        }
    }

    fn check_parent_clipping_and_combo_width(
        list: &[&WidgetBox],
        panel: &str,
        scene: &str,
        findings: &mut Vec<Finding>,
    ) {
        for widget in list {
            let Some(container_rect) = widget.parent_rect else {
                continue;
            };
            let over_r = widget.rect.right() - container_rect.right();
            let over_l = container_rect.left() - widget.rect.left();
            let max_over = over_r.max(over_l);
            if max_over > 2.0 {
                findings.push(Finding {
                    scene: scene.to_owned(),
                    panel: panel.to_owned(),
                    metric: "WIDGET_CLIPPED",
                    detail: format!(
                        "{} '{}' overflows parent container",
                        widget.role, widget.label
                    ),
                    actual_px: -max_over,
                    threshold_px: 0.0,
                });
            }
            if widget.role == "ComboBox"
                && container_rect.width() >= 140.0
                && widget.rect.width() < 75.0
            {
                let shares_row = list.iter().any(|other| {
                    !std::ptr::eq(*widget, *other)
                        && (widget.rect.bottom().min(other.rect.bottom())
                            - widget.rect.top().max(other.rect.top()))
                            > 4.0
                });
                if !shares_row {
                    findings.push(Finding {
                        scene: scene.to_owned(),
                        panel: panel.to_owned(),
                        metric: "UNDERFILLED_CTRL",
                        detail: format!(
                            "ComboBox '{}' only {:.0}px wide in {:.0}px container",
                            widget.label,
                            widget.rect.width(),
                            container_rect.width()
                        ),
                        actual_px: widget.rect.width(),
                        threshold_px: 75.0,
                    });
                }
            }
        }
    }

    fn check_sibling_pair_crowding(
        first: &WidgetBox,
        second: &WidgetBox,
        panel: &str,
        scene: &str,
        findings: &mut Vec<Finding>,
    ) {
        let is_spin_text_subpart = |outer: &WidgetBox, inner: &WidgetBox| {
            outer.role == "SpinButton"
                && inner.role == "TextInput"
                && inner.label == "<unlabeled>"
                && outer.rect.left() <= inner.rect.left()
                && inner.rect.right() <= outer.rect.right()
                && outer
                    .rect
                    .expand2(egui::vec2(0.0, 2.0))
                    .contains_rect(inner.rect)
        };
        if first.ancestor_indices.contains(&second.idx)
            || second.ancestor_indices.contains(&first.idx)
            || first.rect.contains_rect(second.rect)
            || second.rect.contains_rect(first.rect)
            || is_spin_text_subpart(first, second)
            || is_spin_text_subpart(second, first)
        {
            return;
        }
        let inter = first.rect.intersect(second.rect);
        let area = inter.width().max(0.0) * inter.height().max(0.0);
        if area > 1.0 {
            findings.push(Finding {
                scene: scene.to_owned(),
                panel: panel.to_owned(),
                metric: "OVERLAP",
                detail: format!("'{}' <-> '{}'", first.label, second.label),
                actual_px: -area.sqrt(),
                threshold_px: 0.0,
            });
            return;
        }

        // Vertical neighbors: horizontal overlap >= 40% of narrower widget
        let h_ov = (first.rect.right().min(second.rect.right())
            - first.rect.left().max(second.rect.left()))
        .max(0.0);
        let min_w = first.rect.width().min(second.rect.width()).max(1.0);
        if h_ov / min_w >= 0.4 {
            let vgap = (second.rect.top() - first.rect.bottom())
                .max(first.rect.top() - second.rect.bottom());
            if (0.0..MIN_VGAP_PX).contains(&vgap) {
                findings.push(Finding {
                    scene: scene.to_owned(),
                    panel: panel.to_owned(),
                    metric: "TIGHT_VGAP",
                    detail: format!("'{}' / '{}'", first.label, second.label),
                    actual_px: vgap,
                    threshold_px: MIN_VGAP_PX,
                });
            }
        }

        // Horizontal neighbors: vertical overlap >= 40% of shorter widget
        let v_ov = (first.rect.bottom().min(second.rect.bottom())
            - first.rect.top().max(second.rect.top()))
        .max(0.0);
        let min_h = first.rect.height().min(second.rect.height()).max(1.0);
        if v_ov / min_h >= 0.4 {
            let hgap = (second.rect.left() - first.rect.right())
                .max(first.rect.left() - second.rect.right());
            if (0.0..MIN_HGAP_PX).contains(&hgap) {
                findings.push(Finding {
                    scene: scene.to_owned(),
                    panel: panel.to_owned(),
                    metric: "TIGHT_HGAP",
                    detail: format!("'{}' | '{}'", first.label, second.label),
                    actual_px: hgap,
                    threshold_px: MIN_HGAP_PX,
                });
            }
        }
    }

    fn collect_shape_findings(
        shapes: &[egui::epaint::ClippedShape],
        widgets: &[WidgetBox],
        panel_rects: &[(PanelId, egui::Rect)],
        scene: &str,
        fallback_panel: &str,
        findings: &mut Vec<Finding>,
    ) {
        let mut collector = ShapeAuditCollector {
            bg_rects: Vec::new(),
            fallback_panel,
            findings,
            framed_boxes: Vec::new(),
            panel_rects,
            scene,
            text_rects: Vec::new(),
        };
        for clipped in shapes {
            visit_shape(&clipped.shape, clipped.clip_rect, &mut collector);
        }

        let ShapeAuditCollector {
            bg_rects,
            framed_boxes,
            text_rects,
            ..
        } = collector;

        for widget in widgets {
            if matches!(widget.panel.as_str(), "Spectrum" | "Shell") {
                continue;
            }
            for &(rect, clip) in &bg_rects {
                if (rect.left() - widget.rect.left()).abs() <= 3.0
                    && (rect.top() - widget.rect.top()).abs() <= 3.0
                    && (rect.width() - widget.rect.width()).abs() <= 4.0
                    && (rect.height() - widget.rect.height()).abs() <= 4.0
                {
                    let over_r = rect.right() - clip.right();
                    let over_l = clip.left() - rect.left();
                    let max_h_over = over_r.max(over_l);
                    if max_h_over > 1.5 {
                        findings.push(Finding {
                            scene: scene.to_owned(),
                            panel: widget.panel.clone(),
                            metric: "PAINT_CLIPPED",
                            detail: format!(
                                "{:?} '{}' ({:.0}x{:.0}) sliced by parent clip_rect by {:.1}px",
                                widget.role,
                                widget.label,
                                widget.rect.width(),
                                widget.rect.height(),
                                max_h_over
                            ),
                            actual_px: -max_h_over,
                            threshold_px: 0.0,
                        });
                        break;
                    }
                }
            }
        }

        for (box_rect, panel) in framed_boxes {
            if matches!(panel.as_str(), "Spectrum" | "Spectrogram" | "Map" | "Shell") {
                continue;
            }
            let has_text = text_rects
                .iter()
                .any(|text_rect| box_rect.intersects(*text_rect));
            let has_widget = widgets
                .iter()
                .any(|widget| box_rect.intersects(widget.rect));
            if !has_text && !has_widget {
                findings.push(Finding {
                    scene: scene.to_owned(),
                    panel,
                    metric: "EMPTY_FRAME",
                    detail: format!(
                        "bordered box ({:.0}x{:.0} px) has no text or widgets",
                        box_rect.width(),
                        box_rect.height()
                    ),
                    actual_px: 0.0,
                    threshold_px: 1.0,
                });
            }
        }
    }

    fn collect_widgets(
        node: Node<'_>,
        panel_rects: &[(PanelId, egui::Rect)],
        fallback_panel: &str,
        parent_container_rect: Option<egui::Rect>,
        ancestor_indices: &[usize],
        out: &mut Vec<WidgetBox>,
    ) {
        let ak = node.accesskit_node();
        let role = format!("{:?}", ak.role());
        let this_rect = ak.raw_bounds().map(|_| node.rect());
        let mut child_ancestors = ancestor_indices.to_vec();
        if is_interactive_role(&role)
            && let Some(rect) = this_rect
            && rect.width() > 1.0
            && rect.height() > 1.0
        {
            let label = ak
                .label()
                .filter(|label_text| !label_text.trim().is_empty())
                .unwrap_or_else(|| "<unlabeled>".to_owned());
            let (panel, _) = panel_for_rect(rect, panel_rects, fallback_panel);
            let idx = out.len();
            out.push(WidgetBox {
                idx,
                ancestor_indices: ancestor_indices.to_vec(),
                panel,
                role: role.clone(),
                label,
                rect,
                parent_rect: parent_container_rect,
            });
            child_ancestors.push(idx);
        }
        let next_parent = if matches!(
            role.as_str(),
            "Group" | "ScrollView" | "Pane" | "Region" | "GenericContainer"
        ) && let Some(container_rect) = this_rect
            && container_rect.width() > 20.0
            && container_rect.height() > 20.0
        {
            Some(container_rect)
        } else {
            parent_container_rect
        };
        for child in node.children() {
            collect_widgets(
                child,
                panel_rects,
                fallback_panel,
                next_parent,
                &child_ancestors,
                out,
            );
        }
    }

    fn is_interactive_role(role: &str) -> bool {
        matches!(
            role,
            "Button"
                | "CheckBox"
                | "ColorWell"
                | "TextInput"
                | "MultilineTextInput"
                | "SearchBox"
                | "ComboBox"
                | "ListBox"
                | "ListBoxOption"
                | "SpinButton"
                | "RadioButton"
                | "Slider"
                | "Switch"
        )
    }

    fn make_seeded_app(dir: &Path) -> EguiApp {
        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.to_path_buf()),
        )
        .expect("build test paths");

        let settings_val = Settings::builder()
            .paths(paths)
            .build()
            .expect("build test settings");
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
        sm.create_spectrum("Eu152_HPGe_calibration_2026.Spe", 1024, None, false)
            .expect("seed spectrum");

        let io = IoManager::from_settings(&settings.read_settings());
        let rm = RunManager::new(16, PollConfig::default()).expect("create run manager");
        let sg = SpectrogramManager::new();
        let log_buffer = Arc::new(LogBuffer::new(100));

        EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer)
    }

    fn panel_for_rect(
        rect: egui::Rect,
        panel_rects: &[(PanelId, egui::Rect)],
        fallback_panel: &str,
    ) -> (String, Option<egui::Rect>) {
        let center = rect.center();
        for &(pid, prect) in panel_rects {
            if prect.contains(center) {
                return (format!("{pid:?}"), Some(prect));
            }
        }
        (fallback_panel.to_owned(), None)
    }

    fn visit_shape(shape: &egui::Shape, clip: egui::Rect, collector: &mut ShapeAuditCollector<'_>) {
        if let egui::Shape::Vec(children) = shape {
            for child in children {
                visit_shape(child, clip, collector);
            }
        } else if let egui::Shape::Rect(rs) = shape {
            let rect = rs.rect;
            collector.bg_rects.push((rect, clip));
            if rs.stroke.width > 0.0 && rect.width() >= 160.0 && rect.height() >= 100.0 {
                let (panel, _) =
                    panel_for_rect(rect, collector.panel_rects, collector.fallback_panel);
                collector.framed_boxes.push((rect, panel));
            }
        } else if let egui::Shape::Text(ts) = shape {
            let text = ts.galley.text().trim();
            if text.is_empty() {
                return;
            }
            let rect = ts.galley.rect.translate(ts.pos.to_vec2());
            collector.text_rects.push(rect);
            let visible_rect = if rect.intersects(clip) {
                rect.intersect(clip)
            } else {
                rect
            };
            let (panel, maybe_panel_rect) = panel_for_rect(
                visible_rect,
                collector.panel_rects,
                collector.fallback_panel,
            );

            let over_r = rect.right() - clip.right();
            let over_l = clip.left() - rect.left();
            let max_h_over = over_r.max(over_l);
            let is_hscroll_table_viewport = panel == "SpectrumRois"
                && over_l <= TEXT_CLIP_TOL_PX
                && maybe_panel_rect.is_some_and(|pr| (pr.right() - clip.right()).abs() <= 16.0);
            if max_h_over > TEXT_CLIP_TOL_PX && rect.intersects(clip) && !is_hscroll_table_viewport
            {
                let short: String = text.chars().take(32).collect();
                collector.findings.push(Finding {
                    scene: collector.scene.to_owned(),
                    panel: panel.clone(),
                    metric: "TEXT_H_CLIP",
                    detail: format!("'{short}' overflows clip_rect horizontally"),
                    actual_px: -max_h_over,
                    threshold_px: 0.0,
                });
            }

            if text.contains('…') && !text.ends_with("...") && text != "…" {
                let short: String = text.chars().take(32).collect();
                collector.findings.push(Finding {
                    scene: collector.scene.to_owned(),
                    panel,
                    metric: "TEXT_ELIDED",
                    detail: format!("'{short}' truncated with ellipsis"),
                    actual_px: rect.width(),
                    threshold_px: rect.width(),
                });
            }
        }
    }

    fn write_crowding_summary(findings: &[Finding]) {
        let mut counts: BTreeMap<SummaryKey<'_>, SummaryEntry> = BTreeMap::new();
        for finding in findings {
            let key = (
                finding.scene.as_str(),
                finding.panel.as_str(),
                finding.metric,
            );
            let entry = counts.entry(key).or_insert_with(|| {
                (
                    0,
                    finding.actual_px,
                    finding.threshold_px,
                    finding.detail.clone(),
                )
            });
            entry.0 = entry.0.saturating_add(1);
            if finding.actual_px < entry.1 {
                entry.1 = finding.actual_px;
                entry.2 = finding.threshold_px;
                entry.3 = finding.detail.clone();
            }
        }

        let mut rows: Vec<_> = counts.into_iter().collect();
        rows.sort_by(|lhs, rhs| {
            rhs.1
                .0
                .cmp(&lhs.1.0)
                .then_with(|| lhs.1.1.total_cmp(&rhs.1.1))
                .then_with(|| lhs.0.cmp(&rhs.0))
        });

        let mut stdout = std::io::stdout().lock();
        drop(writeln!(
            stdout,
            "\n=== LuRaCs Quantitative UI Crowding Audit ({} total findings) ===",
            findings.len()
        ));
        drop(writeln!(
            stdout,
            "{:<30} | {:<18} | {:<13} | {:>5} | {:>9} | {:>7} | Sample worst case",
            "Scene", "Panel", "Metric", "Count", "Worst(px)", "Min(px)"
        ));
        drop(writeln!(stdout, "{}", "-".repeat(130)));
        for ((scene, panel, metric), (count, worst, thr, sample)) in &rows {
            drop(writeln!(
                stdout,
                "{scene:<30} | {panel:<18} | {metric:<13} | {count:>5} | {worst:>9.1} | {thr:>7.1} | {sample}"
            ));
        }
    }

    #[test]
    fn audit_ui_crowding_across_workbench_and_tools() {
        let mut findings = Vec::new();

        // 1. Main workbench presets & bottom tabs at 1280x800 and 1920x1080
        for (label, size) in [
            ("1280x800", egui::vec2(1280.0, 800.0)),
            ("1920x1080", egui::vec2(1920.0, 1080.0)),
        ] {
            audit_workbench_scene(
                &format!("analysis_isotopics@{label}"),
                size,
                "analysis",
                Some(PanelId::Isotopics),
                &mut findings,
            );
            audit_workbench_scene(
                &format!("analysis_rois@{label}"),
                size,
                "analysis",
                Some(PanelId::SpectrumRois),
                &mut findings,
            );
            audit_workbench_scene(
                &format!("analysis_info@{label}"),
                size,
                "analysis",
                Some(PanelId::SpectrumInfo),
                &mut findings,
            );
            audit_workbench_scene(
                &format!("survey@{label}"),
                size,
                "survey",
                None,
                &mut findings,
            );
            audit_workbench_scene(
                &format!("measure@{label}"),
                size,
                "measure",
                None,
                &mut findings,
            );
        }

        // 2. Secondary tool windows at default sizes
        audit_tool_windows(&mut findings);

        write_crowding_summary(&findings);
        assert!(
            findings.is_empty(),
            "expected 0 UI crowding/clipping findings, found {}",
            findings.len()
        );
    }

    #[test]
    fn audit_ui_crowding_snip_window() {
        let dir =
            std::env::temp_dir().join(format!("luracs_ui_crowding_snip_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let empty: Vec<(PanelId, egui::Rect)> = Vec::new();
        let mut findings = Vec::new();
        for (width, height, label) in [
            (760.0_f32, 520.0_f32, "Snip@760x520"),
            (480.0_f32, 360.0_f32, "Snip@480x360"),
        ] {
            let app_snip = make_seeded_app(&dir);
            let win_snip = SnipWindow::new(None);
            let mut harness_snip = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(egui::vec2(width, height))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (window, egui_app): &mut (SnipWindow, EguiApp)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        egui::CentralPanel::default().show(ui, |ui| {
                            let _ = window.render(ui, egui_app.core.spectrum_manager());
                        });
                    },
                    (win_snip, app_snip),
                );
            harness_snip.run();
            let mut widgets_snip = Vec::new();
            collect_widgets(
                harness_snip.root(),
                &empty,
                "SnipWindow",
                None,
                &[],
                &mut widgets_snip,
            );
            analyze_widgets(&widgets_snip, &empty, label, &mut findings);
        }
        drop(std::fs::remove_dir_all(&dir));
        assert!(
            findings.is_empty(),
            "SNIP crowding audit found {} violation(s): {findings:#?}",
            findings.len()
        );
    }
}
