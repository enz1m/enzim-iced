//! Touch taps and scrolls on toggles inside a scrollable (enzICED).
use iced_runtime::UserInterface;
use iced_runtime::core::shell::{Bus, Waker};
use iced_runtime::core::{Element, Event, Length, Point, Size, Theme, mouse, touch, window};
use iced_runtime::user_interface::{Cache, State};
use iced_widget::{column, scrollable, space, toggler};

use std::time::Instant;

type Renderer = iced_tiny_skia::Renderer;

const SIZE: Size = Size::new(200.0, 200.0);
const ON_TOGGLER: Point = Point::new(20.0, 10.0);
const BELOW_TOGGLER: Point = Point::new(20.0, 100.0);

fn view() -> Element<'static, bool, Theme, Renderer> {
    scrollable(column![
        toggler(false).on_toggle(|on| on).size(20),
        space().height(3000),
    ])
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

struct Host {
    ui: UserInterface<'static, bool, Theme, Renderer>,
    renderer: Renderer,
    bus: Bus<bool>,
}

impl Host {
    fn new() -> Self {
        let mut renderer = Renderer::new(iced_runtime::core::renderer::Settings::default());
        let ui = UserInterface::build(view(), SIZE, Cache::default(), &mut renderer);
        let mut host = Self {
            ui,
            renderer,
            bus: Bus::new(),
        };
        host.send(
            Event::Window(window::Event::RedrawRequested(Instant::now())),
            None,
        );
        host
    }

    fn send(&mut self, event: Event, at: Option<Point>) {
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

    fn finger(&mut self, event: fn(touch::Finger, Point) -> touch::Event, at: Point) {
        self.send(Event::Touch(event(touch::Finger(1), at)), Some(at));
    }

    fn toggles(&mut self) -> Vec<bool> {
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

#[test]
fn a_tap_toggles_on_lift() {
    let mut host = Host::new();

    host.finger(pressed, ON_TOGGLER);
    assert!(host.toggles().is_empty());

    host.finger(lifted, ON_TOGGLER);
    assert_eq!(host.toggles(), [true]);
}

#[test]
fn a_scroll_that_starts_on_a_toggler_leaves_it() {
    let mut host = Host::new();

    host.finger(pressed, ON_TOGGLER);
    let mut at = ON_TOGGLER;
    for _ in 0..4 {
        at.y -= 2.0;
        host.finger(moved, at);
    }
    host.finger(moved, Point::new(20.0, -40.0));
    host.finger(moved, ON_TOGGLER);
    host.finger(lifted, ON_TOGGLER);

    assert!(host.toggles().is_empty());
}

#[test]
fn a_lift_after_a_press_elsewhere_does_not_toggle() {
    let mut host = Host::new();

    host.finger(pressed, BELOW_TOGGLER);
    host.send(
        Event::Touch(lifted(touch::Finger(2), ON_TOGGLER)),
        Some(ON_TOGGLER),
    );

    assert!(host.toggles().is_empty());
}

#[test]
fn a_mouse_click_toggles_on_press() {
    let mut host = Host::new();

    host.send(
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Some(ON_TOGGLER),
    );

    assert_eq!(host.toggles(), [true]);
}
