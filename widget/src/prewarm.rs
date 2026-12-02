//! Prepare content that a later frame is expected to show.
//!
//! [`Prewarm`] draws its content as usual and, when given content that is
//! about to replace it, lays that out in the same place and lets the renderer
//! start preparing its expensive resources off the UI thread, without painting
//! any of it. [`Intent`] reports when the pointer, a finger or keyboard focus
//! reaches its content, which is the moment to ask for that.
//!
//! Pre-warming never changes what a frame shows: a resource that is not ready
//! when the content appears is prepared in that frame, as it would have been.
//!
//! # Example
//! ```no_run
//! # mod iced { pub mod widget { pub use iced_widget::*; } }
//! # pub type Element<'a, Message> = iced_widget::core::Element<'a, Message, iced_widget::Theme, iced_widget::Renderer>;
//! use iced::widget::{column, prewarm, text};
//!
//! #[derive(Clone)]
//! enum Message {
//!     Approaching(usize),
//!     Open(usize),
//! }
//!
//! fn page(index: usize) -> Element<'static, Message> {
//!     text(format!("Page {index}")).into()
//! }
//!
//! fn view(current: usize, approaching: Option<usize>) -> Element<'static, Message> {
//!     column![
//!         prewarm::intent(text("Next"), Message::Approaching(current + 1)),
//!         prewarm::prewarm(page(current))
//!             .ahead(approaching.filter(|next| *next != current).map(page)),
//!     ]
//!     .into()
//! }
//! ```
use crate::core::layout;
use crate::core::mouse;
use crate::core::overlay;
use crate::core::renderer;
use crate::core::touch;
use crate::core::widget::{self, Operation, tree};
use crate::core::{self, Element, Event, Layout, Length, Rectangle, Shell, Size, Vector, Widget};

/// Draws content and pre-warms the content expected to replace it.
pub struct Prewarm<'a, Message, Theme = crate::Theme, Renderer = crate::Renderer>
where
    Renderer: core::Renderer,
{
    content: Element<'a, Message, Theme, Renderer>,
    ahead: Option<Element<'a, Message, Theme, Renderer>>,
}

/// Creates a [`Prewarm`] around `content`.
pub fn prewarm<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
) -> Prewarm<'a, Message, Theme, Renderer>
where
    Renderer: core::Renderer,
{
    Prewarm {
        content: content.into(),
        ahead: None,
    }
}

