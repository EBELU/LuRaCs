use std::collections::HashMap;

use eframe::egui::{self, Color32, Rect, Stroke};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use iridium::{EmissionKind, NuclideId};
use luracs_core::{NuclideLibrary, RoiManager};
use luracs_domain::{
    Edge, Emission, NuclideView, Roi, RoiEditDraft, RoiEvent, RoiInteraction, RoiViewState,
};
use luracs_numerics::{BkgType, FitType};

use super::edit_modal::{
    best_emission_for_roi, format_emission_label, nuclide_matches_filter,
    sorted_emissions_for_nuclide,
};
use super::interaction::{apply_drag, hit_test_rois};
use super::overlay::{place_roi_label_rect, roi_label_text, truncate_label_to_width};
use super::{MIN_ROI_WIDTH, RoiAxisMap, RoiOverlayInput, draw_rois};
use crate::theme_egui::ToEguiColor as _;
use crate::widgets::plot_bounds::{f64_to_f32, usize_to_f32};

struct ModalHarnessState {
    commands: Vec<luracs_core::AppCommand>,
    events: Vec<RoiEvent>,
    lib: NuclideLibrary,
    mgr: RoiManager,
    view: RoiViewState,
}

fn apply_test_drag(mgr: &mut RoiManager, view: &RoiViewState, x_coord: f64) {
    let mut cmds = Vec::new();
    apply_drag(mgr, view, x_coord, &mut cmds);
    for cmd in cmds {
        if let luracs_core::AppCommand::SetRoiBoundRaw { tag, bounds, .. } = cmd {
            mgr.set_roi_bound_raw(&tag, bounds);
        }
    }
}

fn assert_dragging_edge_and_locked_ro_blocking(
    ctx: &egui::Context,
    screen: Option<Rect>,
    mgr: &mut RoiManager,
    view: &mut RoiViewState,
    tag1: &str,
    hl_stroke: Stroke,
) {
    let (_, out_other) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(350.0_f32, 150.0_f32))],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert_eq!(
        out_other.platform_output.cursor_icon,
        egui::CursorIcon::Default
    );

    drop(run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![
                egui::Event::PointerMoved(egui::pos2(98.0_f32, 150.0_f32)),
                egui::Event::PointerButton {
                    pos: egui::pos2(98.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    ));
    let (_, out_drag) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(105.0_f32, 150.0_f32))],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert!(matches!(
        view.interaction,
        RoiInteraction::DraggingEdge { .. }
    ));
    assert_eq!(
        out_drag.platform_output.cursor_icon,
        egui::CursorIcon::ResizeHorizontal
    );
    assert!(has_line_stroke(&out_drag.shapes, hl_stroke));
    assert!(
        !collect_shape_texts(&out_drag.shapes)
            .iter()
            .any(|txt| txt.contains("Nuclide:"))
    );

    let bound_before = mgr.get_roi(tag1).unwrap().roi_bound;
    let (ev_ro, _) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(130.0_f32, 150.0_f32))],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        false,
    );
    assert!(ev_ro.is_empty());
    assert_eq!(mgr.get_roi(tag1).unwrap().roi_bound, bound_before);

    let (ev_rel, _) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerButton {
                pos: egui::pos2(110.0_f32, 150.0_f32),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert!(matches!(ev_rel.as_slice(), [RoiEvent::SettingsUpdated(tag)] if tag == tag1));
    assert!(!view.interaction.is_active());
}

fn assert_dragging_region_and_locked_edges(
    ctx: &egui::Context,
    screen: Option<Rect>,
    mgr: &mut RoiManager,
    view: &mut RoiViewState,
    hl_stroke: Stroke,
) {
    drop(run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![
                egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32)),
                egui::Event::PointerButton {
                    pos: egui::pos2(150.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    ));
    drop(run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(165.0_f32, 150.0_f32))],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    ));
    assert!(matches!(
        view.interaction,
        RoiInteraction::DraggingRegion { .. }
    ));
    let (_, out_grab) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(170.0_f32, 150.0_f32))],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert_eq!(
        out_grab.platform_output.cursor_icon,
        egui::CursorIcon::Grabbing
    );
    drop(run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerButton {
                pos: egui::pos2(165.0_f32, 150.0_f32),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    ));

    let mut locked_spec = luracs_core::NewRoi::new(240.0_f64, 280.0_f64);
    locked_spec.owner_spectrum = Some("s1".to_owned());
    locked_spec.movable = false;
    let _locked_tag = mgr.add_roi(locked_spec);
    for edge_x in [240.0_f32, 280.0_f32] {
        let (_, out_locked) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(edge_x, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert!(!has_line_stroke(&out_locked.shapes, hl_stroke));
    }
}

