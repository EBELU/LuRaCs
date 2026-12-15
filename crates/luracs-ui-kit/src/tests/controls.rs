use egui::{Key, Vec2};

use super::*;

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