impl<'a, Message, Theme, Renderer> Prewarm<'a, Message, Theme, Renderer>
where
    Renderer: core::Renderer,
{
    /// Sets the content expected to replace this one in the same place.
    ///
    /// It is laid out with the same limits and pre-warmed on every draw, but
    /// never painted, never receives events and is invisible to operations
    /// such as focus traversal and accessibility.
    pub fn ahead(
        mut self,
        ahead: Option<impl Into<Element<'a, Message, Theme, Renderer>>>,
    ) -> Self {
        self.ahead = ahead.map(Into::into);
        self
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for Prewarm<'_, Message, Theme, Renderer>
where
    Renderer: core::Renderer,
{
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn diff(&mut self, tree: &mut widget::Tree) {
        let mut children: Vec<&mut Element<'_, Message, Theme, Renderer>> =
            std::iter::once(&mut self.content)
                .chain(self.ahead.as_mut())
                .collect();
        tree.diff_children_custom(
            &mut children,
            |tree, child| tree.diff(child.as_widget_mut()),
            |child| widget::Tree::new(child.as_widget()),
        );
    }

    fn frame_interest(&self, tree: &widget::Tree) -> bool {
        tree.children
            .first()
            .is_none_or(widget::Tree::has_frame_interest)
    }

    fn layout(&mut self, tree: &mut widget::Tree, renderer: &Renderer, limits: &layout::Limits) {
        // A tree built with `Tree::new` and laid out before any `diff` has no
        // children yet.
        if tree.children.len() != 1 + usize::from(self.ahead.is_some()) {
            self.diff(tree);
        }
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits);
        tree.children[0].translation = Vector::ZERO;
        tree.size = tree.children[0].size;

        if let Some(ahead) = &mut self.ahead {
            ahead
                .as_widget_mut()
                .layout(&mut tree.children[1], renderer, limits);
            tree.children[1].translation = Vector::ZERO;
        }
    }

    fn operate(
        &mut self,
        tree: &mut widget::Tree,
        layout: Layout,
        viewport: &Rectangle,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .as_widget_mut()
            .operate(tree, layout, viewport, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .as_widget_mut()
            .update(tree, event, layout, cursor, renderer, shell, viewport);
    }

    fn update_frame(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .as_widget_mut()
            .update_frame(tree, event, layout, cursor, renderer, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &widget::Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let (layout, tree) = layout.iter(&tree.children).next().unwrap();
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &widget::Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let mut children = layout.iter(&tree.children);
        let (content_layout, content_tree) = children.next().unwrap();
        self.content.as_widget().draw(
            content_tree,
            renderer,
            theme,
            style,
            content_layout,
            cursor,
            viewport,
        );

        if let (Some(ahead), Some((layout, tree))) = (&self.ahead, children.next())
            && renderer.start_prewarm()
        {
            // The content appears under a pointer that has not hovered it yet.
            ahead.as_widget().draw(
                tree,
                renderer,
                theme,
                style,
                layout,
                mouse::Cursor::Unavailable,
                viewport,
            );
            renderer.end_prewarm();
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut widget::Tree,
        layout: Layout,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
        window: Size,
    ) -> Vec<overlay::Element<'b, Message, Theme, Renderer>> {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation, window)
    }
}

impl<'a, Message, Theme, Renderer> From<Prewarm<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: core::Renderer + 'a,
{
    fn from(prewarm: Prewarm<'a, Message, Theme, Renderer>) -> Self {
        Element::new(prewarm)
    }
}

/// Reports when the pointer, a finger or keyboard focus reaches its content.
pub struct Intent<'a, Message, Theme = crate::Theme, Renderer = crate::Renderer>
where
    Renderer: core::Renderer,
{
    content: Element<'a, Message, Theme, Renderer>,
    on_intent: Message,
}

/// Creates an [`Intent`] that publishes `on_intent` when the pointer enters
/// `content`, a finger touches it, or keyboard focus moves into it.
pub fn intent<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    on_intent: Message,
) -> Intent<'a, Message, Theme, Renderer>
where
    Renderer: core::Renderer,
{
    Intent {
        content: content.into(),
        on_intent,
    }
}

#[derive(Debug, Default)]
struct State {
    hovered: bool,
    focused: bool,
}

/// Whether any focusable widget an operation visits is focused.
struct Focused(bool);

impl Operation for Focused {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if !self.0 {
            operate(self);
        }
    }

    fn focusable(
        &mut self,
        _id: Option<&widget::Id>,
        _bounds: Rectangle,
        state: &mut dyn widget::operation::Focusable,
    ) {
        self.0 |= state.is_focused();
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for Intent<'_, Message, Theme, Renderer>
where
    Message: Clone,
    Renderer: core::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn diff(&mut self, tree: &mut widget::Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn frame_interest(&self, tree: &widget::Tree) -> bool {
        tree.children
            .first()
            .is_none_or(widget::Tree::has_frame_interest)
    }

    fn layout(&mut self, tree: &mut widget::Tree, renderer: &Renderer, limits: &layout::Limits) {
        if tree.children.is_empty() {
            tree.diff_children(std::slice::from_mut(&mut self.content));
        }
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits);
        tree.children[0].translation = Vector::ZERO;
        tree.size = tree.children[0].size;
    }

    fn operate(
        &mut self,
        tree: &mut widget::Tree,
        layout: Layout,
        viewport: &Rectangle,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .as_widget_mut()
            .operate(tree, layout, viewport, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        {
            let (layout, child) = layout.iter_mut(&mut tree.children).next().unwrap();
            self.content
                .as_widget_mut()
                .update(child, event, layout, cursor, renderer, shell, viewport);
        }

        let reached = match event {
            Event::Mouse(_) => {
                let hovered = cursor.is_over(bounds);
                let state = tree.state.downcast_mut::<State>();
                let entered = hovered && !state.hovered;
                state.hovered = hovered;
                entered
            }
            Event::Touch(touch::Event::FingerPressed { position, .. }) => {
                bounds.contains(*position)
            }
            Event::Keyboard(_) => {
                let mut focused = Focused(false);
                {
                    let (layout, child) = layout.iter_mut(&mut tree.children).next().unwrap();
                    self.content.as_widget_mut().operate(
                        child,
                        layout,
                        viewport,
                        renderer,
                        &mut focused,
                    );
                }
                let state = tree.state.downcast_mut::<State>();
                let gained = focused.0 && !state.focused;
                state.focused = focused.0;
                gained
            }
            _ => false,
        };

        if reached {
            shell.publish(self.on_intent.clone());
        }
    }

    fn update_frame(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .as_widget_mut()
            .update_frame(tree, event, layout, cursor, renderer, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &widget::Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let (layout, tree) = layout.iter(&tree.children).next().unwrap();
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &widget::Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let (layout, tree) = layout.iter(&tree.children).next().unwrap();
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut widget::Tree,
        layout: Layout,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
        window: Size,
    ) -> Vec<overlay::Element<'b, Message, Theme, Renderer>> {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation, window)
    }
}

impl<'a, Message, Theme, Renderer> From<Intent<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: Clone + 'a,
    Theme: 'a,
    Renderer: core::Renderer + 'a,
{
    fn from(intent: Intent<'a, Message, Theme, Renderer>) -> Self {
        Element::new(intent)
    }
}