fn assert_fast_edge_drag(screen: Option<Rect>) {
    let mut mgr_fast = RoiManager::default();
    let tag_fast = mgr_fast.add_roi(luracs_core::NewRoi::new(100.0_f64, 200.0_f64));
    let ctx_fast = egui::Context::default();
    let mut view_fast = RoiViewState::default();
    drop(run_draw_frame(
        &ctx_fast,
        egui::RawInput {
            screen_rect: screen,
            ..Default::default()
        },
        &mut mgr_fast,
        None,
        &mut view_fast,
        true,
    ));
    drop(run_draw_frame(
        &ctx_fast,
        egui::RawInput {
            screen_rect: screen,
            events: vec![
                egui::Event::PointerMoved(egui::pos2(99.0_f32, 150.0_f32)),
                egui::Event::PointerButton {
                    pos: egui::pos2(99.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        },
        &mut mgr_fast,
        None,
        &mut view_fast,
        true,
    ));
    drop(run_draw_frame(
        &ctx_fast,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(80.0_f32, 150.0_f32))],
            ..Default::default()
        },
        &mut mgr_fast,
        None,
        &mut view_fast,
        true,
    ));
    assert!(matches!(
        view_fast.interaction,
        RoiInteraction::DraggingEdge {
            edge: Edge::Lower,
            ..
        }
    ));
    assert_eq!(
        mgr_fast.get_roi(&tag_fast).unwrap().roi_bound,
        (80.0_f64, 200.0_f64)
    );
}

fn assert_hover_edge_and_tooltip(
    ctx: &egui::Context,
    screen: Option<Rect>,
    mgr: &mut RoiManager,
    view: &mut RoiViewState,
    group_color: Color32,
    hl_stroke: Stroke,
) {
    let (ev_hover, out_hover) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            time: Some(1.0_f64),
            events: vec![egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32))],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert!(ev_hover.is_empty());
    assert_eq!(
        out_hover.platform_output.cursor_icon,
        egui::CursorIcon::Grab
    );
    assert!(has_rect_fill(&out_hover.shapes, group_color));
    assert!(!has_line_stroke(&out_hover.shapes, hl_stroke));

    let (_, out_tt) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            time: Some(2.0_f64),
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    let texts = collect_shape_texts(&out_tt.shapes);
    assert!(
        texts.iter().any(|txt| txt.contains("Nuclide:")),
        "texts={texts:?}"
    );

    let (_, out_lo) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(100.0_f32, 150.0_f32))],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert_eq!(
        out_lo.platform_output.cursor_icon,
        egui::CursorIcon::ResizeHorizontal
    );
    assert!(has_line_stroke(&out_lo.shapes, hl_stroke));

    let (_, out_hi) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(200.0_f32, 150.0_f32))],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert!(has_line_stroke(&out_hi.shapes, hl_stroke));
}

fn assert_modal_non_movable_and_escape(
    harness: &mut Harness<'_, ModalHarnessState>,
    tag: &str,
    original_roi: &Roi,
) {
    let before_rect = harness
        .get_by_role_and_label(egui::accesskit::Role::Heading, "Edit ROI")
        .rect();
    let start = before_rect.center();
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(start));
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    let drag_to = egui::pos2(start.x + 80.0_f32, start.y + 60.0_f32);
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(drag_to));
    harness.step();
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: drag_to,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    let after_rect = harness
        .get_by_role_and_label(egui::accesskit::Role::Heading, "Edit ROI")
        .rect();
    assert!(
        (after_rect.min.x - before_rect.min.x).hypot(after_rect.min.y - before_rect.min.y)
            < 1.0_f32,
        "Edit ROI modal must be non-movable: before={before_rect:?}, after={after_rect:?}"
    );

    if let Some(draft) = harness.state_mut().view.edit_draft.as_mut() {
        draft.alias = "MutatedAlias".into();
        draft.roi_bound = (120.0_f64, 220.0_f64);
    }
    harness.get_by_label("Movable").click();
    harness.step();
    assert_eq!(
        harness
            .state()
            .view
            .edit_draft
            .as_ref()
            .map(|draft| draft.movable),
        Some(false),
        "clicking Movable must stage the toggled value directly on RoiEditDraft"
    );
    harness.key_press(egui::Key::Escape);
    harness.step();

    assert!(
        harness.state().view.edit_draft.is_none(),
        "Escape should close Edit ROI modal"
    );
    assert!(
        harness.state().commands.is_empty(),
        "Escape must not emit mutating commands: {:?}",
        harness.state().commands
    );
    assert!(
        harness.state().events.is_empty(),
        "Escape must not emit ROI events: {:?}",
        harness.state().events
    );
    assert_eq!(
        harness.state().mgr.get_roi(tag).unwrap().alias,
        "OriginalAlias"
    );
    assert_eq!(
        harness.state().mgr.get_roi(tag).unwrap().roi_bound,
        (100.0_f64, 200.0_f64)
    );
    assert_eq!(
        harness.state().mgr.get_roi(tag).unwrap().movable,
        original_roi.movable
    );
}

