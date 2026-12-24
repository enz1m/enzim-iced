// Modified by enzUI contributors. See FORK.md.
//! Integration tests for the `text_input` widget.
use iced_runtime::UserInterface;
use iced_runtime::core::shell::{Bus, Waker};
use iced_runtime::user_interface::{Cache, State};
use iced_test::Simulator;
use iced_widget::core::keyboard::{self, Modifiers, key::Named};
use iced_widget::core::window::{self, Headless};
use iced_widget::core::{Event, Point, Size, Theme, mouse};
use iced_widget::{Renderer, column, text, text_input};

#[test]
fn a_field_keeps_its_focus_and_undo_history_when_a_row_above_goes_away() {
    let field = |value: &str| text_input("", value).on_input(|value| value).id("field");
    let mut ui: Simulator<'_, String, Theme, Renderer> =
        Simulator::new(column![text("Saved"), text("Name"), field("")]);
    let _ = ui.click(iced_test::selector::id("field"));
    let _ = ui.typewrite("a");
    assert_eq!(ui.drain().last().as_deref(), Some("a"));

    let mut ui = ui.rebuild(column![text("Name"), field("a")]);
    let undo = keyboard::Key::Character("z".into());
    let _ = ui.simulate([
        Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::COMMAND)),
        iced_test::simulator::press_key(undo, None),
    ]);
    assert_eq!(ui.drain().last().as_deref(), Some(""));
}

/// The texts a shown field hands to the platform, and its edits, while its
/// whole value is selected, copied and cut.
fn handed_out(secret: bool) -> (Vec<String>, Vec<String>) {
    let field: text_input::TextInput<'_, String, Theme, iced_tiny_skia::Renderer> =
        text_input::TextInput::new("", "hunter2")
            .secret(secret)
            .on_input(|value| value);
    let mut renderer = iced_tiny_skia::Renderer::new(Default::default());
    let cursor = mouse::Cursor::Available(Point::new(150.0, 15.0));
    let mut ui = UserInterface::build(
        field,
        Size::new(200.0, 40.0),
        Cache::default(),
        &mut renderer,
    );
    let mut edits = Bus::new();
    let key =
        |key: &str| iced_test::simulator::press_key(keyboard::Key::Character(key.into()), None);
    let held = |modifiers| Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers));
    let mut out = Vec::new();
    for event in [
        Event::Window(window::Event::Focused),
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        Event::Window(window::Event::RedrawRequested(std::time::Instant::now())),
        held(Modifiers::COMMAND),
        key("a"),
        key("c"),
        held(Modifiers::SHIFT),
        iced_test::simulator::press_key(keyboard::Key::Named(Named::Delete), None),
        held(Modifiers::COMMAND),
        key("x"),
    ] {
        let (state, _) = ui.update(
            &Headless,
            &Waker::noop(),
            &[event],
            cursor,
            &mut renderer,
            &mut edits,
        );
        if let State::Updated {
            clipboard,
            input_method_surrounding,
            ..
        } = state
        {
            out.extend(
                [clipboard.write, clipboard.primary_write]
                    .into_iter()
                    .flatten()
                    .map(|content| format!("{content:?}")),
            );
            out.extend(input_method_surrounding.map(|around| around.text));
        }
    }
    (out, edits.drain().map(|(edit, _)| edit).collect())
}

#[test]
fn a_shown_secret_stays_in_its_field() {
    assert_eq!(handed_out(true), (Vec::new(), Vec::new()));
    let (out, edits) = handed_out(false);
    assert_eq!(out.len(), 3, "{out:?}");
    assert!(!edits.is_empty());
}
