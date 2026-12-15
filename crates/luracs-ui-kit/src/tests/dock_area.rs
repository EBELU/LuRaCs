use egui::{Key, Vec2};

use super::*;

#[test]
fn dock_area_clear_transient_state_flushes_cached_native_init_geom() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
    }

    let dock_salt = "clear_transient_native_geom_dock";
    let mut ws_a = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    ws_a.floating.push(FloatingGroup {
        id: LeafId(10),
        tabs: vec![TestTab::Inspector],
        active: 0,
        pos: [120.0, 80.0],
        size: [340.0, 220.0],
        native: true,
    });
    ws_a.next_leaf_id = 11;

    let mut harness = Harness::builder()
        .with_size(Vec2::new(720.0, 440.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                DockArea::new(dock_salt).show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws: ws_a,
                viewer: TestViewer::new(),
            },
        );

    harness.run();
    assert_eq!(
        DockArea::cached_native_init_geom(&harness.ctx, dock_salt, LeafId(10)),
        Some((Some(Pos2::new(120.0, 80.0)), Vec2::new(340.0, 220.0))),
        "rendering native floating group must cache its initial geometry"
    );

    // Flush transient state as happens on preset switch / import / reset.
    DockArea::clear_transient_state::<TestTab>(&harness.ctx, dock_salt);
    assert_eq!(
        DockArea::cached_native_init_geom(&harness.ctx, dock_salt, LeafId(10)),
        None,
        "clear_transient_state must remove cached NativeInitGeom entries"
    );

    // Load a new workspace that reuses the same LeafId(10) with fresh native geometry.
    let mut ws_b = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    ws_b.floating.push(FloatingGroup {
        id: LeafId(10),
        tabs: vec![TestTab::Console],
        active: 0,
        pos: [410.0, 260.0],
        size: [480.0, 310.0],
        native: true,
    });
    ws_b.next_leaf_id = 11;
    harness.state_mut().ws = ws_b;
    harness.run();

    assert_eq!(
        DockArea::cached_native_init_geom(&harness.ctx, dock_salt, LeafId(10)),
        Some((Some(Pos2::new(410.0, 260.0)), Vec2::new(480.0, 310.0))),
        "reloaded workspace with same LeafId must use its own fresh position/size"
    );
}

#[test]
fn dock_area_collapse_left_side_flyout_and_locked_suppression() {
    use egui_kittest::kittest::Queryable;

    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        locked: bool,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let main = ws.first_leaf_id().unwrap();
    let _left = ws.split_leaf(main, DropZone::Left, 0.25, vec![TestTab::Console]);
    let _bottom = ws.split_leaf(main, DropZone::Bottom, 0.65, vec![TestTab::Log]);
    ws.focused_leaf = Some(main);

    assert!(ws.has_collapsible_left());
    assert!(!ws.has_collapsible_right());

    let mut harness = Harness::builder()
        .with_size(Vec2::new(880.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.viewer.rendered_bodies.clear();
                DockArea::new("collapse_left_test").locked(st.locked).show(
                    ui,
                    &mut st.ws,
                    &mut st.viewer,
                );
            },
            State {
                ws,
                viewer: TestViewer::new(),
                locked: false,
            },
        );
    harness.run();

    // Collapse left sidebar.
    harness.get_by_label("Collapse left panel").click();
    harness.run();
    assert!(harness.state().ws.collapsed_left);
    let spec = harness
        .state()
        .viewer
        .rendered_bodies
        .iter()
        .find(|(t, _)| *t == TestTab::Spectrum)
        .expect("spectrum rendered")
        .1;
    assert!(
        (spec.width() - (880.0 - COLLAPSED_STRIP_WIDTH)).abs() < 20.0,
        "Spectrum should expand to full width minus left 36 px strip, got {}",
        spec.width()
    );

    // Open left flyout.
    harness.get_by_label("Console").click();
    harness.run();
    assert!(
        harness
            .state()
            .viewer
            .rendered_bodies
            .iter()
            .any(|(t, _)| *t == TestTab::Console)
    );

    // Locking DockArea must close flyout and hide collapse/expand controls.
    harness.state_mut().locked = true;
    harness.run();
    assert!(harness.query_by_label("Expand left panel").is_none());
    assert!(harness.query_by_label("Dock panel back").is_none());
    assert!(harness.query_by_label("Close flyout").is_none());
}

