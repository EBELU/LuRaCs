#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]

//! Craft UI component kit, crisp vector icons, and native `DockWorkspace` for LuRaCs.

pub mod bars;
pub mod controls;
pub mod dialog;
pub mod dock;
pub mod icons;
pub mod rail;
pub mod sections;
pub mod tabs;
pub mod widgets;

pub use bars::{Bar, BarKind, StatusPill, StatusReadout};
pub use controls::{CraftSelect, CraftSlider, NumberField};
pub use dialog::{CraftDialog, CraftDialogOutput};
pub use dock::{
    COLLAPSED_STRIP_WIDTH, DEFAULT_FLYOUT_WIDTH, DockArea, DockNode, DockTabViewer, DockWorkspace,
    DropZone, FloatingGroup, LeafId, MAX_FLYOUT_WIDTH, MAX_SPLIT_FRACTION, MIN_FLYOUT_WIDTH,
    MIN_SPLIT_FRACTION, SplitAxis, compass_cells, drop_zone_for_point,
};
pub use icons::{IconId, icon_rect_in, paint_icon};
pub use rail::{RailItem, RailOutput, ToolRail};
pub use sections::{Section, SectionResponse, SectionStack};
pub use tabs::{
    CollapseSide, GripMarks, TabContextAction, TabItem, TabStrip, TabStripOutput,
    compute_tab_insert_slot, paint_tab_insert_bar,
};
pub use widgets::{Badge, BadgeTone, Divider, DividerAxis, IconButton, Segmented};

#[cfg(test)]
mod tests {
    use egui::{Color32, Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};
    use egui_kittest::Harness;
    use luracs_ui_theme::{Brightness, Scheme, apply_tokens_to_ctx, resolve_tokens};
    use serde::{Deserialize, Serialize};

    use super::*;

    fn init_craft_ctx(ctx: &egui::Context) {
        ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
        let tokens = resolve_tokens(Scheme::Flat, Brightness::MediumDark);
        apply_tokens_to_ctx(ctx, &tokens, 13.5);
    }

    fn click_at<S>(harness: &mut Harness<'_, S>, pos: Pos2) {
        harness.input_mut().events.push(Event::PointerMoved(pos));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run();
    }