fn assert_selection_and_deselection(
    ctx: &egui::Context,
    screen: Option<Rect>,
    mgr: &mut RoiManager,
    view: &mut RoiViewState,
    tag1: &str,
    group_color: Color32,
) {
    drop(run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![
                egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32)),
                egui::Event::PointerButton {
                    pos: egui::pos2(150.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    ));
    let (ev_sel, _) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerButton {
                pos: egui::pos2(150.0_f32, 150.0_f32),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert!(matches!(ev_sel.as_slice(), [RoiEvent::Selected(tag)] if tag == tag1));
    assert_eq!(mgr.selected_roi(), Some(tag1));
    let (_, out_selected) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert!(!has_rect_fill(&out_selected.shapes, group_color));

    drop(run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![
                egui::Event::PointerMoved(egui::pos2(50.0_f32, 150.0_f32)),
                egui::Event::PointerButton {
                    pos: egui::pos2(50.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    ));
    let (ev_desel, _) = run_draw_frame(
        ctx,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerButton {
                pos: egui::pos2(50.0_f32, 150.0_f32),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        },
        mgr,
        Some("s1"),
        view,
        true,
    );
    assert!(matches!(ev_desel.as_slice(), [RoiEvent::Deselected]));
    assert!(mgr.selected_roi().is_none());
}

fn assert_shift_create_preview_and_emit(screen: Option<Rect>) {
    let mut mgr_shift = RoiManager::default();
    let ctx_shift = egui::Context::default();
    let mut view_shift = RoiViewState::default();
    drop(run_draw_frame(
        &ctx_shift,
        egui::RawInput {
            screen_rect: screen,
            ..Default::default()
        },
        &mut mgr_shift,
        None,
        &mut view_shift,
        true,
    ));
    drop(run_draw_frame(
        &ctx_shift,
        egui::RawInput {
            screen_rect: screen,
            events: vec![
                egui::Event::PointerMoved(egui::pos2(120.0_f32, 150.0_f32)),
                egui::Event::PointerButton {
                    pos: egui::pos2(120.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        },
        &mut mgr_shift,
        None,
        &mut view_shift,
        true,
    ));
    view_shift.interaction = RoiInteraction::Creating {
        start_x: 120.0_f64,
        current_x: 150.0_f64,
    };
    let (_, out_creating) = run_draw_frame(
        &ctx_shift,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerMoved(egui::pos2(180.0_f32, 150.0_f32))],
            ..Default::default()
        },
        &mut mgr_shift,
        None,
        &mut view_shift,
        true,
    );
    assert_eq!(
        out_creating.platform_output.cursor_icon,
        egui::CursorIcon::Crosshair
    );
    let (ev_shift, _) = run_draw_frame(
        &ctx_shift,
        egui::RawInput {
            screen_rect: screen,
            events: vec![egui::Event::PointerButton {
                pos: egui::pos2(180.0_f32, 150.0_f32),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        },
        &mut mgr_shift,
        None,
        &mut view_shift,
        true,
    );
    assert!(matches!(
        ev_shift.as_slice(),
        [RoiEvent::CreateRequested { lo, hi }]
            if (*lo - 120.0_f64).abs() < 1e-6_f64 && (*hi - 180.0_f64).abs() < 1e-6_f64
    ));
}

fn collect_shape_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    fn visit(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text_shape) => out.push(text_shape.galley.text().to_owned()),
            egui::Shape::Vec(items) => {
                for item in items {
                    visit(item, out);
                }
            }
            egui::Shape::Noop
            | egui::Shape::Circle(_)
            | egui::Shape::LineSegment { .. }
            | egui::Shape::Path(_)
            | egui::Shape::Rect(_)
            | egui::Shape::Mesh(_)
            | egui::Shape::QuadraticBezier(_)
            | egui::Shape::CubicBezier(_)
            | egui::Shape::Ellipse(_)
            | egui::Shape::PaintChunk(_)
            | egui::Shape::Band(_)
            | egui::Shape::Clear(_)
            | egui::Shape::Callback(_) => {}
        }
    }
    let mut texts = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, &mut texts);
    }
    texts
}

fn count_line_strokes(shapes: &[egui::epaint::ClippedShape], stroke: Stroke) -> usize {
    shapes
        .iter()
        .filter(
            |clipped| matches!(&clipped.shape, egui::Shape::LineSegment { stroke: seg_stroke, .. } if *seg_stroke == stroke),
        )
        .count()
}

#[test]
fn draw_rois_active_edge_and_locked_roi() {
    let screen = Some(Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(500.0_f32, 300.0_f32),
    ));

    // 1. Locked ROI (movable = false): hovering lower or upper edge must NOT highlight
    let mut mgr_locked = RoiManager::default();
    let mut spec_locked = luracs_core::NewRoi::new(50.0_f64, 150.0_f64);
    spec_locked.movable = false;
    mgr_locked.add_roi(spec_locked);
    let mut view_locked = RoiViewState::default();
    let ctx_locked = egui::Context::default();
    let hl_stroke = Stroke::new(
        2.5_f32,
        crate::theme_egui::tokens_from_ctx(&ctx_locked)
            .colors
            .accent
            .accent,
    );
    drop(run_draw_frame(
        &ctx_locked,
        egui::RawInput {
            screen_rect: screen,
            ..Default::default()
        },
        &mut mgr_locked,
        None,
        &mut view_locked,
        true,
    ));
    for edge_x in [50.0_f32, 150.0_f32] {
        let (_, out) = run_draw_frame(
            &ctx_locked,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(edge_x, 150.0_f32))],
                ..Default::default()
            },
            &mut mgr_locked,
            None,
            &mut view_locked,
            true,
        );
        assert_eq!(count_line_strokes(&out.shapes, hl_stroke), 0_usize);
    }

    // 2. Active DraggingEdge while pointer is inside interior (no hovered_edge)
    let mut mgr = RoiManager::default();
    let tag = mgr.add_roi(luracs_core::NewRoi::new(100.0_f64, 200.0_f64));
    let ctx = egui::Context::default();
    let mut view = RoiViewState::default();
    drop(run_draw_frame(
        &ctx,
        egui::RawInput {
            screen_rect: screen,
            ..Default::default()
        },
        &mut mgr,
        None,
        &mut view,
        true,
    ));

    for edge in [Edge::Lower, Edge::Upper] {
        view.interaction = RoiInteraction::DraggingEdge {
            tag: tag.clone(),
            edge,
        };
        let (_, out) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32))],
                ..Default::default()
            },
            &mut mgr,
            None,
            &mut view,
            true,
        );
        assert_eq!(
            out.platform_output.cursor_icon,
            egui::CursorIcon::ResizeHorizontal
        );
        assert_eq!(count_line_strokes(&out.shapes, hl_stroke), 1_usize);
    }

    assert_fast_edge_drag(screen);
    assert_shift_create_preview_and_emit(screen);
}

