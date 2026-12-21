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
//! Run with:
//! `cargo test -p luracs-egui --test ui_crowding_audit -- --nocapture`

#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use egui_kittest::kittest::NodeT;
use egui_kittest::{Harness, Node};
use luracs_clients::PollConfig;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt};
use luracs_core::theme::ColorScheme;
use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};
use luracs_egui::app::EguiApp;
use luracs_egui::gui::workbench::PanelId;
use luracs_egui::gui::{CalibrationWindow, EfficiencyWindow, ResolutionWindow, SettingsDialog, SnipWindow};

const MIN_VGAP_PX: f32 = 3.0;
const MIN_HGAP_PX: f32 = 4.0;
const MIN_EDGE_INSET_PX: f32 = 3.0;
const TEXT_CLIP_TOL_PX: f32 = 1.5;

#[derive(Debug, Clone)]
struct WidgetBox {
    idx: usize,
    ancestor_indices: Vec<usize>,
    panel: String,
    role: String,
    label: String,
    rect: egui::Rect,
    parent_rect: Option<egui::Rect>,
}

#[derive(Debug, Clone)]
struct Finding {
    scene: String,
    panel: String,
    metric: &'static str,
    detail: String,
    actual_px: f32,
    threshold_px: f32,
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "luracs_ui_crowding_{tag}_{}",
            std::process::id()
        ));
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

fn panel_for_rect(
    rect: egui::Rect,
    panel_rects: &HashMap<PanelId, egui::Rect>,
    fallback_panel: &str,
) -> (String, Option<egui::Rect>) {
    let center = rect.center();
    for (&pid, &prect) in panel_rects {
        if prect.contains(center) {
            return (format!("{pid:?}"), Some(prect));
        }
    }
    (fallback_panel.to_owned(), None)
}