#[test]
fn dock_area_collapse_right_side_flyout_resize_dismiss_and_expand() {
    use egui_kittest::kittest::Queryable;

    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let main = ws.first_leaf_id().unwrap();
    let _right = ws.split_leaf(
        main,
        DropZone::Right,
        0.74,
        vec![TestTab::Inspector, TestTab::Console],
    );
    let _bottom = ws.split_leaf(main, DropZone::Bottom, 0.62, vec![TestTab::Log]);
    ws.focused_leaf = Some(main);

    assert!(!ws.has_collapsible_left());
    assert!(ws.has_collapsible_right());

    let mut harness = Harness::builder()
        .with_size(Vec2::new(900.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.viewer.rendered_bodies.clear();
                st.dock_rect = ui.available_rect_before_wrap();
                DockArea::new("collapse_right_test").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );
    harness.run();

    // Only right collapse button is shown (protects main vertical Spectrum+Log column).
    assert!(harness.query_by_label("Collapse left panel").is_none());
    let collapse_btn = harness.get_by_label("Collapse right panel");
    let spec_before = harness
        .state()
        .viewer
        .rendered_bodies
        .iter()
        .find(|(t, _)| *t == TestTab::Spectrum)
        .expect("spectrum rendered")
        .1;
    assert!(spec_before.width() < 700.0);

    // 1. Click collapse button -> right column collapses to 36 px strip, Spectrum expands.
    collapse_btn.click();
    harness.run();
    assert!(harness.state().ws.collapsed_right);
    let spec_after = harness
        .state()
        .viewer
        .rendered_bodies
        .iter()
        .find(|(t, _)| *t == TestTab::Spectrum)
        .expect("spectrum rendered")
        .1;
    assert!(
        (spec_after.width() - (900.0 - COLLAPSED_STRIP_WIDTH)).abs() < 20.0,
        "Spectrum should expand to full width minus 36 px strip, got {}",
        spec_after.width()
    );
    assert!(
        !harness
            .state()
            .viewer
            .rendered_bodies
            .iter()
            .any(|(t, _)| *t == TestTab::Inspector),
        "Inspector must not render while collapsed with flyout closed"
    );

    // 2. Click Inspector icon in collapsed strip -> opens Craft Flyout.
    harness.get_by_label("Inspector").click();
    harness.run();
    assert!(
        harness
            .state()
            .viewer
            .rendered_bodies
            .iter()
            .any(|(t, _)| *t == TestTab::Inspector),
        "Clicking collapsed strip icon must open flyout and render viewer.ui"
    );

    // 3. Drag the left inner edge of the right flyout to resize flyout_width_right.
    let dock_right = harness.state().dock_rect.right();
    let edge_x = dock_right - COLLAPSED_STRIP_WIDTH - DEFAULT_FLYOUT_WIDTH + 2.0;
    let drag_start = Pos2::new(edge_x, 300.0);
    let drag_end = Pos2::new(edge_x - 60.0, 300.0);
    drag_between(&mut harness, drag_start, drag_end);
    let resized_w = harness
        .state()
        .ws
        .flyout_width_right
        .expect("flyout_width_right updated after resize drag");
    assert!(
        resized_w > DEFAULT_FLYOUT_WIDTH + 20.0,
        "Dragging right flyout inner edge left should widen flyout, got {resized_w}"
    );

    // 4. Press Escape -> dismisses flyout.
    harness.key_press(Key::Escape);
    harness.run();
    assert!(
        !harness
            .state()
            .viewer
            .rendered_bodies
            .iter()
            .any(|(t, _)| *t == TestTab::Inspector),
        "Escape must dismiss active flyout"
    );

    // 5. Re-open flyout, then click outside on Spectrum -> dismisses flyout.
    harness.get_by_label("Inspector").click();
    harness.run();
    assert!(
        harness
            .state()
            .viewer
            .rendered_bodies
            .iter()
            .any(|(t, _)| *t == TestTab::Inspector)
    );
    click_at(&mut harness, Pos2::new(100.0, 200.0));
    assert!(
        !harness
            .state()
            .viewer
            .rendered_bodies
            .iter()
            .any(|(t, _)| *t == TestTab::Inspector),
        "Clicking outside flyout and icon strip must dismiss flyout"
    );

    // 6. Click Expand right panel -> restores full horizontal split.
    harness.get_by_label("Expand right panel").click();
    harness.run();
    assert!(!harness.state().ws.collapsed_right);
    assert!(
        harness
            .state()
            .viewer
            .rendered_bodies
            .iter()
            .any(|(t, _)| *t == TestTab::Inspector),
        "Expanding right panel must restore docked Inspector"
    );
}

#[test]
fn dock_area_drag_to_dock_compass_and_tear_off() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 480.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                // Reserve a 40 px margin around the dock so we can drag outside it to tear off.
                let outer = ui.available_rect_before_wrap();
                let inner = outer.shrink(40.0);
                st.dock_rect = inner;
                let mut dock_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                DockArea::new("drag_dock").show(&mut dock_ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;

    // 1. Drag the second tab ("Spectrogram") onto the Right compass cell to split horizontally.
    let tab2_start = Pos2::new(dock_rect.left() + 140.0, dock_rect.top() + 14.0);
    let right_compass = compass_cells(dock_rect)
        .expect("compass cells")
        .into_iter()
        .find_map(|(z, r)| (z == DropZone::Right).then(|| r.center()))
        .expect("Right compass cell");

    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(tab2_start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: tab2_start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(right_compass));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: right_compass,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    match &harness.state().ws.root {
        DockNode::Split {
            axis: SplitAxis::Horizontal,
            first,
            second,
            ..
        } => {
            assert!(matches!(
                first.as_ref(),
                DockNode::Leaf { tabs, .. } if tabs == &[TestTab::Spectrum]
            ));
            assert!(matches!(
                second.as_ref(),
                DockNode::Leaf { tabs, .. } if tabs == &[TestTab::Spectrogram]
            ));
        }
        other => panic!("expected Horizontal split after compass drop, got {other:?}"),
    }

    // 2. Drag the right leaf's "Spectrogram" tab outside `dock_rect` to tear off into a FloatingGroup.
    let right_tab_start = Pos2::new(dock_rect.center().x + 40.0, dock_rect.top() + 14.0);
    let outside_pos = Pos2::new(dock_rect.left() - 20.0, dock_rect.top() + 80.0);

    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(right_tab_start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: right_tab_start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(outside_pos));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: outside_pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    assert_eq!(
        harness.state().ws.floating.len(),
        1,
        "expected 1 floating group after tear-off"
    );
    assert_eq!(
        harness.state().ws.floating[0].tabs,
        vec![TestTab::Spectrogram]
    );
    assert!(matches!(
        harness.state().ws.root,
        DockNode::Leaf { ref tabs, .. } if tabs == &[TestTab::Spectrum]
    ));
}

#[test]
fn dock_area_empty_root_reposition_vs_center_redock_and_floating_drops() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    // Start with empty root and a single floating multi-tab group.
    let mut ws: DockWorkspace<TestTab> = DockWorkspace::new();
    ws.floating.push(FloatingGroup {
        id: LeafId(1),
        tabs: vec![TestTab::Spectrum, TestTab::Spectrogram],
        active: 1,
        pos: [60.0, 60.0],
        size: [260.0, 160.0],
        native: false,
    });
    ws.focused_leaf = Some(LeafId(1));
    ws.next_leaf_id = 2;

    let mut harness = Harness::builder()
        .with_size(Vec2::new(900.0, 500.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(40))
                    .show(ui, |ui| {
                        st.dock_rect = ui.available_rect_before_wrap();
                        DockArea::new("empty_root_and_floating_drops").show(
                            ui,
                            &mut st.ws,
                            &mut st.viewer,
                        );
                    });
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;

    // 1. Drag floating grip to top-left corner inside dock_rect (outside center drop zone)
    //    -> repositions floating window cleanly without re-docking.
    let pos0 = harness.state().ws.floating[0].pos;
    let size0 = harness.state().ws.floating[0].size;
    let grip0 = Pos2::new(pos0[0] + size0[0] - 18.0, pos0[1] + 14.0);
    let off_center = Pos2::new(dock_rect.right() - 80.0, dock_rect.top() + 30.0);
    drag_between(&mut harness, grip0, off_center);
    assert!(matches!(harness.state().ws.root, DockNode::Empty));
    assert_eq!(harness.state().ws.floating.len(), 1);
    let pos1 = harness.state().ws.floating[0].pos;
    assert!(
        (pos1[0] - pos0[0]).abs() > 40.0,
        "expected floating window to reposition inside empty dock_rect: {pos0:?} -> {pos1:?}"
    );

    // 2. Drag floating grip into dock_rect.center() -> re-docks into empty root preserving active=1.
    let grip1 = Pos2::new(pos1[0] + size0[0] - 18.0, pos1[1] + 14.0);
    drag_between(&mut harness, grip1, dock_rect.center());
    assert!(harness.state().ws.floating.is_empty());
    assert!(matches!(
        harness.state().ws.root,
        DockNode::Leaf { ref tabs, active: 1, .. }
            if tabs == &[TestTab::Spectrum, TestTab::Spectrogram]
    ));

    // 3. Add two floating windows: test floating-to-floating tab-strip drop via GripMarks.
    harness.state_mut().ws.floating.push(FloatingGroup {
        id: LeafId(10),
        tabs: vec![TestTab::Inspector],
        active: 0,
        pos: [60.0, 260.0],
        size: [260.0, 160.0],
        native: false,
    });
    harness.state_mut().ws.floating.push(FloatingGroup {
        id: LeafId(11),
        tabs: vec![TestTab::Console, TestTab::Log],
        active: 1,
        pos: [480.0, 260.0],
        size: [260.0, 160.0],
        native: false,
    });
    harness.state_mut().ws.next_leaf_id = 12;
    harness.run();

    let fl11_pos = harness.state().ws.floating[1].pos;
    let fl11_size = harness.state().ws.floating[1].size;
    let fl11_grip = Pos2::new(fl11_pos[0] + fl11_size[0] - 18.0, fl11_pos[1] + 14.0);
    let fl10_pos = harness.state().ws.floating[0].pos;
    let fl10_strip_slot0 = Pos2::new(fl10_pos[0] + 8.0, fl10_pos[1] + 14.0);
    drag_between(&mut harness, fl11_grip, fl10_strip_slot0);

    assert_eq!(harness.state().ws.floating.len(), 1);
    assert_eq!(
        harness.state().ws.floating[0].tabs,
        vec![TestTab::Console, TestTab::Log, TestTab::Inspector]
    );
    assert_eq!(harness.state().ws.floating[0].active, 1); // Log remains active

    // 4. Drag that merged floating group's grip onto docked leaf's Left compass edge -> splits left!
    let fl_pos = harness.state().ws.floating[0].pos;
    let fl_size = harness.state().ws.floating[0].size;
    let fl_grip = Pos2::new(fl_pos[0] + fl_size[0] - 18.0, fl_pos[1] + 14.0);
    let docked_left_edge = Pos2::new(dock_rect.left() + 20.0, dock_rect.top() + 80.0);
    drag_between(&mut harness, fl_grip, docked_left_edge);

    assert!(harness.state().ws.floating.is_empty());
    assert!(
        matches!(
            harness.state().ws.root,
            DockNode::Split {
                axis: SplitAxis::Horizontal,
                ref first,
                ref second,
                ..
            } if matches!(
                first.as_ref(),
                DockNode::Leaf { tabs, active: 1, .. }
                    if tabs == &[TestTab::Console, TestTab::Log, TestTab::Inspector]
            ) && matches!(
                second.as_ref(),
                DockNode::Leaf { tabs, .. }
                    if tabs == &[TestTab::Spectrum, TestTab::Spectrogram]
            )
        ),
        "expected floating-to-docked Left split preserving active=1, got {:?}",
        harness.state().ws.root
    );
}

#[test]
fn dock_area_escape_cancels_docked_and_floating_grip_drags() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);
    let leaf1 = ws.first_leaf_id().expect("leaf1");
    let _ = ws.split_leaf(
        leaf1,
        DropZone::Right,
        0.5,
        vec![TestTab::Inspector, TestTab::Console],
    );
    let _ = ws
        .tear_off_tab(TestTab::Log, [80.0, 70.0], [260.0, 180.0])
        .or_else(|| {
            ws.floating.push(FloatingGroup {
                id: LeafId(99),
                tabs: vec![TestTab::Log],
                active: 0,
                pos: [80.0, 70.0],
                size: [260.0, 180.0],
                native: false,
            });
            ws.next_leaf_id = 100;
            Some(LeafId(99))
        });

    let mut harness = Harness::builder()
        .with_size(Vec2::new(900.0, 500.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(50))
                    .show(ui, |ui| {
                        st.dock_rect = ui.available_rect_before_wrap();
                        DockArea::new("escape_cancel_dock").show(ui, &mut st.ws, &mut st.viewer);
                    });
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let strip_y = dock_rect.top() + 14.0;

    // 1. Start docked grip drag from leaf2 toward leaf1's bottom, press Escape before release -> no-op.
    let leaf2_grip = Pos2::new(dock_rect.right() - 18.0, strip_y);
    let leaf1_bottom = Pos2::new(dock_rect.left() + 120.0, dock_rect.bottom() - 20.0);
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(leaf2_grip));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: leaf2_grip,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(leaf1_bottom));
    harness.step();
    harness.key_press(Key::Escape);
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: leaf1_bottom,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    assert!(
        matches!(
            harness.state().ws.root,
            DockNode::Split {
                axis: SplitAxis::Horizontal,
                ..
            }
        ),
        "Escape must cancel docked grip drag without mutating split tree"
    );

    // 2. Start floating grip drag, move window away, press Escape before release -> pos restored.
    let origin = harness.state().ws.floating[0].pos;
    let fl_size = harness.state().ws.floating[0].size;
    let fl_grip = Pos2::new(origin[0] + fl_size[0] - 18.0, origin[1] + 14.0);
    let moved_target = Pos2::new(fl_grip.x + 180.0, fl_grip.y + 120.0);

    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(fl_grip));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: fl_grip,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(moved_target));
    harness.step();
    harness.key_press(Key::Escape);
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: moved_target,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    assert_eq!(harness.state().ws.floating.len(), 1);
    let restored = harness.state().ws.floating[0].pos;
    assert!(
        (restored[0] - origin[0]).abs() < 2.0 && (restored[1] - origin[1]).abs() < 2.0,
        "Escape must restore floating pos: origin={origin:?}, restored={restored:?}"
    );
}

