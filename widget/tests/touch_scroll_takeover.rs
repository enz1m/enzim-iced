//! A touch that heads along a scrollable's axis scrolls it, even when the
//! content under the finger captured the touch (enzICED).
use iced_runtime::UserInterface;
use iced_runtime::core::shell::{Bus, Waker};
use iced_runtime::core::widget::Tree;
use iced_runtime::core::{
    Element, Event, Layout, Length, Point, Rectangle, Shell, Size, Theme, Widget, layout, mouse,
    renderer, touch, window,
};
use iced_runtime::user_interface::{Cache, State};
use iced_widget::scrollable::{Direction, Scroll, Scrollbar};
use iced_widget::{column, scrollable, space};

use std::time::Instant;

type Renderer = iced_tiny_skia::Renderer;

const SIZE: Size = Size::new(200.0, 200.0);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Message {
    /// The capturing content saw the finger move.
    Moved,
    /// The capturing content lost the finger.
    Lost,
    /// A scrollable scrolled to this vertical offset; `true` for the inner one.
    Scrolled(bool, f32),
}

/// Content that captures every touch over it, like a drag source or a
/// pressed row.
struct Grabby {
    height: f32,
}

impl Widget<Message, Theme, Renderer> for Grabby {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn layout(&mut self, tree: &mut Tree, _renderer: &Renderer, limits: &layout::Limits) {
        layout::empty(limits, Length::Fill, Length::Fixed(self.height)).apply(tree);
    }

    fn draw(
        &self,
        _tree: &Tree,
        _renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        _layout: Layout,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        event: &Event,
        layout: Layout,
        _cursor: mouse::Cursor,
        _renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        match event {
            Event::Touch(touch::Event::FingerPressed { position, .. })
                if layout.bounds().contains(*position) =>
            {
                shell.capture_event();
            }
            Event::Touch(touch::Event::FingerMoved { .. }) => {
                shell.publish(Message::Moved);
                shell.capture_event();
            }
            Event::Touch(touch::Event::FingerLost { .. }) => {
                shell.publish(Message::Lost);
            }
            _ => {}
        }
    }
}

fn grabby(height: f32) -> Element<'static, Message, Theme, Renderer> {
    Element::new(Grabby { height })
}

fn report(inner: bool) -> impl Fn(Scroll) -> Message {
    move |scroll| Message::Scrolled(inner, scroll.viewport.absolute_offset().y)
}

/// A page of capturing rows.
fn rows() -> Element<'static, Message, Theme, Renderer> {
    scrollable(column![grabby(3000.0)])
        .on_scroll(report(false))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// A short vertical scrollable inside a long one.
fn nested() -> Element<'static, Message, Theme, Renderer> {
    scrollable(column![
        space().height(100),
        scrollable(space().height(200))
            .on_scroll(report(true))
            .direction(Direction::Vertical(Scrollbar::new()))
            .width(Length::Fill)
            .height(100),
        space().height(3000),
    ])
    .on_scroll(report(false))
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

struct Host {
    ui: UserInterface<'static, Message, Theme, Renderer>,
    renderer: Renderer,
    bus: Bus<Message>,
}

