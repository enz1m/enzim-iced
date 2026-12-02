// Modified by enzUI contributors. See FORK.md.
//! Regression tests for shared text atlas eviction and compaction.

use crate::core::renderer::{self, Renderer as _};
use crate::core::text::{self, LineHeight, Paragraph as _, Wrapping};
use crate::core::{Background, Color, Font, Pixels, Point, Rectangle, Size};
use crate::graphics::text::Paragraph;
use crate::graphics::{Antialiasing, Shell, Viewport};
use crate::{Engine, Renderer};

const BACKGROUND: Color = Color::from_rgb(0.08, 0.08, 0.1);
const WINDOW: Size = Size::new(360.0, 120.0);
const DOCUMENT: &str =
    "Ångström façade ẞ Ωμέγα Жизнь\n漢字かな交じり文 한국어\nEmoji 🙂👍🏽🎉 مرحبا हिन्दी";

fn paragraph(content: &str, size: f32, bounds: Size) -> Paragraph {
    Paragraph::with_text(crate::core::Text {
        content,
        bounds,
        size: Pixels(size),
        line_height: LineHeight::default(),
        font: Font::DEFAULT,
        align_x: text::Alignment::Left,
        align_y: crate::core::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: Wrapping::Glyph,
        ellipsis: text::Ellipsis::default(),
        hint_factor: None,
    })
}

fn draw(renderer: &mut Renderer, paragraphs: &[&Paragraph], bounds: Rectangle) {
    renderer.reset(bounds);
    renderer.fill_quad(
        renderer::Quad {
            bounds,
            ..renderer::Quad::default()
        },
        Background::Color(BACKGROUND),
    );
    for paragraph in paragraphs {
        text::Renderer::fill_paragraph(
            renderer,
            paragraph,
            Point::new(4.0, 4.0),
            Color::WHITE,
            bounds,
        );
    }
}

fn engine() -> Engine {
    pollster::block_on(async {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .expect("an adapter is required to render");
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .expect("device");
        Engine::new(
            &adapter,
            device,
            queue,
            wgpu::TextureFormat::Rgba8Unorm,
            Some(Antialiasing::MSAAx4),
            Shell::headless(),
        )
    })
}