#[test]
fn draw_rois_headless_egui() {
    let mut mgr = RoiManager::default();
    let mut spec1 = luracs_core::NewRoi::new(100.0_f64, 200.0_f64);
    spec1.owner_spectrum = Some("s1".to_owned());
    spec1.emission = Some(Emission::annihilation());
    let tag1 = mgr.add_roi(spec1);

    // Second ROI on another spectrum ("s2") to verify owned_spectrum filtering
    let mut spec2 = luracs_core::NewRoi::new(300.0_f64, 400.0_f64);
    spec2.owner_spectrum = Some("s2".to_owned());
    let _tag2 = mgr.add_roi(spec2);

    drop(mgr.calculate_roi_groups());
    let group_color = mgr.get_roi_color(&tag1).to_egui();
    assert_ne!(group_color, Color32::TRANSPARENT);

    let mut view = RoiViewState::default();
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|style| style.interaction.tooltip_delay = 0.0_f32);
    let screen = Some(Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(500.0_f32, 300.0_f32),
    ));

    // Warm-up frame so egui registers `plot_area` for hover/click hit-testing
    drop(run_draw_frame(
        &ctx,
        egui::RawInput {
            screen_rect: screen,
            time: Some(0.0_f64),
            events: vec![egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32))],
            ..Default::default()
        },
        &mut mgr,
        Some("s1"),
        &mut view,
        true,
    ));

    let hl_stroke = Stroke::new(
        2.5_f32,
        crate::theme_egui::tokens_from_ctx(&ctx)
            .colors
            .accent
            .accent,
    );
    assert_hover_edge_and_tooltip(&ctx, screen, &mut mgr, &mut view, group_color, hl_stroke);
    assert_selection_and_deselection(&ctx, screen, &mut mgr, &mut view, &tag1, group_color);
    assert_dragging_edge_and_locked_ro_blocking(
        &ctx, screen, &mut mgr, &mut view, &tag1, hl_stroke,
    );
    assert_dragging_region_and_locked_edges(&ctx, screen, &mut mgr, &mut view, hl_stroke);
}