#[test]
fn dock_area_floating_body_occludes_underlying_docked_tab_strip() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);
    let leaf1 = ws.first_leaf_id().expect("leaf1");
    let _ = ws.split_leaf(
        leaf1,
        DropZone::Right,
        0.5,
        vec![TestTab::Console, TestTab::Inspector],
    );
    // Tear off Inspector into a floating window whose body (y=38..210) directly covers
    // leaf 1's docked tab strip (y=60..88) while its own strip sits above at y=10..38.
    let _ = ws
        .tear_off_tab(TestTab::Inspector, [60.0, 10.0], [300.0, 200.0])
        .expect("tear off Inspector");

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 480.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(60))
                    .show(ui, |ui| {
                        st.dock_rect = ui.available_rect_before_wrap();
                        DockArea::new("floating_occlude_dock").show(ui, &mut st.ws, &mut st.viewer);
                    });
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let docked_strip_y = dock_rect.top() + 14.0;

    // 1. Drag Console from leaf 2 onto leaf 1's occluded tab strip (covered by floating body).
    let start = Pos2::new(dock_rect.center().x + 40.0, docked_strip_y);
    let occluded_strip_pos = Pos2::new(dock_rect.left() + 20.0, docked_strip_y);

    harness.input_mut().events.push(Event::PointerMoved(start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(occluded_strip_pos));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: occluded_strip_pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    // Floating body must occlude the docked tab strip: Console must NOT move into leaf 1.
    match &harness.state().ws.root {
        DockNode::Split { first, second, .. } => {
            assert!(
                matches!(
                    first.as_ref(),
                    DockNode::Leaf { tabs, .. }
                        if tabs == &[TestTab::Spectrum, TestTab::Spectrogram]
                ),
                "occluded leaf 1 strip should not receive drop, got {first:?}"
            );
            assert!(
                matches!(
                    second.as_ref(),
                    DockNode::Leaf { tabs, .. } if tabs == &[TestTab::Console]
                ),
                "Console should remain in leaf 2 after occluded drop, got {second:?}"
            );
        }
        other => panic!("expected unchanged Split after occluded drop, got {other:?}"),
    }
    assert_eq!(
        harness.state().ws.floating[0].tabs,
        vec![TestTab::Inspector]
    );

    // 2. Dropping Console onto the floating window's OWN tab strip (y=24) inserts at index 0.
    let float_pos = harness.state().ws.floating[0].pos;
    let float_strip_pos = Pos2::new(float_pos[0] + 8.0, float_pos[1] + 14.0);

    harness.input_mut().events.push(Event::PointerMoved(start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(float_strip_pos));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: float_strip_pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    assert_eq!(
        harness.state().ws.floating[0].tabs,
        vec![TestTab::Console, TestTab::Inspector]
    );
    assert_eq!(harness.state().ws.floating[0].active, 0);
}

#[test]
fn dock_area_flyout_popup_escape_click_outside_and_narrow_viewport_clamp() {
    use egui_kittest::kittest::Queryable;

    struct PopupViewer {
        selected: usize,
        rendered_inspector_rect: Option<Rect>,
    }

    impl DockTabViewer for PopupViewer {
        type Tab = TestTab;

        fn title(&mut self, tab: &Self::Tab) -> String {
            format!("{tab:?}")
        }

        fn icon(&mut self, tab: &Self::Tab) -> Option<IconId> {
            Some(match tab {
                TestTab::Inspector => IconId::Inspector,
                _ => IconId::LineChart,
            })
        }

        fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
            if *tab == TestTab::Inspector {
                self.rendered_inspector_rect = Some(ui.max_rect());
                egui::ComboBox::from_id_salt("flyout_combo")
                    .selected_text(format!("Option {}", self.selected))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.selected, 0, "Option 0");
                        ui.selectable_value(&mut self.selected, 1, "Option 1");
                    });
            } else {
                ui.label("Main");
            }
        }
    }

    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: PopupViewer,
        interactive: bool,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let main = ws.first_leaf_id().unwrap();
    let _right = ws.split_leaf(main, DropZone::Right, 0.74, vec![TestTab::Inspector]);
    ws.set_collapsed_right(true);

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 500.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.viewer.rendered_inspector_rect = None;
                st.dock_rect = ui.available_rect_before_wrap();
                DockArea::new("flyout_popup_test")
                    .interactive(st.interactive)
                    .show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: PopupViewer {
                    selected: 0,
                    rendered_inspector_rect: None,
                },
                interactive: true,
                dock_rect: Rect::NOTHING,
            },
        );
    harness.run();

    // 1. Open flyout and open its ComboBox popup.
    harness.get_by_label("Inspector").click();
    harness.run();
    assert!(harness.state().viewer.rendered_inspector_rect.is_some());

    harness.get_by_role(egui::Role::ComboBox).click();
    harness.run();
    assert!(
        egui::Popup::is_any_open(&harness.ctx),
        "ComboBox popup should be open inside flyout"
    );

    // 2. Escape closes ONLY the ComboBox popup first, keeping the flyout open!
    harness.key_press(Key::Escape);
    harness.run();
    assert!(
        !egui::Popup::is_any_open(&harness.ctx),
        "Escape must close the ComboBox popup"
    );
    assert!(
        harness.state().viewer.rendered_inspector_rect.is_some(),
        "First Escape must keep the flyout open when a ComboBox popup was open"
    );

    // 3. Re-open ComboBox and click an option -> selects option and keeps flyout open!
    harness.get_by_role(egui::Role::ComboBox).click();
    harness.run();
    harness.get_by_label("Option 1").click();
    harness.run();
    assert_eq!(harness.state().viewer.selected, 1);
    assert!(
        harness.state().viewer.rendered_inspector_rect.is_some(),
        "Clicking a ComboBox popup item must not dismiss the flyout"
    );

    // 4. Second Escape (no popup open) dismisses the flyout.
    harness.key_press(Key::Escape);
    harness.run();
    assert!(
        harness.state().viewer.rendered_inspector_rect.is_none(),
        "Escape with no popup open must dismiss the flyout"
    );

    // 5. Modal (`interactive(false)`) keeps collapse button visible-but-disabled when expanded.
    harness.state_mut().ws.set_collapsed_right(false);
    harness.state_mut().interactive = false;
    harness.run();
    assert!(
        harness.query_by_label("Collapse right panel").is_some(),
        "Collapse button must stay visible (disabled) while a modal is open"
    );

    // 6. Narrow viewport (< 240 px) clamps flyout width strictly inside dock_rect.
    let mut ws_narrow = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let m = ws_narrow.first_leaf_id().unwrap();
    let _r = ws_narrow.split_leaf(m, DropZone::Right, 0.74, vec![TestTab::Inspector]);
    ws_narrow.set_collapsed_right(true);
    let mut narrow_harness = Harness::builder()
        .with_size(Vec2::new(200.0, 400.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.viewer.rendered_inspector_rect = None;
                st.dock_rect = ui.available_rect_before_wrap();
                DockArea::new("flyout_narrow_test")
                    .interactive(st.interactive)
                    .show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws: ws_narrow,
                viewer: PopupViewer {
                    selected: 0,
                    rendered_inspector_rect: None,
                },
                interactive: true,
                dock_rect: Rect::NOTHING,
            },
        );
    narrow_harness.run();
    narrow_harness.get_by_label("Inspector").click();
    narrow_harness.run();

    let dock_rect = narrow_harness.state().dock_rect;
    let insp_rect = narrow_harness
        .state()
        .viewer
        .rendered_inspector_rect
        .expect("narrow flyout rendered");
    assert!(
        insp_rect.left() >= dock_rect.left() - 0.5 && insp_rect.right() <= dock_rect.right() + 0.5,
        "narrow flyout {insp_rect:?} must stay strictly inside dock_rect {dock_rect:?}"
    );
}

