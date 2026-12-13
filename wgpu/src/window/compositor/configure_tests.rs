use super::{Compositor, Settings};
use crate::core::{Color, Size, renderer};
use crate::graphics::{Compositor as _, Shell, Viewport, compositor::SurfaceError};
use std::ptr::NonNull;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_compositor, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wgpu::rwh::{self, HasDisplayHandle, HasWindowHandle};

struct Wayland;
delegate_noop!(Wayland: ignore wl_compositor::WlCompositor);
delegate_noop!(Wayland: ignore wl_surface::WlSurface);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Wayland {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[derive(Clone, Debug)]
struct Window(wl_surface::WlSurface);

impl HasWindowHandle for Window {
    #[allow(unsafe_code)]
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let pointer = NonNull::new(self.0.id().as_ptr().cast()).unwrap();
        // SAFETY: the proxy remains alive for the lifetime of the borrowed handle.
        Ok(unsafe { rwh::WindowHandle::borrow_raw(rwh::WaylandWindowHandle::new(pointer).into()) })
    }
}

#[derive(Debug)]
struct Display(Connection);

#[allow(unsafe_code)]
impl HasDisplayHandle for Display {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        let pointer = NonNull::new(self.0.backend().display_ptr().cast()).unwrap();
        // SAFETY: the connection outlives the borrowed handle.
        Ok(unsafe {
            rwh::DisplayHandle::borrow_raw(rwh::WaylandDisplayHandle::new(pointer).into())
        })
    }
}