#[test]
fn edit_roi_modal_escape_cancels_without_mutating() {
    let mut mgr = RoiManager::default();
    let mut spec = luracs_core::NewRoi::new(100.0_f64, 200.0_f64);
    spec.alias = Some("OriginalAlias".into());
    let tag = mgr.add_roi(spec);
    let original_roi = mgr.get_roi(&tag).unwrap().clone();

    let view = RoiViewState {
        interaction: RoiInteraction::Editing { tag: tag.clone() },
        edit_draft: Some(RoiEditDraft::from_roi(&original_roi)),
        ..Default::default()
    };

    let mut harness = Harness::builder()
        .with_context_setup(crate::install_craft_runtime)
        .with_size(egui::vec2(800.0_f32, 600.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut ModalHarnessState| {
                let plot_area =
                    Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0_f32, 600.0_f32));
                let resp = ui.allocate_rect(plot_area, egui::Sense::click_and_drag());
                let input = RoiOverlayInput {
                    editable: true,
                    nuclide_library: &state.lib,
                    owned_spectrum: None,
                    roi_manager: &state.mgr,
                };
                let axis = RoiAxisMap {
                    px_to_x: &f64::from,
                    x_to_px: &f64_to_f32,
                };
                let ev = draw_rois(
                    ui,
                    &resp,
                    plot_area,
                    &input,
                    &mut state.view,
                    &axis,
                    &mut state.commands,
                );
                state.events.extend(ev);
            },
            ModalHarnessState {
                commands: Vec::new(),
                events: Vec::new(),
                lib: NuclideLibrary::empty(),
                mgr,
                view,
            },
        );

    harness.run();
    assert!(
        harness
            .query_by_role_and_label(egui::accesskit::Role::Dialog, "Edit ROI")
            .is_some()
    );

    assert_modal_non_movable_and_escape(&mut harness, &tag, &original_roi);
    verify_modal_reopen_resets_movable(&mut harness, tag, &original_roi);
}

fn has_line_stroke(shapes: &[egui::epaint::ClippedShape], stroke: Stroke) -> bool {
    count_line_strokes(shapes, stroke) > 0_usize
}

fn has_rect_fill(shapes: &[egui::epaint::ClippedShape], color: Color32) -> bool {
    shapes.iter().any(|clipped| match &clipped.shape {
        egui::Shape::Rect(rect_shape) => rect_shape.fill == color,
        egui::Shape::Noop
        | egui::Shape::Vec(_)
        | egui::Shape::Circle(_)
        | egui::Shape::LineSegment { .. }
        | egui::Shape::Path(_)
        | egui::Shape::Text(_)
        | egui::Shape::Mesh(_)
        | egui::Shape::QuadraticBezier(_)
        | egui::Shape::CubicBezier(_)
        | egui::Shape::Ellipse(_)
        | egui::Shape::PaintChunk(_)
        | egui::Shape::Band(_)
        | egui::Shape::Clear(_)
        | egui::Shape::Callback(_) => false,
    })
}