    fn double_click_at<S>(harness: &mut Harness<'_, S>, pos: Pos2) {
        let mut t = harness.ctx.input(|i| i.time);
        t += 0.05;
        harness.input_mut().time = Some(t);
        harness.input_mut().events.push(Event::PointerMoved(pos));
        harness.step();
        for _ in 0..2 {
            t += 0.04;
            harness.input_mut().time = Some(t);
            harness.input_mut().events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            });
            harness.step();
            t += 0.04;
            harness.input_mut().time = Some(t);
            harness.input_mut().events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            harness.step();
        }
        harness.input_mut().time = None;
        harness.run();
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    enum TestTab {
        Spectrum,
        Spectrogram,
        Inspector,
        Console,
        Log,
    }

    struct TestViewer {
        rendered_bodies: Vec<(TestTab, Rect)>,
    }

    impl TestViewer {
        const fn new() -> Self {
            Self {
                rendered_bodies: Vec::new(),
            }
        }
    }

    impl DockTabViewer for TestViewer {
        type Tab = TestTab;

        fn title(&mut self, tab: &Self::Tab) -> String {
            match tab {
                TestTab::Spectrum => "Spectrum".to_owned(),
                TestTab::Spectrogram => "Spectrogram".to_owned(),
                TestTab::Inspector => "Inspector".to_owned(),
                TestTab::Console => "Console".to_owned(),
                TestTab::Log => "Log".to_owned(),
            }
        }

        fn icon(&mut self, tab: &Self::Tab) -> Option<IconId> {
            Some(match tab {
                TestTab::Spectrum => IconId::LineChart,
                TestTab::Spectrogram => IconId::Grid,
                TestTab::Inspector => IconId::Inspector,
                TestTab::Console => IconId::Console,
                TestTab::Log => IconId::Log,
            })
        }

        fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
            self.rendered_bodies
                .push((*tab, ui.available_rect_before_wrap()));
            ui.label(format!("Body: {tab:?}"));
        }
    }

    // -----------------------------------------------------------------------
    // Vector icons
    // -----------------------------------------------------------------------

    #[test]
    fn all_icons_paint_cleanly_with_tofu_policy() {
        let mut harness = Harness::builder()
            .with_size(Vec2::new(640.0, 240.0))
            .with_accessibility_check(false)
            .build_ui(|ui| {
                init_craft_ctx(ui.ctx());
                ui.horizontal_wrapped(|ui| {
                    for icon in IconId::ALL {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::splat(24.0), egui::Sense::hover());
                        paint_icon(ui.painter(), rect, icon, Color32::WHITE);
                    }
                });
            });
        harness.run();
        assert_eq!(IconId::ALL.len(), 45);
    }

    // -----------------------------------------------------------------------
    // Widgets, Bars, Rail, Sections, Tabs, Dialog
    // -----------------------------------------------------------------------

    #[test]
    fn widgets_segmented_and_icon_button_interact() {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum Mode {
            A,
            B,
        }
        struct State {
            clicks: usize,
            mode: Mode,
            seg_rect: Rect,
            btn_rect: Rect,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(400.0, 160.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    ui.horizontal(|ui| {
                        let resp = IconButton::new(IconId::Play)
                            .label("Run")
                            .accent(true)
                            .tooltip("Start acquisition")
                            .show(ui);
                        st.btn_rect = resp.rect;
                        if resp.clicked() {
                            st.clicks += 1;
                        }

                        let seg_resp = Segmented::new("mode_seg").show(
                            ui,
                            &mut st.mode,
                            &[(Mode::A, "Linear"), (Mode::B, "Log")],
                        );
                        st.seg_rect = seg_resp.rect;

                        Badge::new("Live").tone(BadgeTone::Success).show(ui);
                        Divider::vertical().show(ui);
                        Badge::new("Warn").tone(BadgeTone::Warning).show(ui);
                    });
                },
                State {
                    clicks: 0,
                    mode: Mode::A,
                    seg_rect: Rect::NOTHING,
                    btn_rect: Rect::NOTHING,
                },
            );

        harness.run();
        let btn_center = harness.state().btn_rect.center();
        click_at(&mut harness, btn_center);
        assert_eq!(harness.state().clicks, 1);

        // Click the right half of the segmented control ("Log").
        let seg_rect = harness.state().seg_rect;
        click_at(
            &mut harness,
            Pos2::new(seg_rect.right() - 10.0, seg_rect.center().y),
        );
        assert_eq!(harness.state().mode, Mode::B);
    }

    #[test]
    fn horizontal_divider_inside_vertical_centered_does_not_overflow_right_edge() {
        struct State {
            parent_rect: Rect,
            div_rect: Rect,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(320.0, 120.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    st.parent_rect = ui.available_rect_before_wrap();
                    ui.vertical_centered(|ui| {
                        ui.label("Centered header");
                        st.div_rect = Divider::horizontal().show(ui).rect;
                    });
                },
                State {
                    parent_rect: Rect::NOTHING,
                    div_rect: Rect::NOTHING,
                },
            );

        harness.run();
        let parent = harness.state().parent_rect;
        let div = harness.state().div_rect;
        assert!(
            div.left() >= parent.left() - 0.5 && div.right() <= parent.right() + 0.5,
            "divider rect {div:?} must stay within parent rect {parent:?}"
        );
        assert!(
            (div.height() - 1.0).abs() <= 0.1,
            "horizontal divider should be 1 px tall, got {}",
            div.height()
        );
    }

    #[test]
    fn section_toggles_open_and_closed() {
        struct State {
            header_rect: Rect,
            body_rendered: bool,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(320.0, 200.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    st.body_rendered = false;
                    SectionStack::new("inspector_stack").show(ui, |ui| {
                        let res = Section::new("sec_cal", "Calibration")
                            .default_open(true)
                            .show(ui, |ui| {
                                st.body_rendered = true;
                                ui.label("Polynomial order 2");
                            });
                        st.header_rect = res.header_response.rect;
                    });
                },
                State {
                    header_rect: Rect::NOTHING,
                    body_rendered: false,
                },
            );

        harness.run();
        assert!(harness.state().body_rendered);

        let hdr = harness.state().header_rect.center();
        click_at(&mut harness, hdr);
        assert!(!harness.state().body_rendered);

        click_at(&mut harness, hdr);
        assert!(harness.state().body_rendered);
    }

    #[test]
    fn tool_rail_renders_items_selects_on_click_and_exposes_a11y_labels() {
        use egui_kittest::kittest::Queryable;

        struct State {
            active: String,
            clicked: Vec<String>,
            rail_rect: Rect,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(120.0, 360.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let top = [
                        RailItem::new("library", IconId::Library, "Data Library")
                            .active(st.active == "library"),
                        RailItem::new("detectors", IconId::Crosshair, "Detectors")
                            .active(st.active == "detectors"),
                    ];
                    let bottom = [
                        RailItem::new("settings", IconId::Settings, "Settings")
                            .active(st.active == "settings"),
                    ];
                    let out = ToolRail::new("standalone_rail", &top, &bottom).show(ui);
                    st.rail_rect = out.response.rect;
                    if let Some(id) = out.clicked {
                        st.active.clone_from(&id);
                        st.clicked.push(id);
                    }
                },
                State {
                    active: "library".into(),
                    clicked: Vec::new(),
                    rail_rect: Rect::NOTHING,
                },
            );

        harness.run();
        assert!(
            (harness.state().rail_rect.width() - ToolRail::DEFAULT_WIDTH).abs() <= 1.0,
            "rail width must match DEFAULT_WIDTH: {:?}",
            harness.state().rail_rect
        );
        assert!(harness.query_by_label("Data Library").is_some());
        assert!(harness.query_by_label("Detectors").is_some());
        assert!(harness.query_by_label("Settings").is_some());

        harness.get_by_label("Detectors").click();
        harness.run();
        assert_eq!(harness.state().active, "detectors");
        assert_eq!(harness.state().clicked, vec!["detectors"]);

        harness.get_by_label("Settings").click();
        harness.run();
        assert_eq!(harness.state().active, "settings");
        assert_eq!(harness.state().clicked, vec!["detectors", "settings"]);
    }

    #[test]
    fn tab_strip_selects_and_closes_tabs() {
        struct State {
            active: usize,
            closed: Option<usize>,
            strip_rect: Rect,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(420.0, 60.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let tabs = [
                        TabItem::new("Spectrum").icon(Some(IconId::LineChart)),
                        TabItem::new("Inspector").icon(Some(IconId::Inspector)),
                    ];
                    let out = TabStrip::new("strip", &tabs, st.active)
                        .focused(true)
                        .show(ui);
                    st.strip_rect = out.response.rect;
                    if let Some(sel) = out.selected {
                        st.active = sel;
                    }
                    if out.closed.is_some() {
                        st.closed = out.closed;
                    }
                },
                State {
                    active: 0,
                    closed: None,
                    strip_rect: Rect::NOTHING,
                },
            );

        harness.run();
        // Click second tab (well past the first tab's ~110 px width).
        let y = harness.state().strip_rect.center().y;
        click_at(&mut harness, Pos2::new(150.0, y));
        assert_eq!(harness.state().active, 1);

        // Middle-click the second tab to close it and verify `out.closed == Some(1)`.
        let close_pos = Pos2::new(150.0, y);
        harness.input_mut().events.push(Event::PointerMoved(close_pos));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: close_pos,
            button: PointerButton::Middle,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: close_pos,
            button: PointerButton::Middle,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run();
        assert_eq!(harness.state().closed, Some(1));
    }

    #[test]
    fn craft_dialog_closes_on_escape() {
        struct State {
            open: bool,
            was_closed: bool,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let out = CraftDialog::new("prefs_dialog", "Preferences").show(
                        ui.ctx(),
                        &mut st.open,
                        |ui| {
                            ui.label("Settings body");
                        },
                        |ui| {
                            IconButton::new(IconId::Close).label("Done").show(ui);
                        },
                    );
                    if out.closed {
                        st.was_closed = true;
                    }
                },
                State {
                    open: true,
                    was_closed: false,
                },
            );

        harness.run();
        assert!(harness.state().open);

        harness.key_press(Key::Escape);
        harness.run();
        assert!(!harness.state().open);
        assert!(harness.state().was_closed);
    }

    // -----------------------------------------------------------------------
    // DockWorkspace unit tests
    // -----------------------------------------------------------------------

    #[test]
    fn dock_workspace_split_focus_dedup_remove_and_prune() {
        let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
        let root_id = ws.first_leaf_id().expect("root leaf");

        // Split right with Inspector.
        let right_id = ws
            .split_leaf(root_id, DropZone::Right, 0.72, vec![TestTab::Inspector])
            .expect("split right");
        assert!(ws.is_panel_open(&TestTab::Spectrum));
        assert!(ws.is_panel_open(&TestTab::Inspector));
        assert_eq!(ws.focused_leaf, Some(right_id));
        assert_eq!(ws.focused_tab(), Some(&TestTab::Inspector));

        // focus_or_open deduplicates existing tab.
        assert!(!ws.focus_or_open(TestTab::Spectrum));
        assert_eq!(ws.iter_tabs().len(), 2);
        assert_eq!(ws.focused_leaf, Some(root_id));

        // focus_or_open_in_leaf opens new tab in specified leaf.
        assert!(ws.focus_or_open_in_leaf(TestTab::Console, Some(right_id)));
        assert_eq!(ws.iter_tabs().len(), 3);
        assert!(ws.is_panel_active(&TestTab::Console));
        assert_eq!(
            ws.find_first_leaf_with_any(&[TestTab::Console, TestTab::Log]),
            Some(right_id)
        );

        // Remove both tabs from right_id -> prunes empty leaf and collapses split back to root_id!
        assert!(ws.remove_tab(&TestTab::Console));
        assert!(ws.remove_tab(&TestTab::Inspector));
        assert!(!ws.is_panel_open(&TestTab::Inspector));
        assert!(matches!(ws.root, DockNode::Leaf { id, .. } if id == root_id));
        assert_eq!(ws.focused_leaf, Some(root_id));
    }

    #[test]
    fn dock_workspace_move_tab_all_zones_and_sole_tab_guard() {
        let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
        let left_id = ws.first_leaf_id().expect("left");

        // Sole-tab self-drop is a safe no-op.
        assert!(!ws.move_tab(TestTab::Spectrum, left_id, DropZone::Left));
        assert!(!ws.move_tab(TestTab::Spectrum, left_id, DropZone::Center));
        assert_eq!(ws.iter_tabs().len(), 1);

        // Add Spectrogram and move it to the Bottom of left_id -> vertical split.
        assert!(ws.focus_or_open(TestTab::Spectrogram));
        assert!(ws.move_tab(TestTab::Spectrogram, left_id, DropZone::Bottom));
        assert!(matches!(
            ws.root,
            DockNode::Split {
                axis: SplitAxis::Vertical,
                ..
            }
        ));

        // Move Spectrogram back to Center of left_id -> merges and collapses split!
        assert!(ws.move_tab(TestTab::Spectrogram, left_id, DropZone::Center));
        assert!(matches!(ws.root, DockNode::Leaf { ref tabs, .. } if tabs.len() == 2));

        // Move Spectrogram to Left -> horizontal split with Spectrogram in first.
        assert!(ws.move_tab(TestTab::Spectrogram, left_id, DropZone::Left));
        match &ws.root {
            DockNode::Split {
                axis: SplitAxis::Horizontal,
                first,
                ..
            } => {
                assert!(matches!(
                    first.as_ref(),
                    DockNode::Leaf { tabs, .. } if tabs == &[TestTab::Spectrogram]
                ));
            }
            other => panic!("expected Horizontal split, got {other:?}"),
        }

        // Tear off Spectrogram into a floating group.
        let float_id = ws
            .tear_off_tab(TestTab::Spectrogram, [120.0, 90.0], [360.0, 240.0])
            .expect("tear off");
        assert_eq!(ws.floating.len(), 1);
        assert_eq!(ws.floating[0].id, float_id);
        assert!(ws.is_panel_open(&TestTab::Spectrogram));

        // Re-dock floating tab into left_id (Top).
        assert!(ws.move_tab(TestTab::Spectrogram, left_id, DropZone::Top));
        assert!(ws.floating.is_empty());
        assert!(matches!(
            ws.root,
            DockNode::Split {
                axis: SplitAxis::Vertical,
                ..
            }
        ));
    }

    #[test]
    fn dock_workspace_serde_round_trip_and_fingerprint() {
        let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);
        let root_id = ws.first_leaf_id().expect("root");
        let _ = ws.split_leaf(root_id, DropZone::Right, 0.7, vec![TestTab::Inspector]);
        let fp1 = ws.fingerprint();

        let json = serde_json::to_string(&ws).expect("serialize");
        let round_tripped: DockWorkspace<TestTab> =
            serde_json::from_str(&json).expect("deserialize");
        assert_eq!(ws, round_tripped);
        assert_eq!(fp1, round_tripped.fingerprint());

        // Mutating split fraction changes fingerprint.
        if let DockNode::Split { fraction, .. } = &mut ws.root {
            *fraction = 0.55;
        }
        assert_ne!(fp1, ws.fingerprint());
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
    fn compass_cells_hit_test_before_edge_fallback() {
        let rect = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(400.0, 300.0));
        let cells = compass_cells(rect).expect("400x300 fits compass");
        for (expected_zone, cell_rect) in cells {
            assert_eq!(
                drop_zone_for_point(rect, cell_rect.center()),
                Some(expected_zone),
                "compass cell {expected_zone:?} at {:?} should resolve to itself",
                cell_rect.center()
            );
        }
        // Tiny rect omits compass and still resolves outer edges.
        let tiny = Rect::from_min_size(Pos2::ZERO, Vec2::new(40.0, 40.0));
        assert!(compass_cells(tiny).is_none());
        assert_eq!(
            drop_zone_for_point(tiny, Pos2::new(2.0, 20.0)),
            Some(DropZone::Left)
        );
    }

    #[test]
    fn scoped_sections_with_same_salt_do_not_collide() {
        struct State {
            hdr_a: Rect,
            open_a: bool,
            open_b: bool,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(320.0, 240.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    ui.push_id("panel_a", |ui| {
                        let r = Section::new("same_salt", "Alpha")
                            .default_open(true)
                            .show(ui, |ui| {
                                ui.label("A");
                            });
                        st.hdr_a = r.header_response.rect;
                        st.open_a = r.open;
                    });
                    ui.push_id("panel_b", |ui| {
                        let r = Section::new("same_salt", "Beta")
                            .default_open(true)
                            .show(ui, |ui| {
                                ui.label("B");
                            });
                        st.open_b = r.open;
                    });
                },
                State {
                    hdr_a: Rect::NOTHING,
                    open_a: true,
                    open_b: true,
                },
            );

        harness.run();
        assert!(harness.state().open_a);
        assert!(harness.state().open_b);

        let pos = harness.state().hdr_a.center();
        click_at(&mut harness, pos);
        assert!(!harness.state().open_a);
        assert!(
            harness.state().open_b,
            "second section in separate push_id scope must stay open"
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

        harness.input_mut().events.push(Event::PointerMoved(tab2_start));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: tab2_start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerMoved(right_compass));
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

        harness.input_mut().events.push(Event::PointerMoved(right_tab_start));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: right_tab_start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerMoved(outside_pos));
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
    fn dock_workspace_sanitize_repairs_tampered_state() {
        let mut ws: DockWorkspace<TestTab> = DockWorkspace {
            root: DockNode::Split {
                axis: SplitAxis::Horizontal,
                fraction: f32::NAN,
                default_fraction: Some(f32::INFINITY),
                first: Box::new(DockNode::Leaf {
                    id: LeafId(10),
                    tabs: vec![],
                    active: 3,
                }),
                second: Box::new(DockNode::Split {
                    axis: SplitAxis::Vertical,
                    fraction: 0.99,
                    default_fraction: Some(0.01),
                    first: Box::new(DockNode::Leaf {
                        id: LeafId(42),
                        tabs: vec![TestTab::Spectrum],
                        active: 5,
                    }),
                    second: Box::new(DockNode::Leaf {
                        id: LeafId(12),
                        tabs: vec![TestTab::Inspector],
                        active: 0,
                    }),
                }),
            },
            focused_leaf: Some(LeafId(999)),
            next_leaf_id: 0,
            floating: vec![
                FloatingGroup {
                    id: LeafId(7),
                    tabs: vec![],
                    active: 0,
                    pos: [10.0, 20.0],
                    size: [200.0, 200.0],
                    native: false,
                },
                FloatingGroup {
                    id: LeafId(55),
                    tabs: vec![TestTab::Console],
                    active: 4,
                    pos: [f32::NAN, f32::INFINITY],
                    size: [40.0, f32::NEG_INFINITY],
                    native: false,
                },
            ],
            ..DockWorkspace::default()
        };

        ws.sanitize();

        // Empty leaf pruned; outer split collapsed to inner vertical split with clamped fraction.
        match &ws.root {
            DockNode::Split {
                axis: SplitAxis::Vertical,
                fraction,
                first,
                ..
            } => {
                assert!((*fraction - MAX_SPLIT_FRACTION).abs() < 1e-6);
                assert!(matches!(
                    first.as_ref(),
                    DockNode::Leaf { active: 0, .. }
                ));
            }
            other => panic!("expected sanitized Vertical split, got {other:?}"),
        }

        // Empty floating group pruned; remaining floating group clamped.
        assert_eq!(ws.floating.len(), 1);
        assert_eq!(ws.floating[0].id, LeafId(55));
        assert_eq!(ws.floating[0].active, 0);
        assert_eq!(ws.floating[0].pos, [0.0, 0.0]);
        assert!(ws.floating[0].size[0] >= 120.0);
        assert!(ws.floating[0].size[1] >= 120.0);

        // next_leaf_id strictly exceeds max existing LeafId (55).
        assert!(ws.next_leaf_id > 55);
        // focus repaired to an existing leaf.
        assert_eq!(ws.focused_leaf, Some(LeafId(42)));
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

        harness.input_mut().events.push(Event::PointerMoved(tab_start));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: tab_start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerMoved(outside_pos));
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
        harness.input_mut().events.push(Event::PointerMoved(redock_pos));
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

    // -----------------------------------------------------------------------
    // Tab-bar drag reordering & cross-leaf insertion tests
    // -----------------------------------------------------------------------

    #[test]
    fn compute_tab_insert_slot_resolves_gaps_and_empty_strip() {
        let strip = Rect::from_min_size(Pos2::new(10.0, 0.0), Vec2::new(300.0, 28.0));
        assert_eq!(compute_tab_insert_slot(strip, &[], 50.0), (0, 14.0));

        let tabs = [
            Rect::from_min_size(Pos2::new(10.0, 0.0), Vec2::new(80.0, 28.0)), // center 50
            Rect::from_min_size(Pos2::new(90.0, 0.0), Vec2::new(80.0, 28.0)), // center 130
            Rect::from_min_size(Pos2::new(170.0, 0.0), Vec2::new(80.0, 28.0)), // center 210
        ];
        assert_eq!(compute_tab_insert_slot(strip, &tabs, 25.0), (0, 10.0));
        assert_eq!(compute_tab_insert_slot(strip, &tabs, 60.0), (1, 90.0));
        assert_eq!(compute_tab_insert_slot(strip, &tabs, 150.0), (2, 170.0));
        assert_eq!(compute_tab_insert_slot(strip, &tabs, 240.0), (3, 250.0));
    }

    #[test]
    fn dock_workspace_insert_tab_at_same_leaf_cross_leaf_and_floating() {
        let mut ws = DockWorkspace::new_leaf(vec![
            TestTab::Spectrum,
            TestTab::Spectrogram,
            TestTab::Inspector,
        ]);
        let leaf1 = ws.first_leaf_id().expect("leaf1");

        // Same-slot no-ops for index 1 (Spectrogram): slots 1 and 2 keep it in place.
        assert!(!ws.insert_tab_at(TestTab::Spectrogram, leaf1, 1));
        assert!(!ws.insert_tab_at(TestTab::Spectrogram, leaf1, 2));

        // Same-leaf reorder left -> right: [Spectrum, Spectrogram, Inspector] -> [Spectrogram, Inspector, Spectrum].
        assert!(ws.insert_tab_at(TestTab::Spectrum, leaf1, 3));
        assert!(matches!(
            ws.root,
            DockNode::Leaf { ref tabs, active: 2, .. }
                if tabs == &[TestTab::Spectrogram, TestTab::Inspector, TestTab::Spectrum]
        ));
        assert_eq!(ws.focused_leaf, Some(leaf1));

        // Same-leaf reorder right -> left (to index 0): back to [Spectrum, Spectrogram, Inspector].
        assert!(ws.insert_tab_at(TestTab::Spectrum, leaf1, 0));
        assert!(matches!(
            ws.root,
            DockNode::Leaf { ref tabs, active: 0, .. }
                if tabs == &[TestTab::Spectrum, TestTab::Spectrogram, TestTab::Inspector]
        ));

        // Same-leaf reorder right -> middle: Inspector (idx 2) to idx 1 -> [Spectrum, Inspector, Spectrogram].
        assert!(ws.insert_tab_at(TestTab::Inspector, leaf1, 1));
        assert!(matches!(
            ws.root,
            DockNode::Leaf { ref tabs, active: 1, .. }
                if tabs == &[TestTab::Spectrum, TestTab::Inspector, TestTab::Spectrogram]
        ));

        // Split right to create leaf2 with [Console, Log].
        let leaf2 = ws
            .split_leaf(
                leaf1,
                DropZone::Right,
                0.5,
                vec![TestTab::Console, TestTab::Log],
            )
            .expect("split right");
        assert_eq!(ws.focused_leaf, Some(leaf2));

        // Cross-leaf insert at index 0 of leaf1: Console -> [Console, Spectrum, Inspector, Spectrogram].
        assert!(ws.insert_tab_at(TestTab::Console, leaf1, 0));
        match &ws.root {
            DockNode::Split { first, second, .. } => {
                assert!(matches!(
                    first.as_ref(),
                    DockNode::Leaf { tabs, active: 0, .. }
                        if tabs == &[
                            TestTab::Console,
                            TestTab::Spectrum,
                            TestTab::Inspector,
                            TestTab::Spectrogram
                        ]
                ));
                assert!(matches!(
                    second.as_ref(),
                    DockNode::Leaf { tabs, .. } if tabs == &[TestTab::Log]
                ));
            }
            other => panic!("expected Split, got {other:?}"),
        }

        // Cross-leaf insert at middle (idx 2) of leaf1: Log moves and leaf2 prunes, collapsing split!
        assert!(ws.insert_tab_at(TestTab::Log, leaf1, 2));
        assert!(matches!(
            ws.root,
            DockNode::Leaf { id, ref tabs, active: 2 }
                if id == leaf1
                    && tabs == &[
                        TestTab::Console,
                        TestTab::Spectrum,
                        TestTab::Log,
                        TestTab::Inspector,
                        TestTab::Spectrogram
                    ]
        ));

        // Non-existent target leaf is a safe no-op.
        assert!(!ws.insert_tab_at(TestTab::Console, LeafId(999), 0));

        // Tear off Console into a floating group.
        let float_id = ws
            .tear_off_tab(TestTab::Console, [40.0, 40.0], [320.0, 240.0])
            .expect("tear off Console");
        assert_eq!(ws.floating.len(), 1);

        // Docked -> floating insertion at index 0: Log joins floating [Log, Console].
        assert!(ws.insert_tab_at(TestTab::Log, float_id, 0));
        assert_eq!(ws.floating[0].tabs, vec![TestTab::Log, TestTab::Console]);
        assert_eq!(ws.floating[0].active, 0);
        assert_eq!(ws.focused_leaf, Some(float_id));

        // Same-floating-group reorder: [Log, Console] -> [Console, Log].
        assert!(ws.insert_tab_at(TestTab::Log, float_id, 2));
        assert_eq!(ws.floating[0].tabs, vec![TestTab::Console, TestTab::Log]);
        assert_eq!(ws.floating[0].active, 1);

        // Floating -> docked insertion at end (idx 99 clamped to len): Console re-docks at end of leaf1.
        assert!(ws.insert_tab_at(TestTab::Console, leaf1, 99));
        assert_eq!(ws.floating[0].tabs, vec![TestTab::Log]);
        assert!(matches!(
            ws.root,
            DockNode::Leaf { ref tabs, active: 3, .. }
                if tabs == &[
                    TestTab::Spectrum,
                    TestTab::Inspector,
                    TestTab::Spectrogram,
                    TestTab::Console
                ]
        ));

        // Floating -> docked insertion of last floating tab prunes the floating group.
        assert!(ws.insert_tab_at(TestTab::Log, leaf1, 1));
        assert!(ws.floating.is_empty());
        assert!(matches!(
            ws.root,
            DockNode::Leaf { ref tabs, active: 1, .. }
                if tabs == &[
                    TestTab::Spectrum,
                    TestTab::Log,
                    TestTab::Inspector,
                    TestTab::Spectrogram,
                    TestTab::Console
                ]
        ));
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
                            DockArea::new("floating_occlude_dock").show(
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
        assert_eq!(harness.state().ws.floating[0].tabs, vec![TestTab::Inspector]);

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

    fn drag_between<S>(harness: &mut Harness<'_, S>, start: Pos2, end: Pos2) {
        harness.input_mut().events.push(Event::PointerMoved(start));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        let mid = Pos2::new(
            start.x.midpoint(end.x),
            start.y.midpoint(end.y),
        );
        harness.input_mut().events.push(Event::PointerMoved(mid));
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
    }

    #[test]
    fn tab_strip_grip_drag_and_double_click() {
        struct State {
            grip_rect: Option<Rect>,
            saw_drag_started: bool,
            last_drag_pos: Option<Pos2>,
            saw_drag_stopped: bool,
            saw_double_click: bool,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(420.0, 60.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let tabs = [
                        TabItem::new("Spectrum").icon(Some(IconId::LineChart)),
                        TabItem::new("Inspector").icon(Some(IconId::Inspector)),
                    ];
                    let out = TabStrip::new("grip_strip", &tabs, 0)
                        .focused(true)
                        .show(ui);
                    st.grip_rect = out.grip_rect;
                    if out.grip_drag_started {
                        st.saw_drag_started = true;
                    }
                    if out.grip_drag_pos.is_some() {
                        st.last_drag_pos = out.grip_drag_pos;
                    }
                    if out.grip_drag_stopped {
                        st.saw_drag_stopped = true;
                    }
                    if out.grip_double_clicked {
                        st.saw_double_click = true;
                    }
                },
                State {
                    grip_rect: None,
                    saw_drag_started: false,
                    last_drag_pos: None,
                    saw_drag_stopped: false,
                    saw_double_click: false,
                },
            );

        harness.run();
        let grip = harness.state().grip_rect.expect("grip_rect should be Some");
        assert!(grip.width() > 8.0);

        let start = grip.center();
        let end = Pos2::new(start.x + 25.0, start.y + 18.0);
        drag_between(&mut harness, start, end);
        assert!(harness.state().saw_drag_started);
        assert!(harness.state().saw_drag_stopped);
        assert_eq!(harness.state().last_drag_pos, Some(end));

        double_click_at(&mut harness, grip.center());
        assert!(harness.state().saw_double_click);
    }

    #[test]
    fn dock_workspace_group_split_merge_insert_float_and_redock() {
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
        assert!(ws.set_active_tab(leaf2, 1)); // Console is active in leaf2

        // Self-drop is a safe no-op.
        assert!(!ws.move_group(leaf2, leaf2, DropZone::Left));
        assert!(!ws.move_group(leaf2, leaf2, DropZone::Center));
        assert!(!ws.insert_group_at(leaf2, leaf2, 0));

        // Move group leaf2 to Bottom of leaf1: splits vertically, preserving order & active=1 (Console).
        assert!(ws.move_group(leaf2, leaf1, DropZone::Bottom));
        let new_bottom_id = match &ws.root {
            DockNode::Split {
                axis: SplitAxis::Vertical,
                first,
                second,
                ..
            } => {
                assert!(matches!(
                    first.as_ref(),
                    DockNode::Leaf { id, tabs, .. }
                        if *id == leaf1 && tabs == &[TestTab::Spectrum, TestTab::Spectrogram]
                ));
                match second.as_ref() {
                    DockNode::Leaf { id, tabs, active } => {
                        assert_eq!(tabs, &[TestTab::Inspector, TestTab::Console]);
                        assert_eq!(*active, 1);
                        *id
                    }
                    other => panic!("expected bottom leaf, got {other:?}"),
                }
            }
            other => panic!("expected vertical split, got {other:?}"),
        };
        assert_eq!(ws.focused_leaf, Some(new_bottom_id));

        // Float the bottom group preserving both tabs and active=1 (Console).
        let float_id = ws
            .float_group(new_bottom_id, [100.0, 80.0], [360.0, 240.0])
            .expect("float_group");
        assert_eq!(ws.floating.len(), 1);
        assert_eq!(
            ws.floating[0].tabs,
            vec![TestTab::Inspector, TestTab::Console]
        );
        assert_eq!(ws.floating[0].active, 1);
        // Floating an already-floating group is a no-op.
        assert!(ws.float_group(float_id, [0.0, 0.0], [200.0, 200.0]).is_none());

        // Insert floating group into leaf1 at slot 1: [Spectrum, Inspector, Console, Spectrogram], active=2 (Console).
        assert!(ws.insert_group_at(float_id, leaf1, 1));
        assert!(ws.floating.is_empty());
        assert!(matches!(
            ws.root,
            DockNode::Leaf { ref tabs, active: 2, .. }
                if tabs == &[
                    TestTab::Spectrum,
                    TestTab::Inspector,
                    TestTab::Console,
                    TestTab::Spectrogram
                ]
        ));

        // Split again, then test Center merge preserving active tab of dragged group.
        let leaf3 = ws
            .split_leaf(leaf1, DropZone::Right, 0.5, vec![TestTab::Log])
            .expect("leaf3");
        // Merge leaf1 (active=2 -> Console) into leaf3 via Center.
        assert!(ws.move_group(leaf1, leaf3, DropZone::Center));
        assert!(matches!(
            ws.root,
            DockNode::Leaf { id, ref tabs, active: 3 }
                if id == leaf3
                    && tabs == &[
                        TestTab::Log,
                        TestTab::Spectrum,
                        TestTab::Inspector,
                        TestTab::Console,
                        TestTab::Spectrogram
                    ]
        ));

        // Float sole remaining leaf -> root becomes Empty; redock_floating_group restores root.
        let sole_float = ws
            .float_group(leaf3, [40.0, 40.0], [400.0, 300.0])
            .expect("float sole leaf");
        assert!(matches!(ws.root, DockNode::Empty));
        assert_eq!(ws.floating.len(), 1);
        assert_eq!(ws.floating[0].active, 3);

        // Serde round-trip while root is empty and floating group is multi-tab.
        let json = serde_json::to_string(&ws).expect("serialize");
        let parsed: DockWorkspace<TestTab> = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, ws);

        // Redock into empty root.
        assert!(ws.redock_floating_group(sole_float));
        assert!(ws.floating.is_empty());
        assert!(matches!(
            ws.root,
            DockNode::Leaf { ref tabs, active: 3, .. } if tabs.len() == 5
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
            (after_pos[0] - before_pos[0]).abs() > 10.0
                || (after_pos[1] - before_pos[1]).abs() > 10.0,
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
    fn tab_strip_non_interactive_hidden_grip_and_narrow_strip_reserve() {
        struct State {
            interactive: bool,
            show_grip: bool,
            many_tabs: bool,
            grip_rect: Option<Rect>,
            strip_rect: Rect,
            saw_drag: bool,
            saw_double_click: bool,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(220.0, 60.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let tabs = if st.many_tabs {
                        vec![
                            TabItem::new("Spectrum"),
                            TabItem::new("Spectrogram"),
                            TabItem::new("Inspector"),
                            TabItem::new("Console"),
                            TabItem::new("Log"),
                            TabItem::new("Calibration"),
                        ]
                    } else {
                        vec![TabItem::new("Spectrum")]
                    };
                    let out = TabStrip::new("gated_strip", &tabs, 0)
                        .interactive(st.interactive)
                        .show_grip(st.show_grip)
                        .show(ui);
                    st.grip_rect = out.grip_rect;
                    st.strip_rect = out.strip_rect;
                    if out.grip_drag_started || out.grip_drag_stopped {
                        st.saw_drag = true;
                    }
                    if out.grip_double_clicked {
                        st.saw_double_click = true;
                    }
                },
                State {
                    interactive: true,
                    show_grip: false,
                    many_tabs: false,
                    grip_rect: None,
                    strip_rect: Rect::NOTHING,
                    saw_drag: false,
                    saw_double_click: false,
                },
            );

        // 1. show_grip(false) hides grip_rect and suppresses drag/double-click.
        harness.run();
        assert!(harness.state().grip_rect.is_none());
        let trailing = Pos2::new(
            harness.state().strip_rect.right() - 12.0,
            harness.state().strip_rect.center().y,
        );
        drag_between(&mut harness, trailing, trailing + Vec2::new(-20.0, 12.0));
        double_click_at(&mut harness, trailing);
        assert!(!harness.state().saw_drag);
        assert!(!harness.state().saw_double_click);

        // 2. interactive(false) + show_grip(true) exposes grip_rect but suppresses drag/double-click.
        harness.state_mut().show_grip = true;
        harness.state_mut().interactive = false;
        harness.run();
        let grip = harness.state().grip_rect.expect("grip_rect visible");
        drag_between(&mut harness, grip.center(), grip.center() + Vec2::new(-15.0, 10.0));
        double_click_at(&mut harness, grip.center());
        assert!(!harness.state().saw_drag);
        assert!(!harness.state().saw_double_click);

        // 3. Narrow strip (220 px) with 6 tabs still preserves >= 36 px for grip handle.
        harness.state_mut().interactive = true;
        harness.state_mut().many_tabs = true;
        harness.run();
        let narrow_grip = harness
            .state()
            .grip_rect
            .expect("grip_rect preserved in narrow multi-tab strip");
        assert!(
            narrow_grip.width() >= 35.5,
            "expected >= 36 px grip reserve, got {}",
            narrow_grip.width()
        );
    }

    #[test]
    fn dock_workspace_group_edge_cases_duplicates_non_empty_redock_and_invalid_ids() {
        let mut ws = DockWorkspace::new_leaf(vec![
            TestTab::Spectrum,
            TestTab::Spectrogram,
            TestTab::Console,
        ]);
        let leaf1 = ws.first_leaf_id().expect("leaf1");
        let missing = LeafId(9999);

        // Invalid LeafId no-ops across all 5 group APIs.
        assert!(!ws.move_group(missing, leaf1, DropZone::Left));
        assert!(!ws.move_group(leaf1, missing, DropZone::Left));
        assert!(!ws.insert_group_at(missing, leaf1, 0));
        assert!(!ws.insert_group_at(leaf1, missing, 0));
        assert!(ws.float_group(missing, [10.0, 10.0], [300.0, 200.0]).is_none());
        assert!(!ws.dock_group_to_empty_root(missing));
        assert!(!ws.redock_floating_group(missing));

        // Duplicate-key active-tab preservation in insert_group_at:
        // target leaf1 has [Spectrum, Spectrogram, Console];
        // floating group has [Spectrogram (active=0, duplicate), Inspector (new)] inserted at index 0.
        // After insert: [Inspector, Spectrum, Spectrogram, Console] -> active must be 2 (Spectrogram)!
        let dup_float_id = LeafId(500);
        ws.floating.push(FloatingGroup {
            id: dup_float_id,
            tabs: vec![TestTab::Spectrogram, TestTab::Inspector],
            active: 0,
            pos: [20.0, 20.0],
            size: [300.0, 200.0],
            native: false,
        });
        ws.next_leaf_id = ws.next_leaf_id.max(501);
        assert!(ws.insert_group_at(dup_float_id, leaf1, 0));
        assert!(
            matches!(
                ws.root,
                DockNode::Leaf { ref tabs, active: 2, .. }
                    if tabs == &[
                        TestTab::Inspector,
                        TestTab::Spectrum,
                        TestTab::Spectrogram,
                        TestTab::Console
                    ]
            ),
            "expected Spectrogram at index 2 to remain active after duplicate-key insert, got {:?}",
            ws.root
        );

        // Float with non-finite/tiny geometry -> sanitized immediately in float_group.
        let leaf2 = ws
            .split_leaf(leaf1, DropZone::Right, 0.5, vec![TestTab::Log])
            .expect("leaf2");
        let fl_id = ws
            .float_group(leaf2, [f32::NAN, f32::INFINITY], [40.0, f32::NAN])
            .expect("float_group");
        let fl = ws.floating.iter().find(|g| g.id == fl_id).expect("floating");
        assert_eq!(fl.pos, [0.0, 0.0]);
        assert_eq!(fl.size, [120.0, 280.0]);

        // insert_group_at into a floating group.
        let leaf3 = ws
            .split_leaf(leaf1, DropZone::Bottom, 0.5, vec![TestTab::Console])
            .expect("leaf3");
        assert!(ws.insert_group_at(leaf3, fl_id, 0));
        let fl = ws.floating.iter().find(|g| g.id == fl_id).expect("floating");
        assert_eq!(fl.tabs, vec![TestTab::Console, TestTab::Log]);
        assert_eq!(fl.active, 0);

        // redock_floating_group when root is non-empty -> splits right preserving tabs & active.
        assert!(ws.redock_floating_group(fl_id));
        assert!(ws.floating.is_empty());
        assert!(matches!(
            ws.root,
            DockNode::Split {
                axis: SplitAxis::Horizontal,
                ref second,
                ..
            } if matches!(
                second.as_ref(),
                DockNode::Leaf { tabs, active: 0, .. }
                    if tabs == &[TestTab::Console, TestTab::Log]
            )
        ));

        // focused_tab() falls back to first floating group when root is Empty and focused_leaf is None.
        let mut float_only: DockWorkspace<TestTab> = DockWorkspace::new();
        float_only.floating.push(FloatingGroup {
            id: LeafId(1),
            tabs: vec![TestTab::Spectrum, TestTab::Log],
            active: 1,
            pos: [10.0, 10.0],
            size: [300.0, 200.0],
            native: false,
        });
        float_only.focused_leaf = None;
        assert_eq!(float_only.focused_tab(), Some(&TestTab::Log));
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
                            DockArea::new("escape_cancel_dock").show(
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

        // 1. Start docked grip drag from leaf2 toward leaf1's bottom, press Escape before release -> no-op.
        let leaf2_grip = Pos2::new(dock_rect.right() - 18.0, strip_y);
        let leaf1_bottom = Pos2::new(dock_rect.left() + 120.0, dock_rect.bottom() - 20.0);
        harness.input_mut().events.push(Event::PointerMoved(leaf2_grip));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: leaf2_grip,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerMoved(leaf1_bottom));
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

        harness.input_mut().events.push(Event::PointerMoved(fl_grip));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: fl_grip,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerMoved(moved_target));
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
                    DockArea::new("splitter_default_reset_test").show(
                        ui,
                        &mut st.ws,
                        &mut st.viewer,
                    );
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

    fn right_click_at<S>(harness: &mut Harness<'_, S>, pos: Pos2) {
        harness.input_mut().events.push(Event::PointerMoved(pos));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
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
            (size1[0] - (size0[0] + 80.0)).abs() <= 4.0
                && (size1[1] - (size0[1] + 60.0)).abs() <= 4.0,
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

    #[test]
    fn tab_strip_overflow_button_opens_menu_and_selects_hidden_tab() {
        struct State {
            active: usize,
            overflow_rect: Option<Rect>,
            grip_rect: Option<Rect>,
            tab_rects: Vec<Rect>,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(260.0, 220.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let tabs = [
                        TabItem::new("Spectrum"),
                        TabItem::new("Spectrogram"),
                        TabItem::new("Inspector"),
                        TabItem::new("Console"),
                        TabItem::new("Log"),
                        TabItem::new("Calibration"),
                    ];
                    let out = TabStrip::new("overflow_strip", &tabs, st.active)
                        .focused(true)
                        .show(ui);
                    st.overflow_rect = out.overflow_rect;
                    st.grip_rect = out.grip_rect;
                    st.tab_rects = out.tab_rects;
                    if let Some(sel) = out.selected {
                        st.active = sel;
                    }
                },
                State {
                    active: 0,
                    overflow_rect: None,
                    grip_rect: None,
                    tab_rects: Vec::new(),
                },
            );

        harness.run();

        let ov = harness
            .state()
            .overflow_rect
            .expect("narrow strip with 6 tabs must show overflow button");
        let grip = harness
            .state()
            .grip_rect
            .expect("strip must still reserve trailing grip band");
        let tab_rects = harness.state().tab_rects.clone();
        assert!(
            tab_rects.len() < 6,
            "expected truncated visible tabs, got {}",
            tab_rects.len()
        );
        // Verify zero overlap: last tab <= overflow <= grip.
        let last_tab = tab_rects.last().expect("at least one visible tab");
        assert!(
            last_tab.right() <= ov.left() + 0.5 && ov.right() <= grip.left() + 0.5,
            "expected tab({last_tab:?}) <= overflow({ov:?}) <= grip({grip:?})"
        );

        // Click overflow button to open popup menu.
        click_at(&mut harness, ov.center());
        let popup_rect = harness
            .ctx
            .memory(|m| {
                m.areas()
                    .visible_layer_ids()
                    .into_iter()
                    .filter(|l| l.order == egui::Order::Foreground)
                    .filter_map(|l| m.area_rect(l.id))
                    .next()
            })
            .expect("overflow menu popup should be open on Foreground layer");

        // Click the last row ("Calibration", index 5) near the bottom of the popup.
        let last_row_pos = Pos2::new(popup_rect.center().x - 20.0, popup_rect.bottom() - 14.0);
        click_at(&mut harness, last_row_pos);
        assert_eq!(
            harness.state().active,
            5,
            "selecting hidden tab 5 from overflow menu must update active index"
        );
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
                    DockArea::new("ctx_menu_dock")
                        .locked(st.locked)
                        .show(ui, &mut st.ws, &mut st.viewer);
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
        assert_eq!(harness.state().ws.floating[0].tabs, vec![TestTab::Inspector]);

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
    fn tab_strip_focused_vs_unfocused_active_accent_distinction() {
        for scheme in [Scheme::Flat, Scheme::Quiet] {
            for brightness in [
                Brightness::Dark,
                Brightness::MediumDark,
                Brightness::MediumLight,
                Brightness::Light,
            ] {
                let tokens = resolve_tokens(scheme, brightness);
                let focused_color = TabStrip::active_accent_color(&tokens, true);
                let unfocused_color = TabStrip::active_accent_color(&tokens, false);
                assert_eq!(focused_color, tokens.colors.accent.accent);
                assert_eq!(unfocused_color, tokens.colors.line.button_edge);
                assert_ne!(
                    focused_color, unfocused_color,
                    "focused and unfocused active-tab top bars must be distinct for {scheme:?}/{brightness:?}"
                );
            }
        }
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
        drag_between(&mut harness, left_mid, Pos2::new(left_mid.x - 40.0, left_mid.y));
        let pos2 = harness.state().ws.floating[0].pos;
        let size2 = harness.state().ws.floating[0].size;
        assert!(
            (pos2[0] - (pos1[0] - 40.0)).abs() <= 4.0 && (size2[0] - (size1[0] + 40.0)).abs() <= 4.0,
            "left edge drag should shift left -40 and widen +40: ({pos1:?},{size1:?}) -> ({pos2:?},{size2:?})"
        );

        // 4. Dragging NE corner then pressing Escape cancels resize and restores pre-drag geometry.
        let ne_start = Pos2::new(pos2[0] + size2[0] - 3.0, pos2[1] + 2.0);
        let ne_mid = Pos2::new(ne_start.x + 60.0, ne_start.y + 40.0);
        harness.input_mut().events.push(Event::PointerMoved(ne_start));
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
        harness.input_mut().events.push(Event::PointerMoved(sw_start));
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
    fn tab_strip_overflow_keeps_active_visible_closes_from_popup_and_respects_non_interactive() {
        struct State {
            tabs: Vec<TabItem>,
            active: usize,
            interactive: bool,
            visible_start: usize,
            tab_rects: Vec<Rect>,
            overflow_rect: Option<Rect>,
            closed: Option<usize>,
        }

        let tabs = vec![
            TabItem::new("Very Long First Tab Title That Wants Max Width"),
            TabItem::new("Alpha"),
            TabItem::new("Beta"),
            TabItem::new("Gamma"),
            TabItem::new("Delta"),
        ];

        let mut harness = Harness::builder()
            .with_size(Vec2::new(240.0, 220.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let out = TabStrip::new("overflow_active_keep", &st.tabs, st.active)
                        .interactive(st.interactive)
                        .focused(true)
                        .show(ui);
                    st.visible_start = out.visible_start;
                    st.tab_rects = out.tab_rects;
                    st.overflow_rect = out.overflow_rect;
                    if let Some(sel) = out.selected {
                        st.active = sel;
                    }
                    if let Some(c) = out.closed {
                        st.closed = Some(c);
                    }
                },
                State {
                    tabs,
                    // Intentionally out-of-bounds active -> clamps to last tab (index 4).
                    active: 99,
                    interactive: true,
                    visible_start: 0,
                    tab_rects: Vec::new(),
                    overflow_rect: None,
                    closed: None,
                },
            );

        harness.run();
        assert!(harness.state().overflow_rect.is_some());
        // Last tab (index 4) MUST be rendered inside tab_rects despite long tab 0!
        let vis_end = harness.state().visible_start + harness.state().tab_rects.len();
        assert_eq!(
            vis_end, 5,
            "clamped active tab (index 4) must be the last visible tab, got range {}..{}",
            harness.state().visible_start,
            vis_end
        );

        // Open overflow popup and click the close `×` button on row 0.
        let ov = harness.state().overflow_rect.unwrap();
        click_at(&mut harness, ov.center());
        let popup_rect = harness
            .ctx
            .memory(|m| {
                m.areas()
                    .visible_layer_ids()
                    .into_iter()
                    .filter(|l| l.order == egui::Order::Foreground)
                    .filter_map(|l| m.area_rect(l.id))
                    .next()
            })
            .expect("overflow popup should open");
        let row0_close = Pos2::new(popup_rect.right() - 16.0, popup_rect.top() + 16.0);
        click_at(&mut harness, row0_close);
        assert_eq!(
            harness.state().closed,
            Some(0),
            "clicking × inside overflow popup must emit closed = Some(0)"
        );

        // Non-interactive mode must not open the overflow popup.
        harness.state_mut().interactive = false;
        harness.run();
        let ov = harness.state().overflow_rect.unwrap();
        click_at(&mut harness, ov.center());
        let fg_open = harness.ctx.memory(|m| {
            m.areas()
                .visible_layer_ids()
                .into_iter()
                .any(|l| l.order == egui::Order::Foreground)
        });
        assert!(!fg_open, "interactive(false) must not open overflow popup");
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
        let menu_rect =
            find_fg_popup(&harness.ctx).expect("floating grip context menu should open");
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
    fn craft_dialog_auto_height_backdrop_isolation_and_close_button() {
        use egui_kittest::kittest::Queryable;

        struct State {
            open: bool,
            closed: bool,
            confirmed: bool,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let out = CraftDialog::new("auto_dialog", "Craft Modal")
                        .auto_height(true)
                        .close_on_backdrop(false)
                        .confirm_on_enter(true)
                        .show(
                            ui.ctx(),
                            &mut st.open,
                            |ui| {
                                ui.label("Short confirmation body.");
                            },
                            |ui| {
                                if ui.button("Confirm").clicked() {
                                    st.confirmed = true;
                                }
                            },
                        );
                    if out.closed {
                        st.closed = true;
                    }
                    if out.confirmed {
                        st.confirmed = true;
                    }
                },
                State {
                    open: true,
                    closed: false,
                    confirmed: false,
                },
            );

        harness.run();
        assert!(harness.state().open);
        assert!(harness.query_by_label("Craft Modal").is_some());

        // Clicking backdrop corner must NOT close when close_on_backdrop(false).
        click_at(&mut harness, Pos2::new(10.0, 10.0));
        assert!(harness.state().open);
        assert!(!harness.state().closed);

        // Header close IconButton ("Close") must close the dialog.
        harness.get_by_label("Close").click();
        harness.run();
        assert!(!harness.state().open);
        assert!(harness.state().closed);
    }

    #[test]
    fn craft_dialog_enter_in_text_edit_surrenders_focus_without_confirming() {
        struct State {
            open: bool,
            text: String,
            confirmed: bool,
            request_focus: bool,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let out = CraftDialog::new("enter_focus_dialog", "Rename")
                        .auto_height(true)
                        .confirm_on_enter(true)
                        .show(
                            ui.ctx(),
                            &mut st.open,
                            |ui| {
                                let resp = ui.text_edit_singleline(&mut st.text);
                                if st.request_focus {
                                    resp.request_focus();
                                    st.request_focus = false;
                                }
                            },
                            |ui| {
                                drop(ui.button("OK"));
                            },
                        );
                    if out.confirmed {
                        st.confirmed = true;
                    }
                },
                State {
                    open: true,
                    text: "sample".to_owned(),
                    confirmed: false,
                    request_focus: true,
                },
            );

        harness.run();
        assert!(
            harness.ctx.egui_wants_keyboard_input(),
            "TextEdit must hold keyboard focus before pressing Enter"
        );

        // First Enter commits/surrenders TextEdit focus and must NOT confirm the dialog.
        harness.key_press(Key::Enter);
        harness.run();
        assert!(
            !harness.state().confirmed,
            "Enter while TextEdit had focus must not confirm CraftDialog on the same frame"
        );
        assert!(
            !harness.ctx.egui_wants_keyboard_input(),
            "TextEdit should have surrendered focus after Enter"
        );

        // Second Enter with no focused text input confirms normally.
        harness.key_press(Key::Enter);
        harness.run();
        assert!(
            harness.state().confirmed,
            "Enter when nothing is focused must confirm CraftDialog"
        );
    }

    #[test]
    fn craft_dialog_non_closable_ignores_escape() {
        struct State {
            open: bool,
            closed: bool,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let out = CraftDialog::new("non_closable_dialog", "Busy")
                        .closable(false)
                        .show(
                            ui.ctx(),
                            &mut st.open,
                            |ui| {
                                ui.label("Working...");
                            },
                            |_| {},
                        );
                    if out.closed {
                        st.closed = true;
                    }
                },
                State {
                    open: true,
                    closed: false,
                },
            );

        harness.run();
        harness.key_press(Key::Escape);
        harness.run();
        assert!(harness.state().open);
        assert!(!harness.state().closed);
    }

    // -----------------------------------------------------------------------
    // Native OS floating windows (Stage 1 #2)
    // -----------------------------------------------------------------------

    #[test]
    fn floating_group_native_default_serde_backcompat_and_fingerprint() {
        let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Inspector]);
        let float_id = ws
            .tear_off_tab(TestTab::Inspector, [100.0, 80.0], [360.0, 240.0])
            .expect("tear off");
        assert!(!ws.floating[0].native, "torn-off group must default to in-app (native=false)");

        // Also check float_group initializes native=false.
        let leaf = ws.first_leaf_id().expect("leaf");
        let float_id2 = ws
            .float_group(leaf, [40.0, 40.0], [320.0, 220.0])
            .expect("float_group");
        assert!(
            !ws.floating
                .iter()
                .find(|g| g.id == float_id2)
                .expect("float2")
                .native
        );

        let fp_in_app = ws.fingerprint();

        // Missing or unchanged id returns false.
        assert!(!ws.set_floating_native(LeafId(9999), true));
        assert!(!ws.set_floating_native(float_id, false));

        // Toggling native to true returns true and changes fingerprint.
        assert!(ws.set_floating_native(float_id, true));
        assert!(ws.floating[0].native);
        let fp_native = ws.fingerprint();
        assert_ne!(
            fp_in_app, fp_native,
            "fingerprint must change when FloatingGroup.native toggles"
        );

        // Toggling back returns true and restores original fingerprint.
        assert!(ws.set_floating_native(float_id, false));
        assert_eq!(ws.fingerprint(), fp_in_app);

        // Serde backwards-compatibility: legacy JSON without `"native"` field deserializes as `false`.
        let legacy_json = r#"{
            "root": "Empty",
            "focused_leaf": 1,
            "next_leaf_id": 2,
            "floating": [{
                "id": 1,
                "tabs": ["Spectrum"],
                "active": 0,
                "pos": [50.0, 60.0],
                "size": [320.0, 200.0]
            }]
        }"#;
        let parsed: DockWorkspace<TestTab> =
            serde_json::from_str(legacy_json).expect("legacy JSON without native field must parse");
        assert_eq!(parsed.floating.len(), 1);
        assert!(
            !parsed.floating[0].native,
            "omitted native field must default to false"
        );
    }

    #[test]
    fn tab_strip_native_toggle_button_layout_and_actions() {
        struct State {
            is_floating: bool,
            is_native: bool,
            interactive: bool,
            last_action: Option<TabContextAction>,
            tab_rects: Vec<Rect>,
            overflow_rect: Option<Rect>,
            native_toggle_rect: Option<Rect>,
            grip_rect: Option<Rect>,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(260.0, 60.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let tabs = [
                        TabItem::new("Spectrum"),
                        TabItem::new("Spectrogram"),
                        TabItem::new("Inspector"),
                        TabItem::new("Console"),
                    ];
                    let out = TabStrip::new("native_toggle_strip", &tabs, 0)
                        .floating(st.is_floating)
                        .native_window(st.is_native)
                        .interactive(st.interactive)
                        .context_menu(true)
                        .show(ui);
                    st.tab_rects = out.tab_rects;
                    st.overflow_rect = out.overflow_rect;
                    st.native_toggle_rect = out.native_toggle_rect;
                    st.grip_rect = out.grip_rect;
                    if out.context_action.is_some() {
                        st.last_action = out.context_action;
                    }
                },
                State {
                    is_floating: false,
                    is_native: false,
                    interactive: true,
                    last_action: None,
                    tab_rects: Vec::new(),
                    overflow_rect: None,
                    native_toggle_rect: None,
                    grip_rect: None,
                },
            );

        // 1. Docked strip: native toggle button must NOT appear.
        harness.run();
        assert!(harness.state().native_toggle_rect.is_none());

        // 2. Floating in-app strip with overflow: tab_rects, overflow_rect, native_toggle_rect,
        //    and grip_rect must all be present and strictly non-overlapping.
        harness.state_mut().is_floating = true;
        harness.run();
        let tab_rects = harness.state().tab_rects.clone();
        let ov_rect = harness
            .state()
            .overflow_rect
            .expect("narrow 4-tab strip should show overflow");
        let nt_rect = harness
            .state()
            .native_toggle_rect
            .expect("floating interactive strip should show native toggle");
        let gr_rect = harness
            .state()
            .grip_rect
            .expect("floating strip should preserve grip band");

        let last_tab_right = tab_rects.last().expect("at least 1 tab").right();
        assert!(
            last_tab_right <= ov_rect.left() + 0.01,
            "tabs ({last_tab_right}) must not overlap overflow ({:?})",
            ov_rect
        );
        assert!(
            ov_rect.right() <= nt_rect.left() + 0.01,
            "overflow ({:?}) must not overlap native toggle ({:?})",
            ov_rect,
            nt_rect
        );
        assert!(
            nt_rect.right() <= gr_rect.left() + 0.01,
            "native toggle ({:?}) must not overlap grip ({:?})",
            nt_rect,
            gr_rect
        );

        // Clicking native toggle when in-app emits PopOutNative.
        click_at(&mut harness, nt_rect.center());
        assert_eq!(
            harness.state().last_action,
            Some(TabContextAction::PopOutNative)
        );

        // 3. When native_window(true), clicking native toggle emits ReturnInApp.
        harness.state_mut().is_native = true;
        harness.state_mut().last_action = None;
        harness.run();
        let nt_rect = harness.state().native_toggle_rect.unwrap();
        click_at(&mut harness, nt_rect.center());
        assert_eq!(
            harness.state().last_action,
            Some(TabContextAction::ReturnInApp)
        );

        // 4. When interactive(false), native toggle button stays visible (no layout jump)
        //    but ignores clicks.
        harness.state_mut().interactive = false;
        harness.state_mut().last_action = None;
        harness.run();
        let nt_rect = harness
            .state()
            .native_toggle_rect
            .expect("native toggle should stay rendered when interactive(false) to avoid layout jump");
        click_at(&mut harness, nt_rect.center());
        assert_eq!(
            harness.state().last_action,
            None,
            "interactive(false) must not emit native toggle actions on click"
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
    fn floating_group_sanitize_preserves_native_flag_while_clamping_geometry() {
        let mut ws = DockWorkspace {
            root: DockNode::Empty,
            focused_leaf: Some(LeafId(1)),
            next_leaf_id: 2,
            floating: vec![FloatingGroup {
                id: LeafId(1),
                tabs: vec![TestTab::Inspector],
                active: 5,
                pos: [f32::NAN, f32::INFINITY],
                size: [30.0, f32::NEG_INFINITY],
                native: true,
            }],
            ..DockWorkspace::default()
        };

        ws.sanitize();

        assert_eq!(ws.floating.len(), 1);
        assert!(
            ws.floating[0].native,
            "sanitize() must preserve FloatingGroup.native = true"
        );
        assert_eq!(ws.floating[0].active, 0);
        assert_eq!(ws.floating[0].pos, [0.0, 0.0]);
        assert_eq!(ws.floating[0].size, [120.0, 280.0]);
    }

    #[test]
    fn tab_strip_floating_narrow_edge_widths_never_overlap() {
        for width in [40.0_f32, 48.0, 64.0, 82.0, 96.0, 104.0, 140.0] {
            struct State {
                tab_rects: Vec<Rect>,
                overflow_rect: Option<Rect>,
                native_toggle_rect: Option<Rect>,
                grip_rect: Option<Rect>,
            }
            let mut harness = Harness::builder()
                .with_size(Vec2::new(width + 16.0, 60.0))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, st: &mut State| {
                        init_craft_ctx(ui.ctx());
                        ui.set_max_width(width);
                        let tabs = [
                            TabItem::new("Spectrum"),
                            TabItem::new("Inspector"),
                            TabItem::new("Console"),
                        ];
                        let out = TabStrip::new("narrow_float_strip", &tabs, 0)
                            .floating(true)
                            .native_window(false)
                            .show(ui);
                        st.tab_rects = out.tab_rects;
                        st.overflow_rect = out.overflow_rect;
                        st.native_toggle_rect = out.native_toggle_rect;
                        st.grip_rect = out.grip_rect;
                    },
                    State {
                        tab_rects: Vec::new(),
                        overflow_rect: None,
                        native_toggle_rect: None,
                        grip_rect: None,
                    },
                );
            harness.run();

            let mut ordered: Vec<Rect> = harness.state().tab_rects.clone();
            if let Some(r) = harness.state().overflow_rect {
                ordered.push(r);
            }
            if let Some(r) = harness.state().native_toggle_rect {
                ordered.push(r);
            }
            if let Some(r) = harness.state().grip_rect {
                ordered.push(r);
            }
            for pair in ordered.windows(2) {
                assert!(
                    pair[0].right() <= pair[1].left() + 0.01,
                    "width={width}: adjacent strip rects overlapped: {:?} vs {:?}",
                    pair[0],
                    pair[1]
                );
            }
        }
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
    fn dock_workspace_collapsed_side_serde_sanitize_and_fingerprint() {
        // 1. Legacy v2 JSON without collapsed/flyout fields deserializes cleanly with defaults.
        let legacy_json = r#"{
            "root": {
                "Split": {
                    "axis": "Horizontal",
                    "fraction": 0.74,
                    "first": { "Leaf": { "id": 1, "tabs": ["Spectrum"], "active": 0 } },
                    "second": { "Leaf": { "id": 2, "tabs": ["Inspector", "Console"], "active": 0 } }
                }
            },
            "focused_leaf": 1,
            "next_leaf_id": 3,
            "floating": []
        }"#;
        let mut ws: DockWorkspace<TestTab> =
            serde_json::from_str(legacy_json).expect("legacy v2 json deserializes");
        assert!(!ws.collapsed_left);
        assert!(!ws.collapsed_right);
        assert_eq!(ws.flyout_width_left, None);
        assert_eq!(ws.flyout_width_right, None);
        assert!(ws.has_collapsible_right());
        assert_eq!(ws.collect_tabs_in_right_branch().len(), 2);

        // 2. Fingerprint tracks collapsed flags and quantized flyout widths.
        let fp_base = ws.fingerprint();
        ws.set_collapsed_right(true);
        assert!(ws.collapsed_right);
        let fp_collapsed = ws.fingerprint();
        assert_ne!(fp_base, fp_collapsed);

        ws.flyout_width_right = Some(340.0);
        let fp_resized = ws.fingerprint();
        assert_ne!(fp_collapsed, fp_resized);

        // 3. Round-trip preserves collapsed & flyout fields.
        let round_trip: DockWorkspace<TestTab> =
            serde_json::from_str(&serde_json::to_string(&ws).expect("serialize"))
                .expect("deserialize");
        assert!(round_trip.collapsed_right);
        assert_eq!(round_trip.flyout_width_right, Some(340.0));

        // 4. focus_or_open on a tab inside a collapsed branch expands that branch.
        assert!(!ws.focus_or_open(TestTab::Console));
        assert!(
            !ws.collapsed_right,
            "focus_or_open must expand collapsed right branch"
        );
        assert!(ws.is_panel_active(&TestTab::Console));

        // 5. sanitize() clamps flyout widths to 220..=560 and clears non-finite values.
        ws.flyout_width_left = Some(100.0);
        ws.flyout_width_right = Some(900.0);
        ws.sanitize();
        assert_eq!(ws.flyout_width_left, Some(MIN_FLYOUT_WIDTH));
        assert_eq!(ws.flyout_width_right, Some(MAX_FLYOUT_WIDTH));

        ws.flyout_width_left = Some(f32::NAN);
        ws.flyout_width_right = Some(f32::INFINITY);
        ws.sanitize();
        assert_eq!(ws.flyout_width_left, None);
        assert_eq!(ws.flyout_width_right, None);

        // Single-leaf workspace clears invalid collapsed flags during sanitize().
        let mut single = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
        single.collapsed_left = true;
        single.collapsed_right = true;
        single.sanitize();
        assert!(!single.collapsed_left);
        assert!(!single.collapsed_right);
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
                    DockArea::new("collapse_left_test")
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
    fn dock_workspace_collapse_edge_cases_focus_migration_and_mutual_exclusion() {
        // 1. 2-column Leaf|Leaf mutual exclusion & focus migration out of collapsed branch.
        let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
        let left_leaf = ws.first_leaf_id().unwrap();
        let right_leaf = ws
            .split_leaf(left_leaf, DropZone::Right, 0.5, vec![TestTab::Inspector])
            .unwrap();
        assert!(ws.has_collapsible_left());
        assert!(ws.has_collapsible_right());
        assert!(!ws.has_distinct_center());

        ws.focused_leaf = Some(right_leaf);
        ws.set_collapsed_right(true);
        assert!(ws.collapsed_right);
        assert!(!ws.collapsed_left);
        assert_eq!(
            ws.focused_leaf,
            Some(left_leaf),
            "collapsing right must move focused_leaf to visible left leaf"
        );

        // Collapsing left in a 2-column workspace must uncollapse right (mutual exclusion).
        ws.set_collapsed_left(true);
        assert!(ws.collapsed_left);
        assert!(!ws.collapsed_right);
        assert_eq!(
            ws.focused_leaf,
            Some(right_leaf),
            "collapsing left must move focused_leaf to visible right leaf"
        );

        // 2. remove_tab emptying a collapsed branch clears its collapsed flag immediately.
        assert!(ws.remove_tab(&TestTab::Spectrum));
        assert!(
            !ws.collapsed_left,
            "remove_tab emptying collapsed left branch must clear collapsed_left"
        );

        // 3. float_group taking a collapsed branch clears its collapsed flag immediately.
        let leaf = ws.first_leaf_id().unwrap();
        let side = ws
            .split_leaf(leaf, DropZone::Right, 0.74, vec![TestTab::Console])
            .unwrap();
        ws.set_collapsed_right(true);
        assert!(ws.collapsed_right);
        assert!(ws.float_group(side, [100.0, 100.0], [300.0, 200.0]).is_some());
        assert!(
            !ws.collapsed_right,
            "float_group removing collapsed right branch must clear collapsed_right"
        );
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
            insp_rect.left() >= dock_rect.left() - 0.5
                && insp_rect.right() <= dock_rect.right() + 0.5,
            "narrow flyout {insp_rect:?} must stay strictly inside dock_rect {dock_rect:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Craft form controls (NumberField, CraftSlider, CraftSelect)
    // -----------------------------------------------------------------------

    #[test]
    fn number_field_scrub_type_commit_cancel_clamp_and_disabled() {
        struct State {
            value: f64,
            enabled: bool,
            changed_count: usize,
            rect: Rect,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(320.0, 120.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    ui.add_enabled_ui(st.enabled, |ui| {
                        let resp = NumberField::new(&mut st.value)
                            .id_salt("nf_energy")
                            .prefix("E₀")
                            .suffix(" keV")
                            .range(0.0..=1000.0)
                            .speed(2.0)
                            .decimals(2)
                            .width(140.0)
                            .show(ui);
                        st.rect = resp.rect;
                        if resp.changed() {
                            st.changed_count += 1;
                        }
                    });
                },
                State {
                    value: 100.0,
                    enabled: true,
                    changed_count: 0,
                    rect: Rect::NOTHING,
                },
            );

        harness.run();
        let center = harness.state().rect.center();

        // 1. Drag-to-scrub right by +25 px at speed 2.0 -> +50.0 -> 150.0.
        let end = Pos2::new(center.x + 25.0, center.y);
        harness.input_mut().events.push(Event::PointerMoved(center));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: center,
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
            (harness.state().value - 150.0).abs() < 1e-6,
            "expected 150.0 after scrub, got {}",
            harness.state().value
        );
        assert!(harness.state().changed_count >= 1);

        // 2. Click-to-type -> type "2000" -> Enter commits and clamps to 1000.0.
        let prev_changes = harness.state().changed_count;
        click_at(&mut harness, center);
        harness
            .input_mut()
            .events
            .push(Event::Text("2000".to_owned()));
        harness.step();
        harness.key_press(Key::Enter);
        harness.run();
        assert!(
            (harness.state().value - 1000.0).abs() < 1e-6,
            "expected clamped 1000.0 after typing 2000, got {}",
            harness.state().value
        );
        assert!(harness.state().changed_count > prev_changes);

        // 3. Click-to-type -> type "42" commits live while typing, then Escape rolls back to 1000.0.
        click_at(&mut harness, center);
        harness.input_mut().events.push(Event::Text("42".to_owned()));
        harness.step();
        assert!(
            (harness.state().value - 42.0).abs() < 1e-6,
            "valid typed text should commit live for Apply on frame 1, got {}",
            harness.state().value
        );
        harness.key_press(Key::Escape);
        harness.run();
        assert!(
            (harness.state().value - 1000.0).abs() < 1e-6,
            "Escape must roll back edit to pre-edit snapshot 1000.0, got {}",
            harness.state().value
        );

        // 4. Disabled state ignores clicks and drags.
        harness.state_mut().enabled = false;
        harness.run();
        click_at(&mut harness, center);
        harness.input_mut().events.push(Event::Text("5".to_owned()));
        harness.step();
        harness.key_press(Key::Enter);
        harness.run();
        assert!(
            (harness.state().value - 1000.0).abs() < 1e-6,
            "disabled NumberField must ignore edits, got {}",
            harness.state().value
        );
    }

    #[test]
    fn craft_slider_click_drag_keyboard_step_and_disabled() {
        struct State {
            value: f64,
            enabled: bool,
            changed_count: usize,
            rect: Rect,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(320.0, 120.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    ui.add_enabled_ui(st.enabled, |ui| {
                        let resp = CraftSlider::new(&mut st.value, 0.0..=100.0)
                            .id_salt("slider_font")
                            .step(5.0)
                            .width(160.0)
                            .suffix(" pt")
                            .a11y_label("Font size")
                            .show(ui);
                        st.rect = resp.rect;
                        if resp.changed() {
                            st.changed_count += 1;
                        }
                    });
                },
                State {
                    value: 20.0,
                    enabled: true,
                    changed_count: 0,
                    rect: Rect::NOTHING,
                },
            );

        harness.run();
        let rect = harness.state().rect;

        // 1. Click center of track -> ~50.0 (snapped to step 5.0).
        click_at(&mut harness, rect.center());
        assert!(
            (harness.state().value - 50.0).abs() < 1e-6,
            "expected 50.0 after center click, got {}",
            harness.state().value
        );
        assert!(harness.state().changed_count >= 1);

        // 2. Keyboard ArrowRight / ArrowLeft steps by 5.0 while focused.
        harness.key_press(Key::ArrowRight);
        harness.run();
        assert!(
            (harness.state().value - 55.0).abs() < 1e-6,
            "expected 55.0 after ArrowRight, got {}",
            harness.state().value
        );
        harness.key_press(Key::ArrowLeft);
        harness.run();
        assert!(
            (harness.state().value - 50.0).abs() < 1e-6,
            "expected 50.0 after ArrowLeft, got {}",
            harness.state().value
        );

        // 3. Drag to past right edge -> clamps cleanly to 100.0.
        let start = rect.center();
        let far_right = Pos2::new(rect.right() + 40.0, start.y);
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
            .push(Event::PointerMoved(far_right));
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: far_right,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run();
        assert!(
            (harness.state().value - 100.0).abs() < 1e-6,
            "expected clamped 100.0 after drag, got {}",
            harness.state().value
        );

        // 4. Disabled state ignores clicks and keyboard input.
        harness.state_mut().enabled = false;
        harness.run();
        click_at(&mut harness, Pos2::new(rect.left() + 8.0, rect.center().y));
        harness.key_press(Key::ArrowLeft);
        harness.run();
        assert!(
            (harness.state().value - 100.0).abs() < 1e-6,
            "disabled CraftSlider must ignore input, got {}",
            harness.state().value
        );
    }

    #[test]
    fn craft_select_opens_popup_selects_option_and_respects_disabled() {
        use egui_kittest::kittest::Queryable;

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Model {
            Linear,
            Quadratic,
            Stepped,
        }

        struct State {
            selected: Model,
            enabled: bool,
            changed_count: usize,
            trigger_rect: Rect,
        }

        let options = [Model::Linear, Model::Quadratic, Model::Stepped];
        let mut harness = Harness::builder()
            .with_size(Vec2::new(320.0, 220.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    ui.add_enabled_ui(st.enabled, |ui| {
                        let resp = CraftSelect::from_slice(
                            ui,
                            "select_bkg_model",
                            &mut st.selected,
                            &options,
                            |m| format!("{m:?}"),
                        );
                        st.trigger_rect = resp.rect;
                        if resp.changed() {
                            st.changed_count += 1;
                        }
                    });
                },
                State {
                    selected: Model::Linear,
                    enabled: true,
                    changed_count: 0,
                    trigger_rect: Rect::NOTHING,
                },
            );

        harness.run();
        assert_eq!(harness.state().selected, Model::Linear);
        assert_eq!(harness.state().changed_count, 0);

        // 1. Open popup via ComboBox role and select "Quadratic".
        harness.get_by_role(egui::Role::ComboBox).click();
        harness.run();
        assert!(
            egui::Popup::is_any_open(&harness.ctx),
            "CraftSelect popup should open on trigger click"
        );

        harness.get_by_label("Quadratic").click();
        harness.run();
        assert_eq!(harness.state().selected, Model::Quadratic);
        assert_eq!(harness.state().changed_count, 1);
        assert!(
            !egui::Popup::is_any_open(&harness.ctx),
            "CraftSelect popup should close after selecting an option"
        );

        // 2. Disabled state does not open popup.
        harness.state_mut().enabled = false;
        harness.run();
        let trigger_center = harness.state().trigger_rect.center();
        click_at(&mut harness, trigger_center);
        assert!(
            !egui::Popup::is_any_open(&harness.ctx),
            "disabled CraftSelect must not open popup"
        );
        assert_eq!(harness.state().selected, Model::Quadratic);
    }

    #[test]
    fn craft_select_large_list_scrolls_and_escape_inside_dialog_closes_only_dropdown() {
        use egui_kittest::kittest::Queryable;

        struct State {
            dialog_open: bool,
            selected: usize,
            popup_rect: Option<Rect>,
        }

        let max_h = 180.0_f32;
        let mut harness = Harness::builder()
            .with_size(Vec2::new(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    st.popup_rect = None;
                    let _ = CraftDialog::new("select_in_dialog", "Preferences").show(
                        ui.ctx(),
                        &mut st.dialog_open,
                        |ui| {
                            CraftSelect::new("long_select", format!("Item {}", st.selected))
                                .max_height(max_h)
                                .show(ui, |ui| {
                                    st.popup_rect = Some(ui.clip_rect());
                                    for i in 0..60 {
                                        CraftSelect::option_value(
                                            ui,
                                            &mut st.selected,
                                            i,
                                            &format!("Item {i}"),
                                        );
                                    }
                                });
                        },
                        |ui| {
                            ui.label("Footer");
                        },
                    );
                },
                State {
                    dialog_open: true,
                    selected: 0,
                    popup_rect: None,
                },
            );

        harness.run();
        assert!(harness.state().dialog_open);

        // Open 60-item CraftSelect inside CraftDialog.
        harness.get_by_role(egui::Role::ComboBox).click();
        harness.run();
        assert!(egui::Popup::is_any_open(&harness.ctx));
        let popup_rect = harness
            .state()
            .popup_rect
            .expect("60-item CraftSelect popup should render");
        assert!(
            popup_rect.height() <= max_h + 16.0,
            "60-item CraftSelect popup height {} must stay bounded by max_height {max_h}",
            popup_rect.height()
        );

        // First Escape closes ONLY the CraftSelect dropdown; CraftDialog must remain open!
        harness.key_press(Key::Escape);
        harness.run();
        assert!(
            !egui::Popup::is_any_open(&harness.ctx),
            "Escape should close the CraftSelect popup"
        );
        assert!(
            harness.state().dialog_open,
            "Escape closing CraftSelect must NOT close enclosing CraftDialog"
        );

        // Second Escape closes CraftDialog.
        harness.key_press(Key::Escape);
        harness.run();
        assert!(
            !harness.state().dialog_open,
            "second Escape should close CraftDialog"
        );
    }

    #[test]
    fn craft_form_controls_scale_height_with_large_typography() {
        struct State {
            num: f64,
            slider: f64,
            sel: usize,
            num_h: f32,
            slider_h: f32,
            sel_h: f32,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(640.0, 240.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let tokens = luracs_ui_theme::resolve_tokens_with_density(
                        Scheme::Flat,
                        Brightness::MediumDark,
                        luracs_ui_theme::Density::Compact,
                    );
                    apply_tokens_to_ctx(ui.ctx(), &tokens, 24.0);
                    st.num_h = NumberField::new(&mut st.num)
                        .speed(1e-6)
                        .show(ui)
                        .rect
                        .height();
                    st.slider_h = CraftSlider::new(&mut st.slider, 0.0..=100.0)
                        .show(ui)
                        .rect
                        .height();
                    st.sel_h = CraftSelect::from_slice(
                        ui,
                        "large_font_sel",
                        &mut st.sel,
                        &[0, 1],
                        |v| format!("Opt {v}"),
                    )
                    .rect
                    .height();
                },
                State {
                    num: 3e-6,
                    slider: 42.5,
                    sel: 0,
                    num_h: 0.0,
                    slider_h: 0.0,
                    sel_h: 0.0,
                },
            );

        harness.run();
        for (name, h) in [
            ("NumberField", harness.state().num_h),
            ("CraftSlider", harness.state().slider_h),
            ("CraftSelect", harness.state().sel_h),
        ] {
            assert!(
                h >= 30.0,
                "{name} height at 24 pt font should be >= 30.0 px (body + 6), got {h}"
            );
        }
    }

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
    fn number_field_live_commit_false_defers_until_enter_or_blur() {
        struct State {
            value: f64,
            changed_count: usize,
            rect: Rect,
        }

        let mut harness = Harness::builder()
            .with_size(Vec2::new(320.0, 120.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    init_craft_ctx(ui.ctx());
                    let resp = NumberField::new(&mut st.value)
                        .id_salt("nf_deferred_commit")
                        .range(5.0..=101.0)
                        .speed(1.0)
                        .fixed_decimals(0)
                        .live_commit(false)
                        .width(120.0)
                        .show(ui);
                    st.rect = resp.rect;
                    if resp.changed() {
                        st.changed_count += 1;
                    }
                },
                State {
                    value: 31.0,
                    changed_count: 0,
                    rect: Rect::NOTHING,
                },
            );

        harness.run();
        let center = harness.state().rect.center();

        // Click to enter text edit mode.
        harness.input_mut().events.push(Event::PointerMoved(center));
        harness.input_mut().events.push(Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run();

        // Type "3" then "0" -> intermediate keystrokes must NOT commit while live_commit is false.
        harness
            .input_mut()
            .events
            .push(Event::Text("3".to_owned()));
        harness.run();
        assert_eq!(harness.state().value, 31.0);
        assert_eq!(harness.state().changed_count, 0);

        harness
            .input_mut()
            .events
            .push(Event::Text("0".to_owned()));
        harness.run();
        assert_eq!(harness.state().value, 31.0);
        assert_eq!(harness.state().changed_count, 0);

        // Press Enter -> commits the complete multi-digit value 30.0 once.
        harness.key_press(Key::Enter);
        harness.run();
        assert_eq!(harness.state().value, 30.0);
        assert_eq!(harness.state().changed_count, 1);

        // Click again, type "45", then click outside (blur) -> commits 45.0 on focus loss.
        harness.input_mut().events.push(Event::PointerMoved(center));
        harness.input_mut().events.push(Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run();

        harness
            .input_mut()
            .events
            .push(Event::Text("45".to_owned()));
        harness.run();
        assert_eq!(harness.state().value, 30.0);

        let outside = Pos2::new(260.0, 100.0);
        harness.input_mut().events.push(Event::PointerMoved(outside));
        harness.input_mut().events.push(Event::PointerButton {
            pos: outside,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(Event::PointerButton {
            pos: outside,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run();
        assert_eq!(harness.state().value, 45.0);
        assert_eq!(harness.state().changed_count, 2);
    }
}
