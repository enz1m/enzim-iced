// Modified by enzUI contributors. See FORK.md.
use crate::conversion;
use crate::core::renderer;
use crate::core::{Color, Size};
use crate::core::{mouse, theme, window};
use crate::graphics::Viewport;
use crate::program::{self, Program};

use winit::event::{Touch, WindowEvent};
use winit::window::Window;

use std::fmt::{Debug, Formatter};

/// The state of the window of a [`Program`].
pub struct State<P: Program>
where
    P::Theme: theme::Base,
{
    title: String,
    /// Whether frames clear to transparent; see [`Self::set_clears_transparent`].
    clears_transparent: bool,
    viewport: Viewport,
    surface_version: u64,
    cursor_position: Option<winit::dpi::PhysicalPosition<f64>>,
    /// A finger lifted in the batch being dispatched; a touch screen has no
    /// cursor left to hover once it is handled.
    touch_released: bool,
    modifiers: winit::keyboard::ModifiersState,
    caps_lock: bool,
    /// A Caps Lock change not yet reported as an event.
    caps_lock_changed: bool,
    theme: Option<P::Theme>,
    theme_mode: theme::Mode,
    default_theme: P::Theme,
    style: theme::Style,
}

impl<P: Program> Debug for State<P>
where
    P::Theme: theme::Base,
{
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("window::State")
            .field("title", &self.title)
            .field("viewport", &self.viewport)
            .field("cursor_position", &self.cursor_position)
            .field("style", &self.style)
            .finish()
    }
}