#[test]
fn hit_test_rois_and_apply_drag() {
    let mut reg = HashMap::new();
    reg.insert(
        "r1".to_owned(),
        make_roi("r1", 100.0_f64, 200.0_f64, true, Some("s1")),
    );
    reg.insert(
        "r2".to_owned(),
        make_roi("r2", 300.0_f64, 400.0_f64, false, Some("s2")),
    );

    let visible_s1 = |roi: &Roi| roi.owner_spectrum.as_deref() == Some("s1");

    assert_eq!(
        hit_test_rois(&reg, &visible_s1, &f64_to_f32, 102.0_f32),
        Some(("r1".to_owned(), Some(Edge::Lower), true))
    );
    assert_eq!(
        hit_test_rois(&reg, &visible_s1, &f64_to_f32, 198.0_f32),
        Some(("r1".to_owned(), Some(Edge::Upper), true))
    );
    assert_eq!(
        hit_test_rois(&reg, &visible_s1, &f64_to_f32, 150.0_f32),
        Some(("r1".to_owned(), None, true))
    );
    assert_eq!(
        hit_test_rois(&reg, &visible_s1, &f64_to_f32, 350.0_f32),
        None
    );
    assert_eq!(
        hit_test_rois(&reg, &visible_s1, &f64_to_f32, 50.0_f32),
        None
    );

    // Narrow ROI (both edges within GRAB_PX): closer edge wins
    let mut narrow = HashMap::new();
    narrow.insert(
        "n".to_owned(),
        make_roi("n", 100.0_f64, 104.0_f64, true, None),
    );
    assert_eq!(
        hit_test_rois(&narrow, &|_| true, &f64_to_f32, 103.5_f32),
        Some(("n".to_owned(), Some(Edge::Upper), true))
    );
    assert_eq!(
        hit_test_rois(&narrow, &|_| true, &f64_to_f32, 100.5_f32),
        Some(("n".to_owned(), Some(Edge::Lower), true))
    );

    let mut mgr = RoiManager::default();
    let mut spec = luracs_core::NewRoi::new(100.0_f64, 200.0_f64);
    spec.owner_spectrum = Some("s1".to_owned());
    spec.emission = Some(Emission::annihilation());
    let tag = mgr.add_roi(spec);

    let view_lo = RoiViewState {
        interaction: RoiInteraction::DraggingEdge {
            tag: tag.clone(),
            edge: Edge::Lower,
        },
        ..Default::default()
    };
    apply_test_drag(&mut mgr, &view_lo, 120.0_f64);
    assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (120.0_f64, 200.0_f64));

    let view_hi = RoiViewState {
        interaction: RoiInteraction::DraggingEdge {
            tag: tag.clone(),
            edge: Edge::Upper,
        },
        ..Default::default()
    };
    apply_test_drag(&mut mgr, &view_hi, 250.0_f64);
    assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (120.0_f64, 250.0_f64));

    let view_reg = RoiViewState {
        interaction: RoiInteraction::DraggingRegion {
            tag: tag.clone(),
            grab_x: 150.0_f64,
            initial_bound: (120.0_f64, 250.0_f64),
        },
        ..Default::default()
    };
    apply_test_drag(&mut mgr, &view_reg, 170.0_f64);
    assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (140.0_f64, 270.0_f64));

    // Clamping to MIN_ROI_WIDTH (1e-3) on both edges
    apply_test_drag(&mut mgr, &view_lo, 500.0_f64);
    assert_eq!(
        mgr.get_roi(&tag).unwrap().roi_bound,
        (270.0_f64 - MIN_ROI_WIDTH, 270.0_f64)
    );
    apply_test_drag(&mut mgr, &view_hi, 10.0_f64);
    assert_eq!(
        mgr.get_roi(&tag).unwrap().roi_bound,
        (270.0_f64 - MIN_ROI_WIDTH, 270.0_f64)
    );
}

fn make_roi(tag: &str, lo: f64, hi: f64, movable: bool, owner: Option<&str>) -> Roi {
    Roi {
        tag: tag.to_owned(),
        alias: format!("Alias_{tag}"),
        spectrum: "s1".to_owned(),
        roi_bound: (lo, hi),
        region_bound: (lo - 5.0_f64, hi + 5.0_f64),
        fit_type: FitType::None,
        bkg_type: BkgType::None,
        bkg_est_channels: 2_i32,
        fit: None,
        roi_counts: 10.0_f64,
        live_time: 1.0_f64,
        emission: Some(Emission::annihilation()),
        meta: serde_json::Map::new(),
        merge: false,
        movable,
        weighting: luracs_core::RoiWeighting::Unweighted,
        owner_spectrum: owner.map(str::to_owned),
    }
}

