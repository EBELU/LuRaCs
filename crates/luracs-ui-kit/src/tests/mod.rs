use egui::{Event, Modifiers, PointerButton, Pos2, Rect};
use egui_kittest::Harness;
use luracs_ui_theme::{Brightness, Scheme, apply_tokens_to_ctx, resolve_tokens};
use serde::{Deserialize, Serialize};

use crate::*;

mod controls;
mod dock_area;
mod dock_workspace;
mod widgets;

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
