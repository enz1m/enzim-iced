//! A finger on a text editor (enzICED): a drag scrolls and flings, a tap
//! places the caret, a long press selects, and none of it moves the caret on
//! the way.
use std::time::{Duration, Instant};

use iced_runtime::UserInterface;
use iced_runtime::core::shell::{Bus, Waker};
use iced_runtime::core::{Element, Font, Length, Point, Size, Theme, mouse, touch, window};
use iced_runtime::user_interface::{Cache, State};
use iced_widget::text_editor;

type Renderer = iced_tiny_skia::Renderer;

const SIZE: Size = Size::new(400.0, 200.0);

fn content() -> text_editor::Content<Renderer> {
    let text: String = (0..200).map(|i| format!("line {i:03}\n")).collect();
    text_editor::Content::with_text(&text)
}

fn view(
    content: &text_editor::Content<Renderer>,
) -> Element<'_, text_editor::Action, Theme, Renderer> {
    text_editor::TextEditor::new(content)
        .font(Font::MONOSPACE)
        .height(Length::Fill)
        .on_action(|action| action)
        .into()
}

struct Host<'a> {
    ui: UserInterface<'a, text_editor::Action, Theme, Renderer>,
    renderer: Renderer,
    bus: Bus<text_editor::Action>,
}

impl<'a> Host<'a> {
    fn new(content: &'a text_editor::Content<Renderer>) -> Self {
        let mut renderer = Renderer::new(iced_runtime::core::renderer::Settings::default());
        let ui = UserInterface::build(view(content), SIZE, Cache::default(), &mut renderer);
        let mut host = Self {
            ui,
            renderer,
            bus: Bus::new(),
        };
        host.redraw(Instant::now());
        let _ = host.actions();
        host
    }

    fn send(&mut self, event: iced_runtime::core::Event, at: Option<Point>) {
        let cursor = at.map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available);
        let (state, _) = self.ui.update(
            &window::Headless,
            &Waker::noop(),
            &[event],
            cursor,
            &mut self.renderer,
            &mut self.bus,
        );
        assert!(!matches!(state, State::Outdated));
    }

    fn redraw(&mut self, now: Instant) {
        self.send(
            iced_runtime::core::Event::Window(window::Event::RedrawRequested(now)),
            None,
        );
    }

    fn finger(&mut self, event: fn(touch::Finger, Point) -> touch::Event, at: Point) {
        self.send(
            iced_runtime::core::Event::Touch(event(touch::Finger(1), at)),
            Some(at),
        );
    }

    fn actions(&mut self) -> Vec<text_editor::Action> {
        self.bus.drain_messages().collect()
    }
}

fn pressed(id: touch::Finger, position: Point) -> touch::Event {
    touch::Event::FingerPressed { id, position }
}

fn moved(id: touch::Finger, position: Point) -> touch::Event {
    touch::Event::FingerMoved { id, position }
}

fn lifted(id: touch::Finger, position: Point) -> touch::Event {
    touch::Event::FingerLifted { id, position }
}

fn scrolled_lines(actions: &[text_editor::Action]) -> i32 {
    actions
        .iter()
        .map(|action| match action {
            text_editor::Action::Scroll { lines } => *lines,
            _ => 0,
        })
        .sum()
}

fn moves_caret(actions: &[text_editor::Action]) -> bool {
    actions.iter().any(|action| {
        matches!(
            action,
            text_editor::Action::Click(..)
                | text_editor::Action::Drag(_)
                | text_editor::Action::SelectWord
                | text_editor::Action::SelectLine
        )
    })
}

#[test]
fn a_finger_dragged_up_scrolls_the_text_without_selecting() {
    let content = content();
    let mut host = Host::new(&content);
    host.finger(pressed, Point::new(100.0, 180.0));
    assert!(host.actions().is_empty(), "a press alone does nothing yet");
    for k in 1..=8 {
        host.finger(moved, Point::new(100.0, 180.0 - 20.0 * k as f32));
    }
    host.finger(lifted, Point::new(100.0, 20.0));
    let actions = host.actions();
    assert!(!moves_caret(&actions), "{actions:?}");
    // 160 px at about 20 px a line.
    let lines = scrolled_lines(&actions);
    assert!((6..=9).contains(&lines), "{lines} lines");
}