#[test]
fn nuclide_and_emission_selector_helpers() {
    let cs137 = NuclideId::from_name("Cs-137").unwrap();
    assert!(nuclide_matches_filter(cs137, ""));
    assert!(nuclide_matches_filter(cs137, "cs-137"));
    assert!(nuclide_matches_filter(cs137, "cs137"));
    assert!(!nuclide_matches_filter(cs137, "co60"));

    let em_lo = Emission {
        parent_nuclide: Some(cs137),
        energy_kev: Some(luracs_numerics::Quantity::new(
            32.19_f64,
            0.01_f64,
            luracs_numerics::Unit("keV"),
        )),
        intensity_percent: Some(luracs_numerics::Quantity::new(
            5.6_f64,
            0.1_f64,
            luracs_numerics::Unit("%"),
        )),
        r#type: Some(EmissionKind::XRay),
    };
    let em_hi = Emission {
        parent_nuclide: Some(cs137),
        energy_kev: Some(luracs_numerics::Quantity::new(
            661.66_f64,
            0.01_f64,
            luracs_numerics::Unit("keV"),
        )),
        intensity_percent: Some(luracs_numerics::Quantity::new(
            85.1_f64,
            0.2_f64,
            luracs_numerics::Unit("%"),
        )),
        r#type: Some(EmissionKind::Gamma),
    };
    let nuc = luracs_domain::CustomNuclide {
        nuclide: cs137,
        element: cs137.element(),
        daughters: Vec::new(),
        half_life_s: iridium::Uncertain::new(9.47e8_f64, 1e6_f64),
        specific_activity_bq_per_g: iridium::Uncertain::new(3.2e12_f64, 0.0_f64),
        citation_ref: String::new(),
        emissions: vec![em_hi.clone(), em_lo.clone()],
    };
    let view = NuclideView::Custom(&nuc);

    let sorted = sorted_emissions_for_nuclide(view);
    assert_eq!(sorted.first(), Some(&em_lo));
    assert_eq!(sorted.get(1_usize), Some(&em_hi));

    let best = best_emission_for_roi(view, 660.0_f64).unwrap();
    assert_eq!(best, em_hi);

    let label = format_emission_label(&em_hi);
    assert!(label.contains("661.66 keV") && label.contains("85.10%") && label.contains('γ'));
}

#[test]
fn place_roi_label_rect_stays_inside_plot_and_staggers_overlaps() {
    let plot_area = Rect::from_min_max(
        egui::pos2(10.0_f32, 20.0_f32),
        egui::pos2(210.0_f32, 120.0_f32),
    );
    let badge = egui::vec2(50.0_f32, 16.0_f32);

    let first = place_roi_label_rect(50.0_f32, 150.0_f32, plot_area, badge, &[]).unwrap();
    assert!(plot_area.contains_rect(first));
    assert!((first.center().x - 100.0_f32).abs() < 1e-3_f32);
    assert!((first.top() - 24.0_f32).abs() < 1e-3_f32);

    // Overlapping ROI at the same horizontal span staggers downward inside plot_area.
    let second = place_roi_label_rect(60.0_f32, 140.0_f32, plot_area, badge, &[first]).unwrap();
    assert!(plot_area.contains_rect(second));
    assert!(second.top() > first.bottom());

    // Non-overlapping ROI stays on the top row.
    let beside = place_roi_label_rect(155.0_f32, 210.0_f32, plot_area, badge, &[first]).unwrap();
    assert!(plot_area.contains_rect(beside));
    assert!((beside.top() - first.top()).abs() < 1e-3_f32);
}

#[test]
fn roi_label_text_uses_alias_or_energy_range_fallback() {
    let mut mgr = RoiManager::default();
    let tag = mgr.add_roi(luracs_core::NewRoi::new(640.0_f64, 680.5_f64));
    let mut roi = mgr.get_roi(&tag).unwrap().clone();
    assert_eq!(roi_label_text(&roi), roi.alias);

    roi.alias.clear();
    assert_eq!(roi_label_text(&roi), "640.0 - 680.5 keV");

    roi.alias = "   ".to_owned();
    assert_eq!(roi_label_text(&roi), "640.0 - 680.5 keV");

    roi.alias = "  Cs-137  ".to_owned();
    assert_eq!(roi_label_text(&roi), "Cs-137");
}