impl Host {
    fn new(view: Element<'static, Message, Theme, Renderer>) -> Self {
        let mut renderer = Renderer::new(iced_runtime::core::renderer::Settings::default());
        let ui = UserInterface::build(view, SIZE, Cache::default(), &mut renderer);
        let mut host = Self {
            ui,
            renderer,
            bus: Bus::new(),
        };
        host.send(
            Event::Window(window::Event::RedrawRequested(Instant::now())),
            None,
        );
        let _ = host.messages();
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

    fn press(&mut self, at: Point) {
        self.send(
            Event::Touch(touch::Event::FingerPressed {
                id: touch::Finger(1),
                position: at,
            }),
            Some(at),
        );
    }

    fn drag(&mut self, from: Point, step: (f32, f32), steps: usize) -> Point {
        let mut at = from;
        for _ in 0..steps {
            at = Point::new(at.x + step.0, at.y + step.1);
            self.send(
                Event::Touch(touch::Event::FingerMoved {
                    id: touch::Finger(1),
                    position: at,
                }),
                Some(at),
            );
        }
        at
    }

    fn messages(&mut self) -> Vec<Message> {
        self.bus.drain_messages().collect()
    }
}

fn last_offset(messages: &[Message], inner: bool) -> Option<f32> {
    messages.iter().rev().find_map(|message| match message {
        Message::Scrolled(which, y) if *which == inner => Some(*y),
        _ => None,
    })
}

#[test]
fn a_vertical_drag_on_capturing_content_scrolls() {
    let mut host = Host::new(rows());

    host.press(Point::new(100.0, 150.0));
    let _ = host.drag(Point::new(100.0, 150.0), (0.0, -4.0), 20);
    let messages = host.messages();

    assert!(messages.contains(&Message::Lost), "{messages:?}");
    let offset = last_offset(&messages, false).expect("the page scrolled");
    assert!(offset > 40.0, "{messages:?}");
    // The content hears nothing more of the finger once it is lost.
    let lost = messages.iter().position(|m| *m == Message::Lost).unwrap();
    assert!(!messages[lost..].contains(&Message::Moved), "{messages:?}");
}

#[test]
fn a_sideways_drag_stays_with_capturing_content() {
    let mut host = Host::new(rows());

    host.press(Point::new(50.0, 150.0));
    let _ = host.drag(Point::new(50.0, 150.0), (4.0, -1.0), 20);
    let messages = host.messages();

    assert!(!messages.contains(&Message::Lost), "{messages:?}");
    assert_eq!(last_offset(&messages, false), None, "{messages:?}");
}

#[test]
fn a_nested_scrollable_scrolls_before_its_parent() {
    let mut host = Host::new(nested());

    // 100 px of inner travel: 20 moves of 4 px stay inside it.
    host.press(Point::new(100.0, 195.0));
    let at = host.drag(Point::new(100.0, 195.0), (0.0, -4.0), 20);
    let messages = host.messages();
    assert_eq!(last_offset(&messages, true), Some(80.0), "{messages:?}");
    assert_eq!(last_offset(&messages, false), None, "{messages:?}");

    // Past the inner edge, the parent takes the rest of the gesture.
    let _ = host.drag(at, (0.0, -4.0), 20);
    let messages = host.messages();
    assert_eq!(last_offset(&messages, true), Some(100.0), "{messages:?}");
    assert!(
        last_offset(&messages, false).is_some_and(|y| y > 0.0),
        "{messages:?}"
    );
}

#[test]
fn a_second_finger_cannot_move_or_release_the_active_scroll() {
    let mut host = Host::new(rows());
    let at = Point::new(100.0, 150.0);
    host.press(at);
    let at = host.drag(at, (0.0, -4.0), 10);
    let before = last_offset(&host.messages(), false).expect("the page scrolled");

    for event in [
        touch::Event::FingerPressed {
            id: touch::Finger(2),
            position: Point::new(100.0, 30.0),
        },
        touch::Event::FingerMoved {
            id: touch::Finger(2),
            position: Point::new(100.0, 15.0),
        },
        touch::Event::FingerLifted {
            id: touch::Finger(2),
            position: Point::new(100.0, 15.0),
        },
    ] {
        let position = match event {
            touch::Event::FingerPressed { position, .. }
            | touch::Event::FingerMoved { position, .. }
            | touch::Event::FingerLifted { position, .. } => position,
            _ => unreachable!(),
        };
        host.send(Event::Touch(event), Some(position));
    }
    assert_eq!(last_offset(&host.messages(), false), None);
    let _ = host.drag(at, (0.0, -4.0), 1);
    assert_eq!(last_offset(&host.messages(), false), Some(before + 4.0));
}

#[test]
fn a_cancelled_scroll_loses_the_finger_once_and_allows_the_next_scroll() {
    let mut host = Host::new(rows());
    let start = Point::new(100.0, 150.0);
    host.press(start);
    let at = host.drag(start, (0.0, -4.0), 10);
    host.send(
        Event::Touch(touch::Event::FingerLost {
            id: touch::Finger(1),
            position: at,
        }),
        None,
    );
    let messages = host.messages();
    assert_eq!(messages.iter().filter(|m| **m == Message::Lost).count(), 1);
    let before = last_offset(&messages, false).expect("the page scrolled");

    host.press(start);
    let _ = host.drag(start, (0.0, -4.0), 10);
    assert!(last_offset(&host.messages(), false).is_some_and(|offset| offset > before));
}

#[test]
fn mouse_wheel_and_touchpad_deltas_scroll_without_a_touch() {
    for delta in [
        mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
        mouse::ScrollDelta::Pixels { x: 0.0, y: -15.0 },
    ] {
        let mut host = Host::new(
            scrollable(column![grabby(3000.0)])
                .on_scroll(report(false))
                .smooth_scroll(false)
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        );
        host.send(
            Event::Mouse(mouse::Event::WheelScrolled { delta }),
            Some(Point::new(100.0, 100.0)),
        );
        assert!(last_offset(&host.messages(), false).is_some_and(|offset| offset > 0.0));
    }
}