#[test]
fn dock_area_grip_drag_center_merge_and_double_click_float_redock() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);
    let leaf1 = ws.first_leaf_id().expect("leaf1");
    let leaf2 = ws
        .split_leaf(
            leaf1,
            DropZone::Right,
            0.5,
            vec![TestTab::Inspector, TestTab::Console],
        )
        .expect("leaf2");
    assert!(ws.set_active_tab(leaf2, 1)); // Console active

    let mut harness = Harness::builder()
        .with_size(Vec2::new(900.0, 500.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(50))
                    .show(ui, |ui| {
                        st.dock_rect = ui.available_rect_before_wrap();
                        DockArea::new("grip_merge_dblclick_dock").show(
                            ui,
                            &mut st.ws,
                            &mut st.viewer,
                        );
                    });
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let strip_y = dock_rect.top() + 14.0;

    // 1. Drag leaf2's grip onto leaf1's Center -> merges all tabs, activating Console (index 3).
    let leaf2_grip = Pos2::new(dock_rect.right() - 18.0, strip_y);
    let leaf1_center = Pos2::new(
        dock_rect.width().mul_add(0.25, dock_rect.left()),
        dock_rect.center().y,
    );
    drag_between(&mut harness, leaf2_grip, leaf1_center);

    assert!(
        matches!(
            harness.state().ws.root,
            DockNode::Leaf { ref tabs, active: 3, .. }
                if tabs == &[
                    TestTab::Spectrum,
                    TestTab::Spectrogram,
                    TestTab::Inspector,
                    TestTab::Console
                ]
        ),
        "expected Center merge with Console active, got {:?}",
        harness.state().ws.root
    );

    // 2. Double-click sole docked leaf's grip -> floats the whole 4-tab group cleanly.
    let sole_grip = Pos2::new(dock_rect.right() - 18.0, strip_y);
    double_click_at(&mut harness, sole_grip);
    assert!(matches!(harness.state().ws.root, DockNode::Empty));
    assert_eq!(harness.state().ws.floating.len(), 1);
    assert_eq!(harness.state().ws.floating[0].tabs.len(), 4);
    assert_eq!(harness.state().ws.floating[0].active, 3);

    // 3. Drag the floating group's grip into free space (top margin outside dock_rect) -> moves without re-docking.
    let before_pos = harness.state().ws.floating[0].pos;
    let fl_size = harness.state().ws.floating[0].size;
    let fl_grip = Pos2::new(before_pos[0] + fl_size[0] - 18.0, before_pos[1] + 14.0);
    let free_space = Pos2::new(fl_grip.x + 40.0, 12.0);
    drag_between(&mut harness, fl_grip, free_space);
    assert!(matches!(harness.state().ws.root, DockNode::Empty));
    assert_eq!(harness.state().ws.floating.len(), 1);
    let after_pos = harness.state().ws.floating[0].pos;
    assert!(
        (after_pos[0] - before_pos[0]).abs() > 10.0 || (after_pos[1] - before_pos[1]).abs() > 10.0,
        "expected floating window to move via grip drag: before={before_pos:?}, after={after_pos:?}"
    );

    // 4. Double-click the floating group's grip -> re-docks back into empty root preserving tabs & active=3.
    let fl_grip_after = Pos2::new(after_pos[0] + fl_size[0] - 18.0, after_pos[1] + 14.0);
    double_click_at(&mut harness, fl_grip_after);
    assert!(harness.state().ws.floating.is_empty());
    assert!(matches!(
        harness.state().ws.root,
        DockNode::Leaf { ref tabs, active: 3, .. } if tabs.len() == 4
    ));
}

#[test]
fn dock_area_grip_drag_split_merge_tab_bar_insert_and_tear_off() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);
    let leaf1 = ws.first_leaf_id().expect("leaf1");
    let leaf2 = ws
        .split_leaf(
            leaf1,
            DropZone::Right,
            0.5,
            vec![TestTab::Inspector, TestTab::Console],
        )
        .expect("leaf2");
    assert!(ws.set_active_tab(leaf2, 1)); // Console active in leaf2

    let mut harness = Harness::builder()
        .with_size(Vec2::new(900.0, 500.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(50))
                    .show(ui, |ui| {
                        st.dock_rect = ui.available_rect_before_wrap();
                        DockArea::new("grip_drag_dock").show(ui, &mut st.ws, &mut st.viewer);
                    });
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let strip_y = dock_rect.top() + 14.0;
    let leaf2_grip = Pos2::new(dock_rect.right() - 18.0, strip_y);

    // 1. Drag leaf2's grip onto leaf2's own body -> safe no-op.
    let leaf2_body = Pos2::new(dock_rect.right() - 60.0, dock_rect.center().y);
    drag_between(&mut harness, leaf2_grip, leaf2_body);
    assert!(matches!(
        harness.state().ws.root,
        DockNode::Split {
            axis: SplitAxis::Horizontal,
            ..
        }
    ));

    // 2. Drag leaf2's grip onto leaf1's Bottom edge -> vertical split preserving [Inspector, Console], active=1.
    let leaf1_bottom = Pos2::new(dock_rect.left() + 120.0, dock_rect.bottom() - 20.0);
    drag_between(&mut harness, leaf2_grip, leaf1_bottom);
    match &harness.state().ws.root {
        DockNode::Split {
            axis: SplitAxis::Vertical,
            first,
            second,
            ..
        } => {
            assert!(matches!(
                first.as_ref(),
                DockNode::Leaf { tabs, .. }
                    if tabs == &[TestTab::Spectrum, TestTab::Spectrogram]
            ));
            assert!(matches!(
                second.as_ref(),
                DockNode::Leaf { tabs, active: 1, .. }
                    if tabs == &[TestTab::Inspector, TestTab::Console]
            ));
        }
        other => panic!("expected Vertical split after grip drag to Bottom, got {other:?}"),
    }

    // 3. Drag bottom leaf's grip outside dock_rect -> floats entire [Inspector, Console] group with active=1.
    let bottom_grip = Pos2::new(dock_rect.right() - 18.0, dock_rect.center().y + 15.0);
    let outside = Pos2::new(10.0, 10.0);
    drag_between(&mut harness, bottom_grip, outside);
    assert_eq!(harness.state().ws.floating.len(), 1);
    assert_eq!(
        harness.state().ws.floating[0].tabs,
        vec![TestTab::Inspector, TestTab::Console]
    );
    assert_eq!(harness.state().ws.floating[0].active, 1);

    // 4. Drag floating group's grip onto docked leaf's tab strip at index 0 -> inserts both tabs in order, active=1 (Console).
    let fl_pos = harness.state().ws.floating[0].pos;
    let fl_size = harness.state().ws.floating[0].size;
    let fl_grip = Pos2::new(fl_pos[0] + fl_size[0] - 18.0, fl_pos[1] + 14.0);
    let docked_strip_start = Pos2::new(dock_rect.left() + 8.0, strip_y);
    drag_between(&mut harness, fl_grip, docked_strip_start);

    assert!(harness.state().ws.floating.is_empty());
    assert!(
        matches!(
            harness.state().ws.root,
            DockNode::Leaf { ref tabs, active: 1, .. }
                if tabs == &[
                    TestTab::Inspector,
                    TestTab::Console,
                    TestTab::Spectrum,
                    TestTab::Spectrogram
                ]
        ),
        "expected floating group inserted at slot 0 with active=1, got {:?}",
        harness.state().ws.root
    );
}