fn target(engine: &Engine, size: Size<u32>) -> wgpu::Texture {
    engine.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn viewport(size: Size, scale: f32) -> Viewport {
    Viewport::with_physical_size(
        Size::new(
            (size.width * scale).round() as u32,
            (size.height * scale).round() as u32,
        ),
        renderer::Scale {
            window: scale,
            application: 1.0,
        },
    )
}

#[derive(Clone, Copy, Debug)]
enum Present {
    Damaged,
    Reused,
}

fn present(renderer: &mut Renderer, how: Present, target: &wgpu::Texture, viewport: &Viewport) {
    match how {
        Present::Damaged => {
            let _ = renderer.present_damaged(BACKGROUND, target, viewport, false);
        }
        Present::Reused => {
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            let _ = renderer.present(
                Some(BACKGROUND),
                wgpu::TextureFormat::Rgba8Unorm,
                &view,
                viewport,
            );
        }
    }
}

fn shrink_under(scale: f32, how: Present) {
    let engine = engine();
    let document = paragraph(DOCUMENT, 16.0, WINDOW);
    let window_bounds = Rectangle::with_size(WINDOW);
    let window_viewport = viewport(WINDOW, scale);
    let window_size = window_viewport.physical_size();

    // Large CJK glyphs grow the shared atlas beyond its eviction threshold.
    let other_size = Size::new(1024.0, 1024.0);
    let other_viewport = viewport(other_size, 1.0);
    let other_target = target(&engine, other_viewport.physical_size());
    let mut other = Renderer::new(engine.clone(), renderer::Settings::default());
    let cjk: String = (0x4E00u32..0x4F40).filter_map(char::from_u32).collect();
    let burst = [
        paragraph(&cjk, 64.0, other_size),
        paragraph(&cjk, 80.0, other_size),
    ];
    let other_bounds = Rectangle::with_size(other_size);
    draw(&mut other, &[&burst[0], &burst[1]], other_bounds);
    present(&mut other, Present::Reused, &other_target, &other_viewport);
    let grown = engine.text_pipeline.statistics();
    assert!(
        grown.mask_size >= 1024,
        "the burst grew the atlas to {grown:?}"
    );

    // Frames painted in full trim the atlas; partial ones leave it alone.
    let labels: Vec<Paragraph> = (0..10)
        .map(|digit| paragraph(&format!("Settings {digit}"), 14.0, other_size))
        .collect();
    for label in &labels {
        draw(&mut other, &[label], other_bounds);
        present(&mut other, Present::Reused, &other_target, &other_viewport);
    }

    let mut window = Renderer::new(engine.clone(), renderer::Settings::default());
    window.track_frame_damage(true);
    let kept = target(&engine, window_size);
    draw(&mut window, &[&document], window_bounds);
    present(&mut window, how, &kept, &window_viewport);
    let first = super::read_pixels(&engine, &kept);
    let drawn = engine.text_pipeline.statistics();

    for frame in 0..300 {
        draw(&mut other, &[&labels[frame % labels.len()]], other_bounds);
        present(&mut other, Present::Reused, &other_target, &other_viewport);
    }
    let shrunk = engine.text_pipeline.statistics();
    assert!(shrunk.shrinks >= 1, "the atlas did not shrink: {shrunk:?}");
    assert!(shrunk.mask_size < grown.mask_size);
    assert!(shrunk.glyphs_evicted > 0);
    assert_eq!(shrunk.glyphs_rasterized, drawn.glyphs_rasterized);

    match how {
        Present::Damaged => {
            window.release_frame_targets();
            draw(&mut window, &[&document], window_bounds);
        }
        Present::Reused => assert!(window.reuse_frame()),
    }
    let again_target = target(&engine, window_size);
    present(&mut window, how, &again_target, &window_viewport);
    let again = super::read_pixels(&engine, &again_target);

    let mut fresh = Renderer::new(engine.clone(), renderer::Settings::default());
    let fresh_target = target(&engine, window_size);
    draw(&mut fresh, &[&document], window_bounds);
    present(&mut fresh, how, &fresh_target, &window_viewport);
    let reference = super::read_pixels(&engine, &fresh_target);

    assert!(first.chunks(4).any(|pixel| pixel[0] > 128));
    assert!(
        first == reference,
        "{how:?} at {scale}: the first frame differs"
    );
    assert!(
        again == reference,
        "{how:?} at {scale}: the frame after shrinking differs"
    );
}

#[test]
fn a_window_draws_the_same_text_after_another_shrinks_the_shared_atlas() {
    shrink_under(1.0, Present::Damaged);
    shrink_under(2.0, Present::Damaged);
}

// Compaction moves glyphs, invalidating the reused frame's texture coordinates.
#[test]
fn a_reused_frame_is_prepared_again_after_the_shared_atlas_shrinks() {
    shrink_under(1.0, Present::Reused);
    shrink_under(2.0, Present::Reused);
}

#[test]
fn a_reused_frame_keeps_cached_text_after_its_atlas_shrinks() {
    use crate::core::Transformation;
    use crate::graphics::cache;
    use crate::text::{Cache, Item, Text};

    let engine = engine();
    let size = Size::new(1024.0, 1024.0);
    let bounds = Rectangle::with_size(size);
    let viewport = viewport(size, 1.0);
    let texture = target(&engine, viewport.physical_size());
    let mut renderer = Renderer::new(engine.clone(), renderer::Settings::default());
    let section = |content: String, size: f32| Text::Cached {
        content,
        bounds,
        color: Color::WHITE,
        size: Pixels(size),
        line_height: Pixels(size * 1.25),
        font: Font::DEFAULT,
        align_x: text::Alignment::Left,
        align_y: crate::core::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: Wrapping::Glyph,
        ellipsis: text::Ellipsis::default(),
        clip_bounds: bounds,
    };
    let cjk: String = (0x4E00u32..0x4F40).filter_map(char::from_u32).collect();
    let mut cache = Cache::new(
        cache::Group::unique(),
        vec![section(cjk.clone(), 64.0), section(cjk, 80.0)],
    )
    .unwrap();
    let record = |renderer: &mut Renderer, cache: &Cache| {
        renderer.reset(bounds);
        renderer.layers.current_mut().0.text.push(Item::Cached {
            transformation: Transformation::IDENTITY,
            cache: cache.clone(),
        });
    };
    record(&mut renderer, &cache);
    present(&mut renderer, Present::Reused, &texture, &viewport);
    assert!(renderer.text.cached_atlas_statistics(&cache).mask_size >= 1024);

    for frame in 0..300 {
        cache.update(vec![section(format!("Settings {}", frame % 10), 16.0)]);
        record(&mut renderer, &cache);
        present(&mut renderer, Present::Reused, &texture, &viewport);
        if renderer.text.cached_atlas_statistics(&cache).shrinks > 0 {
            let before = super::read_pixels(&engine, &texture);
            assert!(before.chunks_exact(4).any(|pixel| pixel[0] > 128));
            assert!(renderer.reuse_frame());
            present(&mut renderer, Present::Reused, &texture, &viewport);
            let after = super::read_pixels(&engine, &texture);
            assert!(
                before == after,
                "cached text changed after atlas compaction"
            );
            return;
        }
    }

    panic!("the cached atlas did not shrink");
}