#[test]
fn a_finger_dragged_down_at_the_top_does_not_scroll() {
    let content = content();
    let mut host = Host::new(&content);
    host.finger(pressed, Point::new(100.0, 20.0));
    for k in 1..=5 {
        host.finger(moved, Point::new(100.0, 20.0 + 20.0 * k as f32));
    }
    host.finger(lifted, Point::new(100.0, 120.0));
    let actions = host.actions();
    assert_eq!(scrolled_lines(&actions), 0);
    assert!(!moves_caret(&actions), "{actions:?}");
}

#[test]
fn a_quick_swipe_keeps_scrolling_after_the_finger_lifts() {
    let content = content();
    let mut host = Host::new(&content);
    host.finger(pressed, Point::new(100.0, 190.0));
    for k in 1..=8 {
        std::thread::sleep(Duration::from_millis(10));
        host.finger(moved, Point::new(100.0, 190.0 - 20.0 * k as f32));
    }
    host.finger(lifted, Point::new(100.0, 30.0));
    let during = scrolled_lines(&host.actions());
    let lifted = Instant::now();
    for frame in 1..=60 {
        host.redraw(lifted + Duration::from_millis(frame * 16));
    }
    let after = scrolled_lines(&host.actions());
    assert!(during > 0);
    assert!(after > 5, "the fling scrolled {after} more lines");
}

#[test]
fn a_tap_places_the_caret_on_lift_and_a_double_tap_selects_a_word() {
    let content = content();
    let mut host = Host::new(&content);
    let at = Point::new(30.0, 50.0);
    host.finger(pressed, at);
    assert!(host.actions().is_empty());
    host.finger(lifted, at);
    assert!(matches!(
        host.actions().as_slice(),
        [text_editor::Action::Click(_, mouse::click::Kind::Single)]
    ));
    host.finger(pressed, at);
    host.finger(lifted, at);
    assert!(matches!(
        host.actions().as_slice(),
        [text_editor::Action::SelectWord]
    ));
}

#[test]
fn a_long_press_selects_a_word_and_moving_extends_the_selection() {
    let content = content();
    let mut host = Host::new(&content);
    let at = Point::new(30.0, 50.0);
    let start = Instant::now();
    host.finger(pressed, at);
    host.redraw(start + Duration::from_millis(100));
    assert!(host.actions().is_empty(), "too early for a hold");
    host.redraw(start + Duration::from_millis(450));
    assert!(matches!(
        host.actions().as_slice(),
        [
            text_editor::Action::Click(_, mouse::click::Kind::Single),
            text_editor::Action::SelectWord
        ]
    ));
    // Past the slop, a hold selects instead of scrolling.
    let to = Point::new(60.0, 120.0);
    host.finger(moved, to);
    host.send(
        iced_runtime::core::Event::Window(window::Event::RedrawRequested(Instant::now())),
        Some(to),
    );
    let actions = host.actions();
    assert_eq!(scrolled_lines(&actions), 0);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, text_editor::Action::Drag(_))),
        "{actions:?}"
    );
    host.finger(lifted, to);
    assert!(
        !host
            .actions()
            .iter()
            .any(|action| matches!(action, text_editor::Action::Click(..)))
    );
}

#[test]
fn a_mouse_drag_still_selects() {
    let content = content();
    let mut host = Host::new(&content);
    let at = Point::new(30.0, 50.0);
    host.send(
        iced_runtime::core::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Some(at),
    );
    let to = Point::new(80.0, 120.0);
    host.send(
        iced_runtime::core::Event::Mouse(mouse::Event::CursorMoved { position: to }),
        Some(to),
    );
    host.send(
        iced_runtime::core::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        Some(to),
    );
    let actions = host.actions();
    assert!(matches!(
        actions.first(),
        Some(text_editor::Action::Click(_, mouse::click::Kind::Single))
    ));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, text_editor::Action::Drag(_)))
    );
    assert_eq!(scrolled_lines(&actions), 0);
}