#[test]
fn dock_area_locked_mode_hides_tab_chrome_and_fills_body() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
        locked: bool,
    }

    let ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);

    let mut harness = Harness::builder()
        .with_size(Vec2::new(600.0, 400.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.dock_rect = ui.available_rect_before_wrap();
                st.viewer.rendered_bodies.clear();
                DockArea::new("locked_dock")
                    .locked(st.locked)
                    .show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
                locked: false,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let unlocked_body = harness.state().viewer.rendered_bodies[0].1;
    assert!(
        ((unlocked_body.top() - dock_rect.top()) - 28.0).abs() <= 1.0,
        "unlocked body should start 28 px below dock top, got top={} dock_top={}",
        unlocked_body.top(),
        dock_rect.top()
    );

    // Switch to locked (SI Mode): body must start at dock top and fill full dock height.
    harness.state_mut().locked = true;
    harness.run();
    let locked_body = harness.state().viewer.rendered_bodies[0].1;
    assert!(
        (locked_body.top() - dock_rect.top()).abs() <= 1.0,
        "locked body should start at dock_top={}, got {}",
        dock_rect.top(),
        locked_body.top()
    );
    assert!(
        (locked_body.height() - dock_rect.height()).abs() <= 1.0,
        "locked body should fill full height {}, got {}",
        dock_rect.height(),
        locked_body.height()
    );
}

#[test]
fn dock_area_native_drag_isolation_mid_gesture_popout_and_return_in_app_clamp() {
    use egui_kittest::kittest::Queryable;

    struct State {
        ws: DockWorkspace<TestTab>,
        interactive: bool,
        body_enabled_in_native: bool,
    }

    struct EnableTrackingViewer {
        inner: TestViewer,
        last_inspector_enabled: bool,
    }

    impl DockTabViewer for EnableTrackingViewer {
        type Tab = TestTab;
        fn title(&mut self, tab: &Self::Tab) -> String {
            self.inner.title(tab)
        }
        fn icon(&mut self, tab: &Self::Tab) -> Option<IconId> {
            self.inner.icon(tab)
        }
        fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
            if *tab == TestTab::Inspector {
                self.last_inspector_enabled = ui.is_enabled();
            }
            self.inner.ui(ui, tab);
        }
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    ws.floating.push(FloatingGroup {
        id: LeafId(10),
        tabs: vec![TestTab::Inspector, TestTab::Console],
        active: 0,
        pos: [140.0, 90.0],
        size: [300.0, 200.0],
        native: false,
    });
    ws.next_leaf_id = 11;

    let mut harness = Harness::builder()
        .with_size(Vec2::new(720.0, 440.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut (State, EnableTrackingViewer)| {
                init_craft_ctx(ui.ctx());
                st.1.inner.rendered_bodies.clear();
                DockArea::new("native_edge_cases_dock")
                    .interactive(st.0.interactive)
                    .show(ui, &mut st.0.ws, &mut st.1);
                st.0.body_enabled_in_native = st.1.last_inspector_enabled;
            },
            (
                State {
                    ws,
                    interactive: true,
                    body_enabled_in_native: true,
                },
                EnableTrackingViewer {
                    inner: TestViewer::new(),
                    last_inspector_enabled: true,
                },
            ),
        );

    // 1. Render in-app first so egui records AreaState at (140, 90).
    harness.run();
    assert!(!harness.state().0.ws.floating[0].native);

    // 2. Start an in-app grip drag on the floating window, then pop it out mid-gesture via
    //    set_floating_native(id, true): stale active_drag must be cleared cleanly.
    let fl_pos = harness.state().0.ws.floating[0].pos;
    let fl_size = harness.state().0.ws.floating[0].size;
    let grip = Pos2::new(fl_pos[0] + fl_size[0] - 18.0, fl_pos[1] + 14.0);
    harness.input_mut().events.push(Event::PointerMoved(grip));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: grip,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(Pos2::new(grip.x + 25.0, grip.y + 15.0)));
    harness.step();

    // Pop out mid-gesture and release pointer over docked root.
    assert!(
        harness
            .state_mut()
            .0
            .ws
            .set_floating_native(LeafId(10), true)
    );
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: Pos2::new(40.0, 200.0),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();
    assert_eq!(
        harness.state().0.ws.floating.len(),
        1,
        "mid-gesture pop-out must clear stale active_drag instead of dropping onto docked leaf"
    );
    assert!(harness.state().0.ws.floating[0].native);

    // 3. Dragging a tab inside the native floating window must NOT trigger main-viewport
    //    active_drag or mutate the docked Spectrum leaf.
    let return_btn_rect = harness.get_by_label("Return to in-app window").rect();
    let native_tab_pos = Pos2::new(return_btn_rect.left() - 60.0, return_btn_rect.center().y);
    drag_between(&mut harness, native_tab_pos, Pos2::new(30.0, 200.0));
    assert_eq!(harness.state().0.ws.floating.len(), 1);
    assert!(matches!(
        harness.state().0.ws.root,
        DockNode::Leaf { ref tabs, .. } if tabs == &[TestTab::Spectrum]
    ));

    // 4. Root modal (`interactive(false)`) must disable the native floating viewport's body UI.
    harness.state_mut().0.interactive = false;
    harness.run();
    assert!(
        !harness.state().0.body_enabled_in_native,
        "interactive(false) must propagate disabled state into native floating body"
    );
    harness.state_mut().0.interactive = true;
    harness.run();
    assert!(harness.state().0.body_enabled_in_native);

    // 5. Simulate off-screen secondary monitor coords & oversized native dimensions, then
    //    click "Return to in-app window": must clamp into main viewport and override stale AreaState!
    harness.state_mut().0.ws.floating[0].pos = [2400.0, 1500.0];
    harness.state_mut().0.ws.floating[0].size = [1400.0, 1000.0];
    harness.get_by_label("Return to in-app window").click();
    harness.run();

    let viewport = harness.ctx.content_rect();
    let returned = &harness.state().0.ws.floating[0];
    assert!(!returned.native);
    assert!(
        returned.size[0] <= viewport.width() + 0.5 && returned.size[1] <= viewport.height() + 0.5,
        "returned size {:?} must be clamped to viewport {:?}",
        returned.size,
        viewport.size()
    );
    assert!(
        returned.pos[0] >= viewport.left() - 0.5
            && returned.pos[0] <= viewport.right() - 40.0
            && returned.pos[1] >= viewport.top() - 0.5
            && returned.pos[1] <= viewport.bottom() - 40.0,
        "returned pos {:?} must be clamped inside viewport {:?}",
        returned.pos,
        viewport
    );
}

#[test]
fn dock_area_native_floating_toggle_context_menu_embedded_and_close_redocks() {
    use egui_kittest::kittest::Queryable;

    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    ws.floating.push(FloatingGroup {
        id: LeafId(10),
        tabs: vec![TestTab::Inspector, TestTab::Console],
        active: 0,
        pos: [120.0, 80.0],
        size: [340.0, 220.0],
        native: false,
    });
    ws.next_leaf_id = 11;

    let mut harness = Harness::builder()
        .with_size(Vec2::new(720.0, 440.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.viewer.rendered_bodies.clear();
                DockArea::new("native_float_dock").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
            },
        );

    harness.run();
    assert!(!harness.state().ws.floating[0].native);

    // 1. Click "Pop out to OS window" button in floating TabStrip -> sets native = true
    //    and renders cleanly in egui_kittest embedded viewport mode.
    harness.get_by_label("Pop out to OS window").click();
    harness.run();
    assert_eq!(harness.state().ws.floating.len(), 1);
    assert!(
        harness.state().ws.floating[0].native,
        "clicking Pop out to OS window button must set native = true"
    );
    assert!(
        harness
            .state()
            .viewer
            .rendered_bodies
            .iter()
            .any(|(t, _)| *t == TestTab::Inspector),
        "native floating group body must still render in embedded viewport mode"
    );

    // 2. Click "Return to in-app window" button -> sets native = false.
    harness.get_by_label("Return to in-app window").click();
    harness.run();
    assert!(
        !harness.state().ws.floating[0].native,
        "clicking Return to in-app window button must set native = false"
    );

    // 3. Right-click floating grip band -> click 2nd row ("Pop out to OS window") -> native = true.
    let find_fg_popup = |ctx: &egui::Context| -> Option<Rect> {
        ctx.memory(|m| {
            m.areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|l| l.order == egui::Order::Foreground)
                .filter_map(|l| m.area_rect(l.id))
                .next()
        })
    };
    let fl_pos = harness.state().ws.floating[0].pos;
    let fl_size = harness.state().ws.floating[0].size;
    right_click_at(
        &mut harness,
        Pos2::new(fl_pos[0] + fl_size[0] - 18.0, fl_pos[1] + 14.0),
    );
    let menu_rect = find_fg_popup(&harness.ctx).expect("floating grip menu should open");
    // Row 0 is "Re-dock Group" (24 px + 2 px spacing), Row 1 is "Pop out to OS window".
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.top() + 38.0),
    );
    assert!(
        harness.state().ws.floating[0].native,
        "Pop out to OS window from grip context menu must set native = true"
    );

    // 4. Right-click native floating grip band (immediately right of the Return button)
    //    -> click 2nd row ("Return to in-app window") -> native = false.
    let return_btn_rect = harness.get_by_label("Return to in-app window").rect();
    right_click_at(
        &mut harness,
        Pos2::new(return_btn_rect.right() + 18.0, return_btn_rect.center().y),
    );
    let menu_rect = find_fg_popup(&harness.ctx).expect("native grip menu should open");
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.top() + 38.0),
    );
    assert!(
        !harness.state().ws.floating[0].native,
        "Return to in-app window from grip context menu must set native = false"
    );

    // 5. Pop out to native again: in embedded mode, a ROOT viewport close event must NOT
    //    spuriously re-dock the floating group (close_requested is gated on non-embedded OS viewports).
    harness.state_mut().ws.set_floating_native(LeafId(10), true);
    harness.run();
    assert!(harness.state().ws.floating[0].native);

    harness
        .input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    harness.step();
    harness.run();

    assert_eq!(
        harness.state().ws.floating.len(),
        1,
        "ROOT close event in EmbeddedWindow mode must not spuriously re-dock native floating group"
    );
    assert!(harness.state().ws.floating[0].native);

    // 6. Double-clicking the native floating group's grip band re-docks it back into the main workspace.
    let return_btn_rect = harness.get_by_label("Return to in-app window").rect();
    double_click_at(
        &mut harness,
        Pos2::new(return_btn_rect.right() + 18.0, return_btn_rect.center().y),
    );
    assert!(
        harness.state().ws.floating.is_empty(),
        "double-clicking native floating grip band must re-dock the floating group"
    );
    assert!(harness.state().ws.is_panel_open(&TestTab::Inspector));
    assert!(harness.state().ws.is_panel_open(&TestTab::Console));
}