fn collect_widgets(
    node: Node<'_>,
    panel_rects: &HashMap<PanelId, egui::Rect>,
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
            .filter(|s| !s.trim().is_empty())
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
    ) && let Some(r) = this_rect
        && r.width() > 20.0
        && r.height() > 20.0
    {
        Some(r)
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

fn collect_shape_findings(
    shapes: &[egui::epaint::ClippedShape],
    widgets: &[WidgetBox],
    panel_rects: &HashMap<PanelId, egui::Rect>,
    scene: &str,
    fallback_panel: &str,
    findings: &mut Vec<Finding>,
) {
    let mut text_rects: Vec<egui::Rect> = Vec::new();
    let mut framed_boxes: Vec<(egui::Rect, String)> = Vec::new();
    let mut bg_rects: Vec<(egui::Rect, egui::Rect)> = Vec::new();
    for clipped in shapes {
        let clip = clipped.clip_rect;
        visit_shape(
            &clipped.shape,
            clip,
            panel_rects,
            scene,
            fallback_panel,
            &mut text_rects,
            &mut framed_boxes,
            &mut bg_rects,
            findings,
        );
    }

    // Check every interactive widget against any painted rect matching its outer
    // bounds: if that rect extends past its own paint clip_rect, the widget's frame
    // is being sliced off by a parent Split/UiBuilder clip_rect.
    for w in widgets {
        if matches!(w.panel.as_str(), "Spectrum" | "Shell") {
            continue;
        }
        for &(r, clip) in &bg_rects {
            if (r.left() - w.rect.left()).abs() <= 3.0
                && (r.top() - w.rect.top()).abs() <= 3.0
                && (r.width() - w.rect.width()).abs() <= 4.0
                && (r.height() - w.rect.height()).abs() <= 4.0
            {
                let over_r = r.right() - clip.right();
                let over_l = clip.left() - r.left();
                let max_h_over = over_r.max(over_l);
                if max_h_over > 1.5 {
                    findings.push(Finding {
                        scene: scene.to_owned(),
                        panel: w.panel.clone(),
                        metric: "PAINT_CLIPPED",
                        detail: format!(
                            "{:?} '{}' ({:.0}x{:.0}) sliced by parent clip_rect by {:.1}px",
                            w.role,
                            w.label,
                            w.rect.width(),
                            w.rect.height(),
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

    // Check for large bordered frames that contain zero painted text and zero interactive widgets
    // (catches blank uninitialized info panes / empty boxes).
    for (box_rect, panel) in framed_boxes {
        if matches!(panel.as_str(), "Spectrum" | "Spectrogram" | "Map" | "Shell") {
            continue;
        }
        let has_text = text_rects.iter().any(|t| box_rect.intersects(*t));
        let has_widget = widgets.iter().any(|w| box_rect.intersects(w.rect));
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

#[allow(clippy::too_many_arguments)]
fn visit_shape(
    shape: &egui::Shape,
    clip: egui::Rect,
    panel_rects: &HashMap<PanelId, egui::Rect>,
    scene: &str,
    fallback_panel: &str,
    text_rects: &mut Vec<egui::Rect>,
    framed_boxes: &mut Vec<(egui::Rect, String)>,
    bg_rects: &mut Vec<(egui::Rect, egui::Rect)>,
    findings: &mut Vec<Finding>,
) {
    match shape {
        egui::Shape::Vec(children) => {
            for child in children {
                visit_shape(
                    child,
                    clip,
                    panel_rects,
                    scene,
                    fallback_panel,
                    text_rects,
                    framed_boxes,
                    bg_rects,
                    findings,
                );
            }
        }
        egui::Shape::Rect(rs) => {
            let r = rs.rect;
            bg_rects.push((r, clip));
            if rs.stroke.width > 0.0 && r.width() >= 160.0 && r.height() >= 100.0 {
                let (panel, _) = panel_for_rect(r, panel_rects, fallback_panel);
                framed_boxes.push((r, panel));
            }
        }
        egui::Shape::Text(ts) => {
            let text = ts.galley.text().trim();
            if text.is_empty() {
                return;
            }
            let rect = ts.galley.rect.translate(ts.pos.to_vec2());
            text_rects.push(rect);
            let visible_rect = if rect.intersects(clip) {
                rect.intersect(clip)
            } else {
                rect
            };
            let (panel, maybe_panel_rect) =
                panel_for_rect(visible_rect, panel_rects, fallback_panel);

            // Check horizontal clipping against clip_rect (vertical clipping at the bottom
            // of a vertical ScrollArea is expected scrolling, not horizontal crowding;
            // likewise horizontal clipping at the outer viewport edge of a wide multi-column
            // scrollable Table such as SpectrumRois is expected horizontal table scrolling).
            let over_r = rect.right() - clip.right();
            let over_l = clip.left() - rect.left();
            let max_h_over = over_r.max(over_l);
            let is_hscroll_table_viewport = panel == "SpectrumRois"
                && over_l <= TEXT_CLIP_TOL_PX
                && maybe_panel_rect.is_some_and(|pr| (pr.right() - clip.right()).abs() <= 16.0);
            if max_h_over > TEXT_CLIP_TOL_PX && rect.intersects(clip) && !is_hscroll_table_viewport
            {
                let short: String = text.chars().take(32).collect();
                findings.push(Finding {
                    scene: scene.to_owned(),
                    panel: panel.clone(),
                    metric: "TEXT_H_CLIP",
                    detail: format!("'{short}' overflows clip_rect horizontally"),
                    actual_px: -max_h_over,
                    threshold_px: 0.0,
                });
            }

            if text.contains('…') && !text.ends_with("...") && text != "…" {
                let short: String = text.chars().take(32).collect();
                findings.push(Finding {
                    scene: scene.to_owned(),
                    panel,
                    metric: "TEXT_ELIDED",
                    detail: format!("'{short}' truncated with ellipsis"),
                    actual_px: rect.width(),
                    threshold_px: rect.width(),
                });
            }
        }
        _ => {}
    }
}

fn analyze_widgets(
    widgets: &[WidgetBox],
    panel_rects: &HashMap<PanelId, egui::Rect>,
    scene: &str,
    findings: &mut Vec<Finding>,
) {
    // Group by panel
    let mut by_panel: HashMap<&str, Vec<&WidgetBox>> = HashMap::new();
    for w in widgets {
        by_panel.entry(w.panel.as_str()).or_default().push(w);
    }

    for (panel, list) in by_panel {
        // Check edge insets against owning panel rect when known
        let maybe_panel_rect = panel_rects
            .iter()
            .find(|(pid, _)| format!("{pid:?}") == panel)
            .map(|(_, &r)| r);

        if let Some(pr) = maybe_panel_rect {
            for w in &list {
                let left = w.rect.left() - pr.left();
                let right = pr.right() - w.rect.right();
                let top = w.rect.top() - pr.top();
                let bottom = pr.bottom() - w.rect.bottom();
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
                            detail: format!("{} '{}' near {side} edge", w.role, w.label),
                            actual_px: dist,
                            threshold_px: MIN_EDGE_INSET_PX,
                        });
                    }
                }
            }
        }

        // Check internal parent container clipping (catches widgets clipped by internal Split panes)
        // and under-filled standalone ComboBoxes inside wide containers.
        for w in &list {
            if let Some(cr) = w.parent_rect {
                let over_r = w.rect.right() - cr.right();
                let over_l = cr.left() - w.rect.left();
                let max_over = over_r.max(over_l);
                if max_over > 2.0 {
                    findings.push(Finding {
                        scene: scene.to_owned(),
                        panel: panel.to_owned(),
                        metric: "WIDGET_CLIPPED",
                        detail: format!("{} '{}' overflows parent container", w.role, w.label),
                        actual_px: -max_over,
                        threshold_px: 0.0,
                    });
                }
                if w.role == "ComboBox" && cr.width() >= 140.0 && w.rect.width() < 75.0 {
                    let shares_row = list.iter().any(|other| {
                        !std::ptr::eq(*w, *other)
                            && (w.rect.bottom().min(other.rect.bottom())
                                - w.rect.top().max(other.rect.top()))
                                > 4.0
                    });
                    if !shares_row {
                        findings.push(Finding {
                            scene: scene.to_owned(),
                            panel: panel.to_owned(),
                            metric: "UNDERFILLED_CTRL",
                            detail: format!(
                                "ComboBox '{}' only {:.0}px wide in {:.0}px container",
                                w.label,
                                w.rect.width(),
                                cr.width()
                            ),
                            actual_px: w.rect.width(),
                            threshold_px: 75.0,
                        });
                    }
                }
            }
        }

        // Pairwise sibling overlap and tight gap checks
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                let a = list[i];
                let b = list[j];
                // Skip nested composite widget parts:
                // - AccessKit ancestor/descendant controls,
                // - strict geometric containment, or
                // - Craft `NumberField`'s sibling `(SpinButton, unlabeled TextInput)` AccessKit
                //   sub-part pair, where `Inter` optical baseline alignment shifts the inner
                //   `TextInput` vertically by ~0.5 px relative to the outer `SpinButton` frame.
                let is_spin_text_subpart = |outer: &WidgetBox, inner: &WidgetBox| {
                    outer.role == "SpinButton"
                        && inner.role == "TextInput"
                        && inner.label == "<unlabeled>"
                        && outer.rect.left() <= inner.rect.left()
                        && inner.rect.right() <= outer.rect.right()
                        && outer.rect.expand2(egui::vec2(0.0, 2.0)).contains_rect(inner.rect)
                };
                if a.ancestor_indices.contains(&b.idx)
                    || b.ancestor_indices.contains(&a.idx)
                    || a.rect.contains_rect(b.rect)
                    || b.rect.contains_rect(a.rect)
                    || is_spin_text_subpart(a, b)
                    || is_spin_text_subpart(b, a)
                {
                    continue;
                }
                let inter = a.rect.intersect(b.rect);
                let area = inter.width().max(0.0) * inter.height().max(0.0);
                if area > 1.0 {
                    findings.push(Finding {
                        scene: scene.to_owned(),
                        panel: panel.to_owned(),
                        metric: "OVERLAP",
                        detail: format!("'{}' <-> '{}'", a.label, b.label),
                        actual_px: -area.sqrt(),
                        threshold_px: 0.0,
                    });
                    continue;
                }

                // Vertical neighbors: horizontal overlap >= 40% of narrower widget
                let h_ov = (a.rect.right().min(b.rect.right()) - a.rect.left().max(b.rect.left()))
                    .max(0.0);
                let min_w = a.rect.width().min(b.rect.width()).max(1.0);
                if h_ov / min_w >= 0.4 {
                    let vgap = (b.rect.top() - a.rect.bottom())
                        .max(a.rect.top() - b.rect.bottom());
                    if (0.0..MIN_VGAP_PX).contains(&vgap) {
                        findings.push(Finding {
                            scene: scene.to_owned(),
                            panel: panel.to_owned(),
                            metric: "TIGHT_VGAP",
                            detail: format!("'{}' / '{}'", a.label, b.label),
                            actual_px: vgap,
                            threshold_px: MIN_VGAP_PX,
                        });
                    }
                }

                // Horizontal neighbors: vertical overlap >= 40% of shorter widget
                let v_ov = (a.rect.bottom().min(b.rect.bottom()) - a.rect.top().max(b.rect.top()))
                    .max(0.0);
                let min_h = a.rect.height().min(b.rect.height()).max(1.0);
                if v_ov / min_h >= 0.4 {
                    let hgap = (b.rect.left() - a.rect.right())
                        .max(a.rect.left() - b.rect.right());
                    if (0.0..MIN_HGAP_PX).contains(&hgap) {
                        findings.push(Finding {
                            scene: scene.to_owned(),
                            panel: panel.to_owned(),
                            metric: "TIGHT_HGAP",
                            detail: format!("'{}' | '{}'", a.label, b.label),
                            actual_px: hgap,
                            threshold_px: MIN_HGAP_PX,
                        });
                    }
                }
            }
        }
    }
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
            |ui, app: &mut EguiApp| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                app.render_ui(ui);
            },
            app,
        );
    harness.run();

    let panel_rects = harness.state().gui.last_panel_rects.clone();
    let mut widgets = Vec::new();
    collect_widgets(harness.root(), &panel_rects, "Shell", None, &[], &mut widgets);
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

    // 2. Secondary tool windows at default sizes (boxed to avoid stacking four debug EguiApps)
    {
        let tmp = TempDirGuard::new("tools");
        let empty = HashMap::new();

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
                    |ui, (w, a): &mut (EfficiencyWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        w.render_contents(
                            ui,
                            a.core.spectrum_manager(),
                            a.core.io_manager(),
                            true,
                        );
                    },
                    (win, app),
                );
            harness.run();
            let mut widgets = Vec::new();
            collect_widgets(harness.root(), &empty, "EfficiencyWindow", None, &[], &mut widgets);
            analyze_widgets(&widgets, &empty, "Efficiency@1020x680", &mut findings);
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
                    |ui, (w, a): &mut (ResolutionWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        w.render_contents(ui, a.core.spectrum_manager(), a.core.io_manager(), true);
                    },
                    (win2, app2),
                );
            harness2.run();
            let mut widgets2 = Vec::new();
            collect_widgets(harness2.root(), &empty, "ResolutionWindow", None, &[], &mut widgets2);
            analyze_widgets(&widgets2, &empty, "Resolution@860x620", &mut findings);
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
                    |ui, (w, a): &mut (CalibrationWindow, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        w.render_contents(ui, a.core.spectrum_manager(), a.core.io_manager(), true);
                    },
                    (win3, app3),
                );
            harness3.run();
            let mut widgets3 = Vec::new();
            collect_widgets(harness3.root(), &empty, "CalibrationWindow", None, &[], &mut widgets3);
            analyze_widgets(&widgets3, &empty, "Calibration@900x640", &mut findings);
        }

        // Settings
        {
            let app4 = Box::new(make_seeded_app(tmp.path()));
            let mut dlg = SettingsDialog::new();
            dlg.open_with(&app4.core.settings.read_settings());
            let mut harness4 = Harness::builder()
                .with_context_setup(luracs_egui::app::install_craft_runtime)
                .with_size(egui::vec2(900.0, 680.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (d, a): &mut (SettingsDialog, Box<EguiApp>)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        let mut modals = Vec::new();
                        d.render(
                            ui,
                            &a.core.settings,
                            a.core.theme_manager().expect("theme manager"),
                            a.core.run_manager(),
                            &mut modals,
                        );
                    },
                    (dlg, app4),
                );
            harness4.run();
            let mut widgets4 = Vec::new();
            collect_widgets(harness4.root(), &empty, "SettingsDialog", None, &[], &mut widgets4);
            analyze_widgets(&widgets4, &empty, "Settings@900x680", &mut findings);
        }
    }

    // Aggregate summary by (scene, panel, metric)
    type SummaryKey<'a> = (&'a str, &'a str, &'a str);
    type SummaryEntry = (usize, f32, f32, String);
    let mut counts: HashMap<SummaryKey<'_>, SummaryEntry> = HashMap::new();
    for f in &findings {
        let key = (f.scene.as_str(), f.panel.as_str(), f.metric);
        let entry = counts
            .entry(key)
            .or_insert_with(|| (0, f.actual_px, f.threshold_px, f.detail.clone()));
        entry.0 += 1;
        if f.actual_px < entry.1 {
            entry.1 = f.actual_px;
            entry.2 = f.threshold_px;
            entry.3 = f.detail.clone();
        }
    }

    let mut rows: Vec<_> = counts.into_iter().collect();
    rows.sort_by(|a, b| {
        b.1.0
            .cmp(&a.1.0)
            .then_with(|| a.1.1.total_cmp(&b.1.1))
            .then_with(|| a.0.cmp(&b.0))
    });

    println!(
        "\n=== LuRaCs Quantitative UI Crowding Audit ({} total findings) ===",
        findings.len()
    );
    println!(
        "{:<30} | {:<18} | {:<13} | {:>5} | {:>9} | {:>7} | Sample worst case",
        "Scene", "Panel", "Metric", "Count", "Worst(px)", "Min(px)"
    );
    println!("{}", "-".repeat(130));
    for ((scene, panel, metric), (count, worst, thr, sample)) in &rows {
        println!(
            "{scene:<30} | {panel:<18} | {metric:<13} | {count:>5} | {worst:>9.1} | {thr:>7.1} | {sample}"
        );
    }
    assert!(
        findings.is_empty(),
        "expected 0 UI crowding/clipping findings, found {}",
        findings.len()
    );
}

#[test]
fn audit_ui_crowding_snip_window() {
    let dir = std::env::temp_dir().join(format!("luracs_ui_crowding_snip_{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let empty = HashMap::new();
    let mut findings = Vec::new();
    for (w, h, label) in [(760.0, 520.0, "Snip@760x520"), (480.0, 360.0, "Snip@480x360")] {
        let app_snip = make_seeded_app(&dir);
        let win_snip = SnipWindow::new(None);
        let mut harness_snip = Harness::builder()
            .with_context_setup(luracs_egui::app::install_craft_runtime)
            .with_size(egui::vec2(w, h))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (win, a): &mut (SnipWindow, EguiApp)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = win.render(ui, a.core.spectrum_manager());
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
