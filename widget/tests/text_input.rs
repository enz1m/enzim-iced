// Modified by enzUI contributors. See FORK.md.
//! Integration tests for the `text_input` widget.
use iced_test::Simulator;
use iced_widget::core::keyboard::{self, Modifiers};
use iced_widget::core::{Event, Theme};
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