#[test]
fn dock_area_overflow_drag_reorder_uses_visible_start_offset() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    // 5 tabs in a narrow 240 px dock so overflow is active; set active = 4 so visible_start > 0!
    let mut ws = DockWorkspace::new_leaf(vec![
        TestTab::Spectrum,
        TestTab::Spectrogram,
        TestTab::Inspector,
        TestTab::Console,
        TestTab::Log,
    ]);
    let leaf = ws.first_leaf_id().expect("leaf");
    assert!(ws.set_active_tab(leaf, 4));

    let mut harness = Harness::builder()
        .with_size(Vec2::new(260.0, 200.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.dock_rect = ui.available_rect_before_wrap();
                st.viewer.rendered_bodies.clear();
                DockArea::new("overflow_reorder_dock").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let strip_y = dock_rect.top() + 14.0;
    // With ~244 px dock_rect width, grip_reserve=36, overflow=22 => avail=~186 => 3 visible tabs
    // (~62 px each): visible_start = 2, visible tabs = [Inspector (2), Console (3), Log (4)].
    // Log starts around x = left + 124; pick x = left + 140 (well away from its trailing `×`).
    // 1. Self-drag Log slightly within itself -> no-op, order unchanged!
    drag_between(
        &mut harness,
        Pos2::new(dock_rect.left() + 140.0, strip_y),
        Pos2::new(dock_rect.left() + 144.0, strip_y),
    );
    assert!(matches!(
        harness.state().ws.root,
        DockNode::Leaf { ref tabs, .. }
            if tabs == &[
                TestTab::Spectrum,
                TestTab::Spectrogram,
                TestTab::Inspector,
                TestTab::Console,
                TestTab::Log,
            ]
    ));

    // 2. Drag Log (index 4) before the first visible tab Inspector (index 2, ~x=10)
    //    -> must insert at real index 2 (NOT index 0!).
    drag_between(
        &mut harness,
        Pos2::new(dock_rect.left() + 140.0, strip_y),
        Pos2::new(dock_rect.left() + 10.0, strip_y),
    );
    assert!(
        matches!(
            harness.state().ws.root,
            DockNode::Leaf { ref tabs, active: 2, .. }
                if tabs == &[
                    TestTab::Spectrum,
                    TestTab::Spectrogram,
                    TestTab::Log,
                    TestTab::Inspector,
                    TestTab::Console,
                ]
        ),
        "overflow drag reorder must offset by visible_start=2, got {:?}",
        harness.state().ws.root
    );
}

// -----------------------------------------------------------------------
// DockArea headless egui_kittest tests (drag-resize, double-click reset, locked mode)
// -----------------------------------------------------------------------

#[test]
fn dock_area_splitter_drag_resize_and_double_click_reset() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let root_id = ws.first_leaf_id().expect("root");
    let _ = ws.split_leaf(root_id, DropZone::Right, 0.5, vec![TestTab::Inspector]);

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 400.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.dock_rect = ui.available_rect_before_wrap();
                st.viewer.rendered_bodies.clear();
                DockArea::new("test_dock").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();

    let dock_rect = harness.state().dock_rect;
    // Drag splitter from center to +160 px right.
    let start = Pos2::new(dock_rect.center().x.round(), dock_rect.center().y);
    let end = Pos2::new(start.x + 160.0, start.y);
    harness.input_mut().events.push(Event::PointerMoved(start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.input_mut().events.push(Event::PointerMoved(end));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: end,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    let frac_after_drag = match harness.state().ws.root {
        DockNode::Split { fraction, .. } => fraction,
        _ => panic!("expected split"),
    };
    assert!(
        frac_after_drag > 0.65 && frac_after_drag < 0.75,
        "expected fraction ~0.70 after drag, got {frac_after_drag}"
    );

    // Double-click splitter at its new x to reset fraction back to 0.5.
    let new_x = dock_rect
        .width()
        .mul_add(frac_after_drag, dock_rect.left())
        .round();
    double_click_at(&mut harness, Pos2::new(new_x, dock_rect.center().y));

    let frac_after_reset = match harness.state().ws.root {
        DockNode::Split { fraction, .. } => fraction,
        _ => panic!("expected split"),
    };
    assert!(
        (frac_after_reset - 0.5).abs() < 1e-4,
        "expected fraction 0.5 after double-click reset, got {frac_after_reset}"
    );
}

#[test]
fn dock_area_tab_bar_drag_inserts_cross_leaf_at_index_zero() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);
    let leaf1 = ws.first_leaf_id().expect("leaf1");
    let _ = ws.split_leaf(
        leaf1,
        DropZone::Right,
        0.5,
        vec![TestTab::Inspector, TestTab::Console],
    );

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 400.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.dock_rect = ui.available_rect_before_wrap();
                DockArea::new("cross_leaf_strip_dock").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let strip_y = dock_rect.top() + 14.0;

    // Drag leaf 2's first tab ("Inspector") directly onto leaf 1's tab strip before tab 0.
    let start = Pos2::new(dock_rect.center().x + 40.0, strip_y);
    let end = Pos2::new(dock_rect.left() + 8.0, strip_y);

    harness.input_mut().events.push(Event::PointerMoved(start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.input_mut().events.push(Event::PointerMoved(end));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: end,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    match &harness.state().ws.root {
        DockNode::Split { first, second, .. } => {
            assert!(
                matches!(
                    first.as_ref(),
                    DockNode::Leaf { tabs, active: 0, .. }
                        if tabs == &[TestTab::Inspector, TestTab::Spectrum, TestTab::Spectrogram]
                ),
                "expected Inspector inserted at index 0 of leaf 1, got {first:?}"
            );
            assert!(
                matches!(
                    second.as_ref(),
                    DockNode::Leaf { tabs, .. } if tabs == &[TestTab::Console]
                ),
                "expected Console remaining in leaf 2, got {second:?}"
            );
        }
        other => panic!("expected Split after cross-leaf tab-bar insert, got {other:?}"),
    }
}

#[test]
fn dock_area_tab_bar_drag_reorders_within_same_strip() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let ws = DockWorkspace::new_leaf(vec![
        TestTab::Spectrum,
        TestTab::Spectrogram,
        TestTab::Inspector,
    ]);

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 400.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.dock_rect = ui.available_rect_before_wrap();
                DockArea::new("reorder_dock").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let strip_y = dock_rect.top() + 14.0;

    // Drag tab 0 ("Spectrum") horizontally past tab 2 ("Inspector") in the same tab strip.
    let start = Pos2::new(dock_rect.left() + 40.0, strip_y);
    let end = Pos2::new(dock_rect.left() + 480.0, strip_y);

    harness.input_mut().events.push(Event::PointerMoved(start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.input_mut().events.push(Event::PointerMoved(end));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: end,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    assert!(
        matches!(
            harness.state().ws.root,
            DockNode::Leaf { ref tabs, active: 2, .. }
                if tabs == &[TestTab::Spectrogram, TestTab::Inspector, TestTab::Spectrum]
        ),
        "expected [Spectrogram, Inspector, Spectrum] with active=2, got {:?}",
        harness.state().ws.root
    );
}

#[test]
fn dock_area_tear_off_sole_tab_and_redock_into_empty_root() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 500.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(60))
                    .show(ui, |ui| {
                        st.dock_rect = ui.available_rect_before_wrap();
                        DockArea::new("empty_root_redock_dock").show(
                            ui,
                            &mut st.ws,
                            &mut st.viewer,
                        );
                    });
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;

    // 1. Tear off the sole docked tab outside `dock_rect` -> root becomes Empty, 1 floating group.
    let tab_start = Pos2::new(dock_rect.left() + 40.0, dock_rect.top() + 14.0);
    let outside_pos = Pos2::new(10.0, 10.0);

    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(tab_start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: tab_start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(outside_pos));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: outside_pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    assert!(matches!(harness.state().ws.root, DockNode::Empty));
    assert_eq!(harness.state().ws.floating.len(), 1);
    assert_eq!(harness.state().ws.floating[0].tabs, vec![TestTab::Spectrum]);

    // 2. Drag the floating tab back over the empty root (`dock_rect.center()`) -> re-docks!
    let float_pos = harness.state().ws.floating[0].pos;
    let float_tab_start = Pos2::new(float_pos[0] + 40.0, float_pos[1] + 14.0);
    let redock_pos = dock_rect.center();

    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(float_tab_start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: float_tab_start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(redock_pos));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: redock_pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();

    assert!(
        harness.state().ws.floating.is_empty(),
        "floating group should be empty after re-docking into empty root"
    );
    assert!(matches!(
        harness.state().ws.root,
        DockNode::Leaf { ref tabs, .. } if tabs == &[TestTab::Spectrum]
    ));
}

#[test]
fn dock_area_three_and_four_column_both_sides_collapsed_preserves_all_center_columns() {
    use egui_kittest::kittest::Queryable;

    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
    }

    // Build a 4-column horizontal layout:
    // root = Horizontal(Horizontal(Console, Spectrum), Horizontal(Spectrogram, Inspector))
    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let l_spec = ws.first_leaf_id().unwrap();
    let l_insp = ws
        .split_leaf(l_spec, DropZone::Right, 0.5, vec![TestTab::Inspector])
        .unwrap();
    let _l_left = ws
        .split_leaf(l_spec, DropZone::Left, 0.25, vec![TestTab::Console])
        .unwrap();
    let _l_mid_right = ws
        .split_leaf(l_insp, DropZone::Left, 0.5, vec![TestTab::Spectrogram])
        .unwrap();
    ws.focused_leaf = Some(l_spec);

    assert!(ws.has_collapsible_left());
    assert!(ws.has_collapsible_right());
    assert!(ws.has_distinct_center());

    ws.set_collapsed_left(true);
    ws.set_collapsed_right(true);
    assert!(ws.collapsed_left && ws.collapsed_right);

    let mut harness = Harness::builder()
        .with_size(Vec2::new(960.0, 500.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.viewer.rendered_bodies.clear();
                DockArea::new("four_col_collapse_test").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
            },
        );
    harness.run();

    // Both center columns (Spectrum AND Spectrogram) must render!
    let rendered: Vec<TestTab> = harness
        .state()
        .viewer
        .rendered_bodies
        .iter()
        .map(|(t, _)| *t)
        .collect();
    assert!(
        rendered.contains(&TestTab::Spectrum),
        "Inner-left column Spectrum must render, got {rendered:?}"
    );
    assert!(
        rendered.contains(&TestTab::Spectrogram),
        "Inner-right column Spectrogram must render when both outer columns collapse, got {rendered:?}"
    );
    assert!(!rendered.contains(&TestTab::Console));
    assert!(!rendered.contains(&TestTab::Inspector));

    // Distinct expand labels exist for left and right strips.
    assert!(harness.query_by_label("Expand left panel").is_some());
    assert!(harness.query_by_label("Expand right panel").is_some());

    // Also verify 3-column (both sides collapsed leaves single center).
    let mut ws3 = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let c = ws3.first_leaf_id().unwrap();
    let _r = ws3.split_leaf(c, DropZone::Right, 0.75, vec![TestTab::Inspector]);
    let _l = ws3.split_leaf(c, DropZone::Left, 0.25, vec![TestTab::Console]);
    ws3.set_collapsed_left(true);
    ws3.set_collapsed_right(true);
    harness.state_mut().ws = ws3;
    harness.run();
    let rendered3: Vec<TestTab> = harness
        .state()
        .viewer
        .rendered_bodies
        .iter()
        .map(|(t, _)| *t)
        .collect();
    assert_eq!(rendered3, vec![TestTab::Spectrum]);
}

