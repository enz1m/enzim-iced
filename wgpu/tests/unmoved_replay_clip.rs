// Modified by enzUI contributors. See FORK.md.
//! A node recorded while it reaches past an enclosing clip stays clipped when
//! it is replayed where it was recorded.

use iced_wgpu::Renderer;
use iced_wgpu::core::alignment;
use iced_wgpu::core::renderer::{Headless, NodeId, Quad, Settings, Track};
use iced_wgpu::core::text::{Alignment, Ellipsis, LineHeight, Renderer as _, Shaping, Wrapping};
use iced_wgpu::core::{Color, Font, Pixels, Point, Rectangle, Renderer as _, Size, Text, Vector};

const W: u32 = 200;
const H: u32 = 160;
const VIEWPORT: f32 = 100.0;

fn red_at(pixels: &[u8], x: u32, y: u32) -> bool {
    let i = ((y * W + x) * 4) as usize;
    pixels[i] > 120 && pixels[i + 1] < 60 && pixels[i + 2] < 60
}

fn ink_in_rows(pixels: &[u8], rows: std::ops::Range<u32>) -> usize {
    rows.flat_map(|y| (0..W).map(move |x| ((y * W + x) * 4) as usize))
        .filter(|&i| pixels[i..i + 3].iter().any(|&channel| channel > 40))
        .count()
}

/// A viewport clips the window to its top 100 pixels. A node resting 40
/// pixels down paints a clipped panel from y = 60 to 140 with a label across
/// the viewport's edge, so its retained ink reaches past the viewport.
/// Replayed where it rests, with and without a fade, the panel still ends at
/// the viewport.
///
/// Sabotage: replay the node with its retained bounds instead of the clip it
/// was drawn with -- the panel's retained ink shows below the viewport.
#[test]
fn a_node_replayed_where_it_was_recorded_keeps_the_enclosing_clip() {
    let Some(mut renderer) = pollster::block_on(<Renderer as Headless>::new(
        Settings::default(),
        Some("wgpu"),
    )) else {
        eprintln!("SKIP: no wgpu adapter available in this environment");
        return;
    };
    let window = Rectangle::with_size(Size::new(W as f32, H as f32));
    let viewport = Rectangle::with_size(Size::new(W as f32, VIEWPORT));
    let panel = NodeId(9_101);
    // The node rests 40 pixels down, so its panel spans y = 60..140.
    let offset = Vector::new(0.0, 40.0);
    let local = Rectangle::new(Point::new(40.0, 20.0), Size::new(120.0, 80.0));

    renderer.reset(window);
    assert!(renderer.start_recording(window));
    renderer.start_layer(viewport);
    renderer.with_layer_retained(viewport, (local + offset).union(&viewport), |renderer| {
        renderer.mark_recording_at(panel, offset);
        renderer.with_translation(offset, |renderer| {
            renderer.with_layer(local, |renderer| {
                renderer.fill_quad(
                    Quad {
                        bounds: local,
                        ..Quad::default()
                    },
                    Color::from_rgb(1.0, 0.0, 0.0),
                );
                renderer.fill_text(
                    Text {
                        content: String::from("MMMM"),
                        bounds: Size::new(100.0, 60.0),
                        size: Pixels(40.0),
                        line_height: LineHeight::Relative(1.2),
                        font: Font::DEFAULT,
                        align_x: Alignment::Left,
                        align_y: alignment::Vertical::Top,
                        shaping: Shaping::Advanced,
                        wrapping: Wrapping::None,
                        ellipsis: Ellipsis::None,
                        hint_factor: None,
                    },
                    Point::new(50.0, 40.0),
                    Color::WHITE,
                    local,
                );
            });
        });
        renderer.mark_recording(NodeId::STATIC);
    });
    renderer.end_layer();
    let scene = renderer.finish_recording().expect("a recording");

    for opacity in [1.0, 0.6] {
        renderer.reset(window);
        let track = Track {
            node: panel,
            translation: offset,
            opacity,
            scale: 1.0,
            scale_origin: Point::ORIGIN,
            rotation: 0.0,
            clip: None,
        };
        assert!(renderer.replay_tracks(&scene, &[track]));
        let pixels =
            <Renderer as Headless>::screenshot(&mut renderer, Size::new(W, H), 1.0, Color::BLACK);

        assert!(
            red_at(&pixels, 100, 80),
            "opacity {opacity}: the panel shows inside the viewport"
        );
        assert!(
            ink_in_rows(&pixels, 60..100) > 0,
            "opacity {opacity}: the label shows inside the viewport"
        );
        assert_eq!(
            ink_in_rows(&pixels, 101..H),
            0,
            "opacity {opacity}: nothing of the panel shows past the viewport's edge"
        );
    }
}
