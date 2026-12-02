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

#[test]
#[ignore = "requires a Wayland display and a Vulkan adapter"]
fn failed_initial_configuration_can_recover() {
    let display = Connection::connect_to_env().unwrap();
    let (registry, queue) = registry_queue_init::<Wayland>(&display).unwrap();
    let handle = queue.handle();
    let wl: wl_compositor::WlCompositor = registry.bind(&handle, 1..=4, ()).unwrap();
    let window = wl.create_surface(&handle, ());
    let backend = Settings {
        backends: wgpu::Backends::VULKAN,
        ..Settings::default()
    };
    let mut compositor = pollster::block_on(Compositor::request(
        backend,
        Display(display.clone()),
        Window(window.clone()),
        Shell::headless(),
    ))
    .unwrap();
    let oversized = compositor.engine.device.limits().max_texture_dimension_2d + 1;
    let mut surface = compositor.create_surface(Window(window), oversized, 64);
    let mut renderer = compositor.create_renderer(renderer::Settings::default());
    let viewport = Viewport::with_physical_size(
        Size::new(64, 64),
        renderer::Scale {
            window: 1.0,
            application: 1.0,
        },
    );

    assert_eq!(
        compositor.present(&mut renderer, &mut surface, &viewport, Color::BLACK, || {
            panic!("a failed configuration cannot present");
        }),
        Err(SurfaceError::Other),
    );
    compositor.configure_surface(&mut surface, 64, 64);
    assert!(
        compositor
            .present(&mut renderer, &mut surface, &viewport, Color::BLACK, || {})
            .is_ok()
    );

    compositor.configure_surface(&mut surface, oversized, 64);
    assert_eq!(
        compositor.present(&mut renderer, &mut surface, &viewport, Color::BLACK, || {
            panic!("a failed resize cannot present the old swapchain");
        }),
        Err(SurfaceError::Other),
    );
}