#[test]
fn dock_context_menu_close_tab_over_x_float_group_redock_from_grip_and_non_interactive() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        interactive: bool,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Inspector]);
    let left_leaf = ws.first_leaf_id().expect("left leaf");
    let _right_leaf = ws
        .split_leaf(left_leaf, DropZone::Right, 0.5, vec![TestTab::Console])
        .expect("right leaf");
    // Focus is on right_leaf; left_leaf is unfocused.

    let mut harness = Harness::builder()
        .with_size(Vec2::new(640.0, 360.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.dock_rect = ui.available_rect_before_wrap();
                st.viewer.rendered_bodies.clear();
                DockArea::new("ctx_extra_dock")
                    .interactive(st.interactive)
                    .show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                interactive: true,
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let strip_y = dock_rect.top() + 14.0;

    let find_fg_popup = |ctx: &egui::Context| -> Option<Rect> {
        ctx.memory(|m| {
            m.areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|l| l.order == egui::Order::Foreground)
                .filter_map(|l| m.area_rect(l.id))
                .next()
        })
    };

    // 1. Right-click directly over Spectrum's close `×` on the unfocused left leaf -> click "Close".
    //    Spectrum tab is ~96 px wide, so its `×` is around x = dock_rect.left() + 82.
    right_click_at(&mut harness, Pos2::new(dock_rect.left() + 82.0, strip_y));
    let menu_rect = find_fg_popup(&harness.ctx)
        .expect("right-clicking over × on unfocused leaf must open context menu");
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.top() + 14.0),
    );
    assert!(
        !harness.state().ws.is_panel_open(&TestTab::Spectrum),
        "Close from tab context menu must close Spectrum"
    );

    // 2. Right-click right leaf's grip band -> click "Float Group" (top row).
    right_click_at(&mut harness, Pos2::new(dock_rect.right() - 18.0, strip_y));
    let menu_rect = find_fg_popup(&harness.ctx).expect("grip context menu should open");
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.top() + 14.0),
    );
    assert_eq!(harness.state().ws.floating.len(), 1);
    assert_eq!(harness.state().ws.floating[0].tabs, vec![TestTab::Console]);

    // 3. Right-click floating group's grip band -> click "Re-dock Group" (top row).
    let fl_pos = harness.state().ws.floating[0].pos;
    let fl_size = harness.state().ws.floating[0].size;
    right_click_at(
        &mut harness,
        Pos2::new(fl_pos[0] + fl_size[0] - 18.0, fl_pos[1] + 14.0),
    );
    let menu_rect = find_fg_popup(&harness.ctx).expect("floating grip context menu should open");
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.top() + 14.0),
    );
    assert!(
        harness.state().ws.floating.is_empty(),
        "Re-dock Group from floating grip menu must re-dock group"
    );

    // 4. interactive(false) suppresses context menus.
    harness.state_mut().interactive = false;
    harness.run();
    right_click_at(&mut harness, Pos2::new(dock_rect.left() + 40.0, strip_y));
    assert!(
        find_fg_popup(&harness.ctx).is_none(),
        "interactive(false) must suppress context menus"
    );
}

#[test]
fn dock_splitter_double_click_restores_default_fraction_and_backfill_works() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        dock_rect: Rect,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let root_leaf = ws.first_leaf_id().expect("root leaf");
    ws.split_leaf(root_leaf, DropZone::Right, 0.78, vec![TestTab::Inspector]);

    // Verify split_leaf captured default_fraction = Some(0.78) and simulate user drag to 0.40.
    if let DockNode::Split {
        fraction,
        default_fraction,
        ..
    } = &mut ws.root
    {
        assert_eq!(*default_fraction, Some(0.78));
        *fraction = 0.40;
    } else {
        panic!("expected Split root");
    }

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 500.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.dock_rect = ui.available_rect_before_wrap();
                st.viewer.rendered_bodies.clear();
                DockArea::new("splitter_default_reset_test").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                dock_rect: Rect::NOTHING,
            },
        );
    harness.run();

    let dock_rect = harness.state().dock_rect;
    let splitter_x = dock_rect.width().mul_add(0.40, dock_rect.left()).round();
    double_click_at(&mut harness, Pos2::new(splitter_x, dock_rect.center().y));

    match &harness.state().ws.root {
        DockNode::Split { fraction, .. } => {
            assert!(
                (*fraction - 0.78).abs() < 0.001,
                "double-click should reset to default_fraction 0.78, got {fraction}"
            );
        }
        other => panic!("expected Split root, got {other:?}"),
    }

    // Backfill from a reference workspace fills missing default_fraction without clobbering current fraction.
    let mut legacy = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let l1 = legacy.first_leaf_id().expect("leaf");
    legacy.split_leaf(l1, DropZone::Right, 0.35, vec![TestTab::Inspector]);
    if let DockNode::Split {
        default_fraction, ..
    } = &mut legacy.root
    {
        *default_fraction = None;
    }
    legacy.backfill_default_fractions_from(&harness.state().ws);
    match &legacy.root {
        DockNode::Split {
            fraction,
            default_fraction,
            ..
        } => {
            assert!((*fraction - 0.35).abs() < 0.001);
            assert_eq!(*default_fraction, Some(0.78));
        }
        other => panic!("expected Split root, got {other:?}"),
    }
}

#[test]
fn dock_tab_and_grip_context_menus_respect_closable_and_locked() {
    struct NonClosableSpectrumViewer;

    impl DockTabViewer for NonClosableSpectrumViewer {
        type Tab = TestTab;

        fn title(&mut self, tab: &Self::Tab) -> String {
            format!("{tab:?}")
        }

        fn closable(&self, tab: &Self::Tab) -> bool {
            !matches!(tab, TestTab::Spectrum)
        }

        fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
            ui.label(format!("Body: {tab:?}"));
        }
    }

    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: NonClosableSpectrumViewer,
        locked: bool,
        dock_rect: Rect,
    }

    let ws = DockWorkspace::new_leaf(vec![
        TestTab::Spectrum,
        TestTab::Inspector,
        TestTab::Console,
    ]);

    let mut harness = Harness::builder()
        .with_size(Vec2::new(640.0, 400.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.dock_rect = ui.available_rect_before_wrap();
                DockArea::new("ctx_menu_dock").locked(st.locked).show(
                    ui,
                    &mut st.ws,
                    &mut st.viewer,
                );
            },
            State {
                ws,
                viewer: NonClosableSpectrumViewer,
                locked: false,
                dock_rect: Rect::NOTHING,
            },
        );

    harness.run();
    let dock_rect = harness.state().dock_rect;
    let strip_y = dock_rect.top() + 14.0;

    let find_fg_popup = |ctx: &egui::Context| -> Option<Rect> {
        ctx.memory(|m| {
            m.areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|l| l.order == egui::Order::Foreground)
                .filter_map(|l| m.area_rect(l.id))
                .next()
        })
    };

    // 1. Right-click Inspector (tab 1) -> click "Close Other Tabs" (2nd row after "Close").
    //    Console (closable) must close, while Spectrum (non-closable) MUST stay open!
    let tab1_pos = Pos2::new(dock_rect.left() + 120.0, strip_y);
    right_click_at(&mut harness, tab1_pos);
    let menu_rect = find_fg_popup(&harness.ctx).expect("tab context menu should open");
    // Row 0: Close (~24 px), Row 1: Close Other Tabs (~24 px + 2 px spacing).
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.top() + 38.0),
    );
    assert!(harness.state().ws.is_panel_open(&TestTab::Spectrum));
    assert!(harness.state().ws.is_panel_open(&TestTab::Inspector));
    assert!(
        !harness.state().ws.is_panel_open(&TestTab::Console),
        "Close Other Tabs should close closable Console while preserving non-closable Spectrum"
    );

    // 2. Right-click Inspector (tab 1) -> click "Float Tab" -> tears off Inspector into floating group.
    right_click_at(&mut harness, tab1_pos);
    let menu_rect = find_fg_popup(&harness.ctx).expect("tab context menu should open");
    // Rows: Close (tab1 is closable), Divider, Float Tab, Float Group.
    // Note: Close Other Tabs is omitted because Spectrum is non-closable!
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.top() + 48.0),
    );
    assert_eq!(harness.state().ws.floating.len(), 1);
    assert_eq!(
        harness.state().ws.floating[0].tabs,
        vec![TestTab::Inspector]
    );

    // 3. Right-click floating Inspector tab -> click "Re-dock Group" -> re-docks back into tree.
    let fl_pos = harness.state().ws.floating[0].pos;
    right_click_at(&mut harness, Pos2::new(fl_pos[0] + 40.0, fl_pos[1] + 14.0));
    let menu_rect = find_fg_popup(&harness.ctx).expect("floating tab context menu should open");
    // Rows: Close, Divider, Re-dock Group, Pop out to OS window (bottom row).
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.bottom() - 42.0),
    );
    assert!(
        harness.state().ws.floating.is_empty(),
        "Re-dock Group from floating tab context menu should re-dock group"
    );
    assert!(harness.state().ws.is_panel_open(&TestTab::Inspector));

    // 4. Right-click grip band on Inspector's leaf -> click "Close All Tabs" -> closes Inspector.
    let right_grip = Pos2::new(dock_rect.right() - 18.0, strip_y);
    right_click_at(&mut harness, right_grip);
    let menu_rect = find_fg_popup(&harness.ctx).expect("grip context menu should open");
    // Rows: Float Group, Divider, Close All Tabs (bottom row).
    click_at(
        &mut harness,
        Pos2::new(menu_rect.center().x, menu_rect.bottom() - 16.0),
    );
    assert!(
        !harness.state().ws.is_panel_open(&TestTab::Inspector),
        "Close All Tabs from grip menu should close Inspector"
    );
    assert!(harness.state().ws.is_panel_open(&TestTab::Spectrum));

    // 5. Locked mode suppresses context menus completely.
    harness.state_mut().locked = true;
    harness.run();
    right_click_at(&mut harness, Pos2::new(dock_rect.left() + 40.0, strip_y));
    assert!(
        find_fg_popup(&harness.ctx).is_none(),
        "locked mode must suppress context menus"
    );
}