impl<P: Program> State<P>
where
    P::Theme: theme::Base,
{
    /// Creates a new [`State`] for the provided [`Program`]'s `window`.
    pub fn new(
        program: &program::Instance<P>,
        window_id: window::Id,
        window: &Window,
        system_theme: theme::Mode,
    ) -> Self {
        let title = program.title(window_id);
        let scale_factor = program.scale_factor(window_id);
        let theme = program.theme(window_id);
        let theme_mode = theme.as_ref().map(theme::Base::mode).unwrap_or_default();
        let default_theme = <P::Theme as theme::Base>::default(system_theme);
        let style = program.style(theme.as_ref().unwrap_or(&default_theme));

        let viewport = {
            let physical_size = window.inner_size();

            Viewport::with_physical_size(
                Size::new(physical_size.width, physical_size.height),
                renderer::Scale {
                    window: window.scale_factor() as f32,
                    application: scale_factor,
                },
            )
        };

        Self {
            clears_transparent: false,
            title,
            viewport,
            surface_version: 0,
            cursor_position: None,
            touch_released: false,
            modifiers: winit::keyboard::ModifiersState::default(),
            caps_lock: false,
            caps_lock_changed: false,
            theme,
            theme_mode,
            default_theme,
            style,
        }
    }

    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    pub fn surface_version(&self) -> u64 {
        self.surface_version
    }

    pub fn physical_size(&self) -> Size<u32> {
        self.viewport.physical_size()
    }

    pub fn logical_size(&self) -> Size<f32> {
        self.viewport.logical_size()
    }

    /// The current synchronized window title.
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn scale(&self) -> renderer::Scale {
        self.viewport.scale()
    }

    pub fn scale_factor(&self) -> f32 {
        self.viewport.scale_factor()
    }

    pub fn cursor(&self) -> mouse::Cursor {
        self.cursor_position
            .map(|cursor_position| {
                conversion::cursor_position(cursor_position, self.viewport.scale_factor())
            })
            .map(mouse::Cursor::Available)
            .unwrap_or(mouse::Cursor::Unavailable)
    }

    /// Forgets the cursor if the dispatched batch lifted a finger, returning
    /// whether a redraw is needed to clear hover styles.
    pub fn finish_touch_batch(&mut self) -> bool {
        if self.touch_released {
            self.touch_released = false;
            self.cursor_position = None;
            return true;
        }
        false
    }

    pub fn modifiers(&self) -> winit::keyboard::ModifiersState {
        self.modifiers
    }

    /// Caps Lock's new state, once, after it changed.
    pub fn take_caps_lock_change(&mut self) -> Option<bool> {
        std::mem::take(&mut self.caps_lock_changed).then_some(self.caps_lock)
    }

    pub fn theme(&self) -> &P::Theme {
        self.theme.as_ref().unwrap_or(&self.default_theme)
    }

    pub fn theme_mode(&self) -> theme::Mode {
        self.theme_mode
    }

    /// The colour every frame of this window clears to.
    pub fn background_color(&self) -> Color {
        clear_color(self.clears_transparent, self.style.background_color)
    }

    /// Clear frames to transparent instead of the program's background: for a
    /// transparent window that draws its own decorations, whose own frame
    /// paints its background inside rounded corners, so the corners show the
    /// desktop rather than the clear colour.
    pub fn set_clears_transparent(&mut self, clears: bool) {
        self.clears_transparent = clears;
    }

    pub fn text_color(&self) -> Color {
        self.style.text_color
    }

    pub fn update(&mut self, program: &program::Instance<P>, window: &Window, event: &WindowEvent) {
        match event {
            WindowEvent::Resized(new_size) => {
                let size = Size::new(new_size.width, new_size.height);

                self.viewport = Viewport::with_physical_size(
                    size,
                    renderer::Scale {
                        window: window.scale_factor() as f32,
                        application: self.viewport.scale().application,
                    },
                );
                self.surface_version += 1;
            }
            WindowEvent::ScaleFactorChanged {
                scale_factor: new_scale_factor,
                ..
            } => {
                let size = self.viewport.physical_size();

                self.viewport = Viewport::with_physical_size(
                    size,
                    renderer::Scale {
                        window: *new_scale_factor as f32,
                        application: self.viewport.scale().application,
                    },
                );
                self.surface_version += 1;
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_position = Some(*position);
                self.touch_released = false;
            }
            WindowEvent::Touch(Touch {
                location: position,
                phase,
                ..
            }) => {
                self.cursor_position = Some(*position);
                self.touch_released = matches!(
                    phase,
                    winit::event::TouchPhase::Ended | winit::event::TouchPhase::Cancelled
                );
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor_position = None;
            }
            WindowEvent::ModifiersChanged(new_modifiers) => {
                self.modifiers = new_modifiers.state();
                if new_modifiers.caps_lock() != self.caps_lock {
                    self.caps_lock = new_modifiers.caps_lock();
                    self.caps_lock_changed = true;
                }
            }
            WindowEvent::ThemeChanged(theme) => {
                self.default_theme =
                    <P::Theme as theme::Base>::default(conversion::theme_mode(*theme));

                if self.theme.is_none() {
                    self.style = program.style(&self.default_theme);
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }

    pub fn synchronize(
        &mut self,
        program: &program::Instance<P>,
        window_id: window::Id,
        window: &Window,
    ) {
        // Update window title
        let new_title = program.title_cow(window_id);

        if self.title != new_title {
            window.set_title(&new_title);
            self.title = new_title.into_owned();
        }

        // Update scale factor
        let new_scale_factor = program.scale_factor(window_id);

        if self.viewport.scale().application != new_scale_factor {
            self.viewport = Viewport::with_physical_size(
                self.viewport.physical_size(),
                renderer::Scale {
                    window: window.scale_factor() as f32,
                    application: new_scale_factor,
                },
            );
        }

        // Update theme and appearance
        self.theme = program.theme(window_id);
        self.style = program.style(self.theme());

        let new_mode = self
            .theme
            .as_ref()
            .map(theme::Base::mode)
            .unwrap_or_default();

        if self.theme_mode != new_mode {
            #[cfg(not(target_os = "linux"))]
            {
                window.set_theme(conversion::window_theme(new_mode));

                // Assume the old mode matches the system one
                // We will be notified otherwise
                if new_mode == theme::Mode::None {
                    self.default_theme = <P::Theme as theme::Base>::default(self.theme_mode);

                    if self.theme.is_none() {
                        self.style = program.style(&self.default_theme);
                    }
                }
            }

            #[cfg(target_os = "linux")]
            {
                // mundy always notifies system theme changes, so we
                // just restore the default theme mode.
                let new_mode = if new_mode == theme::Mode::None {
                    theme::Base::mode(&self.default_theme)
                } else {
                    new_mode
                };

                window.set_theme(conversion::window_theme(new_mode));
            }

            self.theme_mode = new_mode;
        }
    }
}

/// The colour a window's frames clear to: transparent for a window whose own
/// decorations paint its background, the program's background otherwise.
fn clear_color(clears_transparent: bool, background: Color) -> Color {
    if clears_transparent {
        Color::TRANSPARENT
    } else {
        background
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_self_decorated_transparent_window_clears_to_transparent() {
        let background = Color::from_rgb(0.1, 0.1, 0.12);
        assert_eq!(clear_color(true, background), Color::TRANSPARENT);
        assert_eq!(
            clear_color(false, background),
            background,
            "other windows keep their background"
        );
    }
}