fn run_draw_frame(
    ctx: &egui::Context,
    raw_input: egui::RawInput,
    mgr: &mut RoiManager,
    owned: Option<&str>,
    view: &mut RoiViewState,
    editable: bool,
) -> (Vec<RoiEvent>, egui::FullOutput) {
    let mut events = Vec::new();
    let mut commands = Vec::new();
    let nuclide_lib = NuclideLibrary::empty();
    let mut out = ctx.run_ui(raw_input, |ui| {
        let plot_area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0_f32, 300.0_f32));
        let resp = ui.allocate_rect(plot_area, egui::Sense::click_and_drag());
        let input = RoiOverlayInput {
            editable,
            nuclide_library: &nuclide_lib,
            owned_spectrum: owned,
            roi_manager: mgr,
        };
        let axis = RoiAxisMap {
            px_to_x: &f64::from,
            x_to_px: &f64_to_f32,
        };
        events = draw_rois(ui, &resp, plot_area, &input, view, &axis, &mut commands);
    });
    for cmd in commands {
        if let luracs_core::AppCommand::SelectRoi(Some(tag)) = cmd {
            mgr.select_roi(&tag);
        } else if matches!(cmd, luracs_core::AppCommand::SelectRoi(None)) {
            mgr.clear_selection();
        } else if let luracs_core::AppCommand::SetRoiBoundRaw { tag, bounds, .. } = cmd {
            mgr.set_roi_bound_raw(&tag, bounds);
        }
    }
    out.textures_delta.clear();
    (events, out)
}

#[test]
fn truncate_label_to_width_handles_fit_ellipsis_utf8_and_narrow() {
    // Fixed 10 px per Unicode scalar value for deterministic testing.
    let measure = |text: &str| usize_to_f32(text.chars().count()) * 10.0_f32;

    assert_eq!(
        truncate_label_to_width("Cs-137", 60.0_f32, &measure),
        Some("Cs-137".to_owned())
    );
    assert_eq!(
        truncate_label_to_width("Cs-137 662 keV", 70.0_f32, &measure),
        Some("Cs-137…".to_owned())
    );
    // Trailing space before ellipsis is trimmed cleanly.
    assert_eq!(
        truncate_label_to_width("Cs-137 662", 80.0_f32, &measure),
        Some("Cs-137…".to_owned())
    );
    // Multi-byte UTF-8 characters truncate cleanly on char boundaries.
    assert_eq!(
        truncate_label_to_width("γ-peak", 40.0_f32, &measure),
        Some("γ-p…".to_owned())
    );
    // Too narrow for at least 1 character + ellipsis -> None.
    assert_eq!(truncate_label_to_width("Cs-137", 15.0_f32, &measure), None);
    assert_eq!(truncate_label_to_width("Cs-137", 0.0_f32, &measure), None);
}

fn verify_modal_reopen_resets_movable(
    harness: &mut Harness<'_, ModalHarnessState>,
    tag: String,
    original_roi: &Roi,
) {
    harness.state_mut().view.interaction = RoiInteraction::Editing { tag: tag.clone() };
    harness.state_mut().view.edit_draft = Some(RoiEditDraft::from_roi(original_roi));
    harness.run();
    assert_eq!(
        harness
            .state()
            .view
            .edit_draft
            .as_ref()
            .map(|draft| draft.movable),
        Some(true)
    );
    harness.get_by_label("Movable").click();
    harness.step();
    assert_eq!(
        harness
            .state()
            .view
            .edit_draft
            .as_ref()
            .map(|draft| draft.movable),
        Some(false)
    );

    // External clear (e.g., spectrum switch or ROI refresh).
    harness.state_mut().view.edit_draft = None;
    harness.state_mut().view.interaction = RoiInteraction::Idle;
    harness.step();

    // Re-open for the same tag: movable must be back to `original_roi.movable` (`true`).
    harness.state_mut().view.interaction = RoiInteraction::Editing { tag };
    harness.state_mut().view.edit_draft = Some(RoiEditDraft::from_roi(original_roi));
    harness.run();
    assert_eq!(
        harness
            .state()
            .view
            .edit_draft
            .as_ref()
            .map(|draft| draft.movable),
        Some(original_roi.movable),
        "re-opening edit_draft for the same tag after external clear must not leak stale movable state"
    );
    assert_eq!(
        harness
            .state()
            .view
            .edit_draft
            .as_ref()
            .map(|draft| draft.show_extended_nuclides),
        Some(false),
        "ROI editor nuclide picker must default to Common scope"
    );
    harness.get_by_label("Extended").click();
    harness.step();
    assert_eq!(
        harness
            .state()
            .view
            .edit_draft
            .as_ref()
            .map(|draft| draft.show_extended_nuclides),
        Some(true),
        "clicking Extended radio button must widen ROI nuclide picker scope"
    );
    harness.get_by_label("Common").click();
    harness.step();
    assert_eq!(
        harness
            .state()
            .view
            .edit_draft
            .as_ref()
            .map(|draft| draft.show_extended_nuclides),
        Some(false),
        "clicking Common radio button must restore ROI nuclide picker scope"
    );
}