#[test]
fn floating_resize_edges_escape_cancel_viewport_clamp_and_tab_strip_coexistence() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
        locked: bool,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let _ = ws.focus_or_open(TestTab::Inspector);
    let _ = ws.focus_or_open(TestTab::Console);
    let float_id = ws
        .tear_off_tab(TestTab::Inspector, [200.0, 140.0], [280.0, 200.0])
        .expect("tear off");
    assert!(ws.insert_tab_at(TestTab::Console, float_id, 1));

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.viewer.rendered_bodies.clear();
                DockArea::new("floating_resize_full")
                    .locked(st.locked)
                    .show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
                locked: false,
            },
        );

    harness.run();

    // 1. Clicking a tab at y = top + 14 inside the floating window selects it (not stolen by top resize).
    let pos = harness.state().ws.floating[0].pos;
    click_at(&mut harness, Pos2::new(pos[0] + 30.0, pos[1] + 14.0));
    assert_eq!(
        harness.state().ws.floating[0].active,
        0,
        "clicking floating tab 0 must select it without resize interference"
    );

    // 2. Dragging Top edge upward grows height and moves top upward, clamped at viewport top (>= 0).
    let pos0 = harness.state().ws.floating[0].pos;
    let size0 = harness.state().ws.floating[0].size;
    let top_mid = Pos2::new(size0[0].mul_add(0.5, pos0[0]), pos0[1] + 1.5);
    drag_between(&mut harness, top_mid, Pos2::new(top_mid.x, -40.0));
    let pos1 = harness.state().ws.floating[0].pos;
    let size1 = harness.state().ws.floating[0].size;
    assert!(
        pos1[1] >= 0.0 && pos1[1] <= 2.0,
        "top edge drag must clamp at viewport top, got y={}",
        pos1[1]
    );
    assert!(
        size1[1] > size0[1] + 100.0,
        "top edge drag upward must increase height: {} -> {}",
        size0[1],
        size1[1]
    );

    // 3. Dragging Left edge leftward and Right edge rightward updates pos/size.
    let left_mid = Pos2::new(pos1[0] + 2.0, size1[1].mul_add(0.5, pos1[1]));
    drag_between(
        &mut harness,
        left_mid,
        Pos2::new(left_mid.x - 40.0, left_mid.y),
    );
    let pos2 = harness.state().ws.floating[0].pos;
    let size2 = harness.state().ws.floating[0].size;
    assert!(
        (pos2[0] - (pos1[0] - 40.0)).abs() <= 4.0 && (size2[0] - (size1[0] + 40.0)).abs() <= 4.0,
        "left edge drag should shift left -40 and widen +40: ({pos1:?},{size1:?}) -> ({pos2:?},{size2:?})"
    );

    // 4. Dragging NE corner then pressing Escape cancels resize and restores pre-drag geometry.
    let ne_start = Pos2::new(pos2[0] + size2[0] - 3.0, pos2[1] + 2.0);
    let ne_mid = Pos2::new(ne_start.x + 60.0, ne_start.y + 40.0);
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(ne_start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: ne_start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.input_mut().events.push(Event::PointerMoved(ne_mid));
    harness.step();
    harness.key_press(Key::Escape);
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: ne_mid,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();
    let pos3 = harness.state().ws.floating[0].pos;
    let size3 = harness.state().ws.floating[0].size;
    assert!(
        (pos3[0] - pos2[0]).abs() <= 2.0
            && (pos3[1] - pos2[1]).abs() <= 2.0
            && (size3[0] - size2[0]).abs() <= 2.0
            && (size3[1] - size2[1]).abs() <= 2.0,
        "Escape mid-resize must restore geometry ({pos2:?},{size2:?}), got ({pos3:?},{size3:?})"
    );

    // 5. Dragging floating grip band still works cleanly (not stolen by NE resize) and
    //    re-docks the floating group into the underlying docked leaf on drop.
    let grip_pos = Pos2::new(pos3[0] + size3[0] - 18.0, pos3[1] + 14.0);
    let target_grip = Pos2::new(grip_pos.x + 80.0, grip_pos.y + 80.0);
    drag_between(&mut harness, grip_pos, target_grip);
    assert!(
        harness.state().ws.floating.is_empty(),
        "dragging floating grip onto docked leaf must still work cleanly (not stolen by NE resize)"
    );

    // 6. Stale ActiveResize cleanup when a floating group is locked or removed mid-resize.
    let _ = harness
        .state_mut()
        .ws
        .tear_off_tab(TestTab::Inspector, [180.0, 120.0], [260.0, 180.0])
        .expect("tear off for stale resize check");
    harness.run();
    let pos4 = harness.state().ws.floating[0].pos;
    let size4 = harness.state().ws.floating[0].size;
    let sw_start = Pos2::new(pos4[0] + 3.0, pos4[1] + size4[1] - 3.0);
    harness
        .input_mut()
        .events
        .push(Event::PointerMoved(sw_start));
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: sw_start,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.state_mut().locked = true;
    harness.step();
    harness.state_mut().locked = false;
    harness.state_mut().ws.floating.clear();
    harness.step();
    harness.input_mut().events.push(Event::PointerButton {
        pos: sw_start,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();
}

#[test]
fn floating_window_edge_and_corner_resize_with_min_clamp() {
    struct State {
        ws: DockWorkspace<TestTab>,
        viewer: TestViewer,
    }

    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let _ = ws.focus_or_open(TestTab::Inspector);
    let _ = ws
        .tear_off_tab(TestTab::Inspector, [120.0, 80.0], [280.0, 200.0])
        .expect("tear off");

    let mut harness = Harness::builder()
        .with_size(Vec2::new(800.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                init_craft_ctx(ui.ctx());
                st.viewer.rendered_bodies.clear();
                DockArea::new("floating_resize_test").show(ui, &mut st.ws, &mut st.viewer);
            },
            State {
                ws,
                viewer: TestViewer::new(),
            },
        );

    harness.run();

    // 1. Drag bottom-right (SE) corner outward by (+80, +60).
    let pos0 = harness.state().ws.floating[0].pos;
    let size0 = harness.state().ws.floating[0].size;
    let se_start = Pos2::new(pos0[0] + size0[0] - 4.0, pos0[1] + size0[1] - 4.0);
    let se_end = Pos2::new(se_start.x + 80.0, se_start.y + 60.0);
    drag_between(&mut harness, se_start, se_end);

    let pos1 = harness.state().ws.floating[0].pos;
    let size1 = harness.state().ws.floating[0].size;
    assert!(
        (pos1[0] - pos0[0]).abs() <= 1.5 && (pos1[1] - pos0[1]).abs() <= 1.5,
        "SE resize should keep top-left anchored: {pos0:?} -> {pos1:?}"
    );
    assert!(
        (size1[0] - (size0[0] + 80.0)).abs() <= 4.0 && (size1[1] - (size0[1] + 60.0)).abs() <= 4.0,
        "SE resize should grow size by ~(+80,+60): {size0:?} -> {size1:?}"
    );

    // 2. Drag top-left (NW) corner inward past min size (200 x 140) -> clamps cleanly without
    //    moving bottom-right corner.
    let right1 = pos1[0] + size1[0];
    let bottom1 = pos1[1] + size1[1];
    let nw_start = Pos2::new(pos1[0] + 4.0, pos1[1] + 4.0);
    let nw_end = Pos2::new(nw_start.x + 300.0, nw_start.y + 250.0);
    drag_between(&mut harness, nw_start, nw_end);

    let pos2 = harness.state().ws.floating[0].pos;
    let size2 = harness.state().ws.floating[0].size;
    assert!(
        (size2[0] - 200.0).abs() <= 2.0 && (size2[1] - 140.0).abs() <= 2.0,
        "NW inward drag must clamp at min size 200x140, got {size2:?}"
    );
    assert!(
        ((pos2[0] + size2[0]) - right1).abs() <= 2.0
            && ((pos2[1] + size2[1]) - bottom1).abs() <= 2.0,
        "NW resize must anchor bottom-right ({right1},{bottom1}), got ({},{})",
        pos2[0] + size2[0],
        pos2[1] + size2[1]
    );
}
