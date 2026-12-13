// Modified by enzUI contributors. See FORK.md.
//! Modal dialog windows and the windows they block (enzICED).

use crate::core::window;

use rustc_hash::FxHashMap;

/// The open modal dialog that blocks `target`, if any. `dialogs` maps each
/// modal dialog to its parent; `is_open` says whether a window still exists.
pub(crate) fn blocking_dialog(
    dialogs: &FxHashMap<window::Id, window::Id>,
    target: window::Id,
    mut is_open: impl FnMut(window::Id) -> bool,
) -> Option<window::Id> {
    dialogs
        .iter()
        .filter(|(dialog, parent)| **parent == target && is_open(**dialog))
        .map(|(dialog, _)| *dialog)
        .min()
}

/// Whether a window event is input a blocked window must not receive, and
/// whether it should raise the dialog instead.
pub(crate) fn blocked_input(event: &winit::event::WindowEvent) -> Option<bool> {
    use winit::event::{ElementState, WindowEvent};
    match event {
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            ..
        }
        | WindowEvent::KeyboardInput { .. } => Some(true),
        WindowEvent::CursorMoved { .. }
        | WindowEvent::CursorEntered { .. }
        | WindowEvent::MouseInput { .. }
        | WindowEvent::MouseWheel { .. }
        | WindowEvent::Touch(_)
        | WindowEvent::ModifiersChanged(_)
        | WindowEvent::Ime(_)
        | WindowEvent::PinchGesture { .. }
        | WindowEvent::PanGesture { .. }
        | WindowEvent::DroppedFile(_)
        | WindowEvent::HoveredFile(_) => Some(false),
        _ => None,
    }
}
