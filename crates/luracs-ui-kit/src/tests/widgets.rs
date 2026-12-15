use egui::{Color32, Key, Vec2};

use super::*;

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
