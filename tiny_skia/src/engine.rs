// Modified by enzUI contributors. See FORK.md.
use crate::Primitive;
use crate::core::renderer::Quad;
use crate::core::{Background, Color, Gradient, Rectangle, Size, Transformation, Vector};
use crate::graphics::{Image, Text};
use crate::text;

#[derive(Debug)]
pub struct Engine {
    text_pipeline: text::Pipeline,

    #[cfg(feature = "image")]
    pub(crate) raster_pipeline: crate::raster::Pipeline,
    #[cfg(feature = "svg")]
    pub(crate) vector_pipeline: crate::vector::Pipeline,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            text_pipeline: text::Pipeline::new(),
            #[cfg(feature = "image")]
            raster_pipeline: crate::raster::Pipeline::new(),
            #[cfg(feature = "svg")]
            vector_pipeline: crate::vector::Pipeline::new(),
        }
    }

    pub fn draw_quad(
        &mut self,
        quad: &Quad,
        background: &Background,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut ClipMask<'_>,
        clip_bounds: Rectangle,
        // A primitive inside the layer bounds can still overlap a rounded corner.
        force_mask: bool,
    ) {
        let physical_bounds = quad.bounds * transformation;

        if !clip_bounds.intersects(&physical_bounds) {
            return;
        }

        let transform = into_transform(transformation);

        // Make sure the border radius is not larger than the bounds
        let border_width = quad
            .border
            .width
            .min(quad.bounds.width / 2.0)
            .min(quad.bounds.height / 2.0);

        let mut fill_border_radius = <[f32; 4]>::from(quad.border.radius);

        for radius in &mut fill_border_radius {
            *radius = (*radius)
                .min(quad.bounds.width / 2.0)
                .min(quad.bounds.height / 2.0);
        }

        let path = rounded_rectangle(quad.bounds, fill_border_radius);

        let shadow = quad.shadow;

        if shadow.color.a > 0.0 {
            let shadow_bounds = Rectangle {
                x: quad.bounds.x + shadow.offset.x - shadow.blur_radius,
                y: quad.bounds.y + shadow.offset.y - shadow.blur_radius,
                width: quad.bounds.width + shadow.blur_radius * 2.0,
                height: quad.bounds.height + shadow.blur_radius * 2.0,
            } * transformation;

            let scale = transformation.scale_factor();
            let radii = fill_border_radius.map(|radius| radius * scale);
            let half = physical_bounds.size() * 0.5;
            let offset = shadow.offset * scale;
            let blur = shadow.blur_radius * scale;
            let origin = physical_bounds.position();
            let color = into_color(shadow.color);
            let shade = |distance| {
                let mut pixel = color;
                pixel.apply_opacity(1.0 - smoothstep(-blur, blur, distance));
                pixel.to_color_u8().premultiply()
            };

            // Preserve the original raster origin and extent, even for negative origins.
            let span = |start: f32, length: f32, clip: f32, end: f32, limit: u32| {
                let first = start as u32;
                first.max(clip.floor() as u32)
                    ..first
                        .saturating_add(length as u32)
                        .min(end.ceil() as u32)
                        .min(limit)
            };
            let xs = span(
                shadow_bounds.x,
                shadow_bounds.width,
                clip_bounds.x,
                clip_bounds.x + clip_bounds.width,
                pixels.width(),
            );
            let ys = span(
                shadow_bounds.y,
                shadow_bounds.height,
                clip_bounds.y,
                clip_bounds.y + clip_bounds.height,
                pixels.height(),
            );

            if let Some(size) = tiny_skia::IntSize::from_wh(xs.len() as u32, ys.len() as u32)
                && let Some(box_size) = tiny_skia::Size::from_wh(half.width, half.height)
            {
                let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height())
                    .expect("Create shadow raster");
                let radius = radii.into_iter().fold(0.0, f32::max);
                let interior = shade(0.0);
                let dx = |x: u32| x as f32 - origin.x - offset.x - half.width;
                // Inside every corner's inset the clamped distance is identically zero.
                let left = xs
                    .clone()
                    .take_while(|&x| dx(x) < radius - half.width)
                    .count();
                let right = xs.len()
                    - xs.clone()
                        .rev()
                        .take_while(|&x| dx(x) > half.width - radius)
                        .count();
                for (y, row) in ys
                    .clone()
                    .zip(pixmap.pixels_mut().chunks_exact_mut(xs.len()))
                {
                    let dy = y as f32 - origin.y - offset.y - half.height;
                    let sample = |x| {
                        shade(rounded_box_sdf(Vector::new(dx(x), dy), box_size, &radii).max(0.0))
                    };
                    if dy.abs() <= half.height - radius && left < right {
                        row[left..right].fill(interior);
                        for (pixel, x) in row[..left].iter_mut().zip(xs.clone()) {
                            *pixel = sample(x);
                        }
                        for (pixel, x) in row[right..].iter_mut().zip(xs.clone().skip(right)) {
                            *pixel = sample(x);
                        }
                    } else {
                        for (pixel, x) in row.iter_mut().zip(xs.clone()) {
                            *pixel = sample(x);
                        }
                    }
                }
                pixels.draw_pixmap(
                    xs.start as i32,
                    ys.start as i32,
                    pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::default(),
                    Some(clip_mask.get(clip_bounds, force_mask)),
                );
            }
        }

        let clip_mask = (force_mask || !physical_bounds.is_within(&clip_bounds))
            .then(|| clip_mask.get(clip_bounds, force_mask));

        pixels.fill_path(
            &path,
            &tiny_skia::Paint {
                shader: match background {
                    Background::Color(color) => tiny_skia::Shader::SolidColor(into_color(*color)),
                    Background::Gradient(Gradient::Linear(linear)) => {
                        let (start, end) = quad.bounds.chord(linear.angle);

                        let stops: Vec<tiny_skia::GradientStop> = linear
                            .stops
                            .into_iter()
                            .flatten()
                            .map(|stop| {
                                tiny_skia::GradientStop::new(
                                    stop.offset,
                                    tiny_skia::Color::from_rgba(
                                        stop.color.b,
                                        stop.color.g,
                                        stop.color.r,
                                        stop.color.a,
                                    )
                                    .expect("Create color"),
                                )
                            })
                            .collect();

                        tiny_skia::LinearGradient::new(
                            tiny_skia::Point {
                                x: start.x,
                                y: start.y,
                            },
                            tiny_skia::Point { x: end.x, y: end.y },
                            if stops.is_empty() {
                                vec![tiny_skia::GradientStop::new(0.0, tiny_skia::Color::BLACK)]
                            } else {
                                stops
                            },
                            tiny_skia::SpreadMode::Pad,
                            tiny_skia::Transform::identity(),
                        )
                        .expect("Create linear gradient")
                    }
                },
                anti_alias: true,
                ..tiny_skia::Paint::default()
            },
            tiny_skia::FillRule::EvenOdd,
            transform,
            clip_mask,
        );

        if border_width > 0.0 {
            // Border path is offset by half the border width
            let border_bounds = Rectangle {
                x: quad.bounds.x + border_width / 2.0,
                y: quad.bounds.y + border_width / 2.0,
                width: quad.bounds.width - border_width,
                height: quad.bounds.height - border_width,
            };

            // Make sure the border radius is correct
            let mut border_radius = <[f32; 4]>::from(quad.border.radius);
            let mut is_simple_border = true;

            for radius in &mut border_radius {
                *radius = if *radius == 0.0 {
                    // Path should handle this fine
                    0.0
                } else if *radius > border_width / 2.0 {
                    *radius - border_width / 2.0
                } else {
                    is_simple_border = false;
                    0.0
                }
                .min(border_bounds.width / 2.0)
                .min(border_bounds.height / 2.0);
            }

            // Stroking a path works well in this case
            if is_simple_border {
                let border_path = rounded_rectangle(border_bounds, border_radius);

                pixels.stroke_path(
                    &border_path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(into_color(quad.border.color)),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    &tiny_skia::Stroke {
                        width: border_width,
                        ..tiny_skia::Stroke::default()
                    },
                    transform,
                    clip_mask,
                );
            } else {
                // Draw corners that have too small border radii as having no border radius,
                // but mask them with the rounded rectangle with the correct border radius.
                let mut temp_pixmap =
                    tiny_skia::Pixmap::new(quad.bounds.width as u32, quad.bounds.height as u32)
                        .unwrap();

                let mut quad_mask =
                    tiny_skia::Mask::new(quad.bounds.width as u32, quad.bounds.height as u32)
                        .unwrap();

                let zero_bounds = Rectangle {
                    x: 0.0,
                    y: 0.0,
                    width: quad.bounds.width,
                    height: quad.bounds.height,
                };
                let path = rounded_rectangle(zero_bounds, fill_border_radius);

                quad_mask.fill_path(&path, tiny_skia::FillRule::EvenOdd, true, transform);
                let path_bounds = Rectangle {
                    x: border_width / 2.0,
                    y: border_width / 2.0,
                    width: quad.bounds.width - border_width,
                    height: quad.bounds.height - border_width,
                };

                let border_radius_path = rounded_rectangle(path_bounds, border_radius);

                temp_pixmap.stroke_path(
                    &border_radius_path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(into_color(quad.border.color)),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    &tiny_skia::Stroke {
                        width: border_width,
                        ..tiny_skia::Stroke::default()
                    },
                    transform,
                    Some(&quad_mask),
                );

                pixels.draw_pixmap(
                    quad.bounds.x as i32,
                    quad.bounds.y as i32,
                    temp_pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    transform,
                    clip_mask,
                );
            }
        }
    }

    pub fn draw_text(
        &mut self,
        text: &Text,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut ClipMask<'_>,
        clip_bounds: Rectangle,
        // enzICED #41: see `draw_quad`. Stage 1 targets full-bleed quad/image
        // content; text carries its own rectangular `clip_bounds` and is only
        // OR-forced onto the rounded mask where it would otherwise skip it.
        force_mask: bool,
    ) {
        match text {
            Text::Paragraph {
                paragraph,
                position,
                color,
                clip_bounds: local_clip_bounds,
                transformation: local_transformation,
                // enzICED #2219: the strong handle only keeps the buffer alive
                // for a retained scene; drawing still resolves through `paragraph`.
                retained: _,
            } => {
                let transformation = transformation * *local_transformation;
                let Some(clip_bounds) =
                    clip_bounds.intersection(&(*local_clip_bounds * transformation))
                else {
                    return;
                };

                let physical_bounds =
                    Rectangle::new(*position, paragraph.min_bounds) * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = if !force_mask && physical_bounds.is_within(&clip_bounds) {
                    None
                } else {
                    Some(clip_mask.get(clip_bounds, force_mask))
                };

                self.text_pipeline.draw_paragraph(
                    paragraph,
                    *position,
                    *color,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
            Text::Editor {
                editor,
                position,
                color,
                clip_bounds: local_clip_bounds,
                transformation: local_transformation,
            } => {
                let transformation = transformation * *local_transformation;

                let Some(clip_bounds) =
                    clip_bounds.intersection(&(*local_clip_bounds * transformation))
                else {
                    return;
                };

                self.text_pipeline.draw_editor(
                    editor,
                    *position,
                    *color,
                    pixels,
                    Some(clip_mask.get(clip_bounds, force_mask)),
                    transformation,
                );
            }
            Text::Cached {
                content,
                bounds,
                color,
                size,
                line_height,
                font,
                align_x,
                align_y,
                shaping,
                wrapping,
                ellipsis,
                clip_bounds: local_clip_bounds,
            } => {
                let physical_bounds = *local_clip_bounds * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = if !force_mask && physical_bounds.is_within(&clip_bounds) {
                    None
                } else {
                    Some(clip_mask.get(clip_bounds, force_mask))
                };

                self.text_pipeline.draw_cached(
                    content,
                    *bounds,
                    *color,
                    *size,
                    *line_height,
                    *font,
                    *align_x,
                    *align_y,
                    *shaping,
                    *wrapping,
                    *ellipsis,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
            Text::Raw {
                raw,
                retained,
                transformation: local_transformation,
            } => {
                // A retained command owns its buffer; a per-frame one still
                // borrows it from the widget (#2219).
                let Some(buffer) = retained
                    .as_ref()
                    .map(|retained| retained.buffer().clone())
                    .or_else(|| raw.buffer.upgrade())
                else {
                    return;
                };

                let transformation = transformation * *local_transformation;
                let (width, height) = buffer.size();

                let physical_bounds = Rectangle::new(
                    raw.position,
                    Size::new(
                        width.unwrap_or(clip_bounds.width),
                        height.unwrap_or(clip_bounds.height),
                    ),
                ) * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (force_mask || !physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.get(clip_bounds, force_mask));

                self.text_pipeline.draw_raw(
                    &buffer,
                    raw.position,
                    raw.color,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
        }
    }

    pub fn draw_primitive(
        &mut self,
        primitive: &Primitive,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut ClipMask<'_>,
        clip_bounds: Rectangle,
        // enzICED #41: see `draw_quad`.
        force_mask: bool,
    ) {
        match primitive {
            Primitive::Fill { path, paint, rule } => {
                let physical_bounds = {
                    let bounds = path.bounds();

                    Rectangle {
                        x: bounds.x(),
                        y: bounds.y(),
                        width: bounds.width(),
                        height: bounds.height(),
                    } * transformation
                };

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (force_mask || !physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.get(clip_bounds, force_mask));

                pixels.fill_path(
                    path,
                    paint,
                    *rule,
                    into_transform(transformation),
                    clip_mask,
                );
            }
            Primitive::Stroke {
                path,
                paint,
                stroke,
            } => {
                let physical_bounds = {
                    let bounds = path.bounds();

                    Rectangle {
                        x: bounds.x() - stroke.width / 2.0,
                        y: bounds.y() - stroke.width / 2.0,
                        width: bounds.width() + stroke.width,
                        height: bounds.height() + stroke.width,
                    } * transformation
                };

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (force_mask || !physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.get(clip_bounds, force_mask));

                pixels.stroke_path(
                    path,
                    paint,
                    stroke,
                    into_transform(transformation),
                    clip_mask,
                );
            }
        }
    }

    pub fn draw_image(
        &mut self,
        image: &Image,
        _transformation: Transformation,
        _pixels: &mut tiny_skia::PixmapMut<'_>,
        _clip_mask: &mut ClipMask<'_>,
        _clip_bounds: Rectangle,
        // enzICED #41: see `draw_quad`. When set, keep the rounded mask the
        // present loop installed rather than overwriting it with a rectangular
        // sub-clip.
        _force_mask: bool,
    ) {
        match image {
            #[cfg(feature = "image")]
            Image::Raster {
                image,
                bounds,
                clip_bounds: local_clip_bounds,
            } => {
                let physical_bounds = *local_clip_bounds * _transformation;

                let Some(clip_bounds) = physical_bounds.intersection(&_clip_bounds) else {
                    return;
                };

                // A framebuffer-sized clip is already enforced by the destination.
                // Keep both layer and image rounding, even for full-screen images.
                let radius: [f32; 4] = image.border_radius.into();
                let visible = *local_clip_bounds;
                let round_image =
                    radius.iter().any(|r| *r > 0.0) && visible.width > 0.0 && visible.height > 0.0;
                let full_clip = clip_bounds.x <= 0.0
                    && clip_bounds.y <= 0.0
                    && clip_bounds.x + clip_bounds.width >= _pixels.width() as f32
                    && clip_bounds.y + clip_bounds.height >= _pixels.height() as f32;
                let mask = (_force_mask || round_image || !full_clip)
                    .then(|| _clip_mask.get(clip_bounds, _force_mask));
                let rounded = round_image.then(|| {
                    let limit = visible.width.min(visible.height) / 2.0;
                    let mut mask = mask.expect("rounded image clip").clone();
                    mask.intersect_path(
                        &rounded_rectangle(visible, radius.map(|r| r.min(limit))),
                        tiny_skia::FillRule::Winding,
                        true,
                        into_transform(_transformation),
                    );
                    mask
                });

                let center = bounds.center();
                let radians = f32::from(image.rotation);

                let transform = into_transform(_transformation).pre_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.raster_pipeline.draw(
                    &image.handle,
                    image.filter_method,
                    *bounds,
                    image.opacity,
                    _pixels,
                    transform,
                    rounded.as_ref().or(mask),
                );
            }
            #[cfg(feature = "svg")]
            Image::Vector { svg, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (_force_mask || !physical_bounds.is_within(&_clip_bounds))
                    .then(|| _clip_mask.get(_clip_bounds, _force_mask));

                let center = physical_bounds.center();
                let radians = f32::from(svg.rotation);

                let transform = into_transform(_transformation).post_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.vector_pipeline.draw(
                    &svg.handle,
                    svg.color,
                    *bounds,
                    svg.opacity,
                    _pixels,
                    transform,
                    clip_mask,
                );
            }
            #[cfg(not(feature = "image"))]
            Image::Raster { .. } => {
                log::warn!("Unsupported primitive in `iced_tiny_skia`: {image:?}",);
            }
            #[cfg(not(feature = "svg"))]
            Image::Vector { .. } => {
                log::warn!("Unsupported primitive in `iced_tiny_skia`: {image:?}",);
            }
        }
    }

    pub fn trim(&mut self) {
        self.text_pipeline.trim_cache();

        #[cfg(feature = "image")]
        self.raster_pipeline.trim_cache();

        #[cfg(feature = "svg")]
        self.vector_pipeline.trim_cache();
    }
}

pub fn into_color(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(color.b, color.g, color.r, color.a)
        .expect("Convert color from iced to tiny_skia")
}

fn into_transform(transformation: Transformation) -> tiny_skia::Transform {
    let translation = transformation.translation();

    tiny_skia::Transform {
        sx: transformation.scale_factor(),
        kx: 0.0,
        ky: 0.0,
        sy: transformation.scale_factor(),
        tx: translation.x,
        ty: translation.y,
    }
}

fn rounded_rectangle(bounds: Rectangle, border_radius: [f32; 4]) -> tiny_skia::Path {
    let [top_left, top_right, bottom_right, bottom_left] = border_radius;

    if top_left == 0.0 && top_right == 0.0 && bottom_right == 0.0 && bottom_left == 0.0 {
        return tiny_skia::PathBuilder::from_rect(
            tiny_skia::Rect::from_xywh(bounds.x, bounds.y, bounds.width, bounds.height)
                .expect("Build quad rectangle"),
        );
    }

    if top_left == top_right
        && top_left == bottom_right
        && top_left == bottom_left
        && top_left == bounds.width / 2.0
        && top_left == bounds.height / 2.0
    {
        return tiny_skia::PathBuilder::from_circle(
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
            top_left,
        )
        .expect("Build circle path");
    }

    let mut builder = tiny_skia::PathBuilder::new();

    builder.move_to(bounds.x + top_left, bounds.y);
    builder.line_to(bounds.x + bounds.width - top_right, bounds.y);

    if top_right > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bounds.width - top_right,
            bounds.y,
            bounds.x + bounds.width,
            bounds.y + top_right,
            top_right,
        );
    }

    maybe_line_to(
        &mut builder,
        bounds.x + bounds.width,
        bounds.y + bounds.height - bottom_right,
    );

    if bottom_right > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bounds.width,
            bounds.y + bounds.height - bottom_right,
            bounds.x + bounds.width - bottom_right,
            bounds.y + bounds.height,
            bottom_right,
        );
    }

    maybe_line_to(
        &mut builder,
        bounds.x + bottom_left,
        bounds.y + bounds.height,
    );

    if bottom_left > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bottom_left,
            bounds.y + bounds.height,
            bounds.x,
            bounds.y + bounds.height - bottom_left,
            bottom_left,
        );
    }

    maybe_line_to(&mut builder, bounds.x, bounds.y + top_left);

    if top_left > 0.0 {
        arc_to(
            &mut builder,
            bounds.x,
            bounds.y + top_left,
            bounds.x + top_left,
            bounds.y,
            top_left,
        );
    }

    builder.finish().expect("Build rounded rectangle path")
}

fn maybe_line_to(path: &mut tiny_skia::PathBuilder, x: f32, y: f32) {
    if path.last_point() != Some(tiny_skia::Point { x, y }) {
        path.line_to(x, y);
    }
}

fn arc_to(
    path: &mut tiny_skia::PathBuilder,
    x_from: f32,
    y_from: f32,
    x_to: f32,
    y_to: f32,
    radius: f32,
) {
    let svg_arc = kurbo::SvgArc {
        from: kurbo::Point::new(f64::from(x_from), f64::from(y_from)),
        to: kurbo::Point::new(f64::from(x_to), f64::from(y_to)),
        radii: kurbo::Vec2::new(f64::from(radius), f64::from(radius)),
        x_rotation: 0.0,
        large_arc: false,
        sweep: true,
    };

    match kurbo::Arc::from_svg_arc(&svg_arc) {
        Some(arc) => {
            arc.to_cubic_beziers(0.1, |p1, p2, p| {
                path.cubic_to(
                    p1.x as f32,
                    p1.y as f32,
                    p2.x as f32,
                    p2.y as f32,
                    p.x as f32,
                    p.y as f32,
                );
            });
        }
        None => {
            path.line_to(x_to, y_to);
        }
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let x = ((x - a) / (b - a)).clamp(0.0, 1.0);

    x * x * (3.0 - 2.0 * x)
}

fn rounded_box_sdf(to_center: Vector, size: tiny_skia::Size, radii: &[f32]) -> f32 {
    let radius = match (to_center.x > 0.0, to_center.y > 0.0) {
        (true, true) => radii[2],
        (true, false) => radii[1],
        (false, true) => radii[3],
        (false, false) => radii[0],
    };

    let x = (to_center.x.abs() - size.width() + radius).max(0.0);
    let y = (to_center.y.abs() - size.height() + radius).max(0.0);

    (x.powf(2.0) + y.powf(2.0)).sqrt() - radius
}

// A mask spans the whole window. Most primitives fit inside their layer,
// so defer rectangular fills until a primitive actually samples the mask.
pub(crate) struct ClipMask<'a> {
    pixels: &'a mut tiny_skia::Mask,
    rectangle: Option<Rectangle>,
    pending: Option<(Rectangle, [f32; 4], Rectangle)>,
}

impl<'a> ClipMask<'a> {
    pub fn new(pixels: &'a mut tiny_skia::Mask) -> Self {
        Self {
            pixels,
            rectangle: None,
            pending: None,
        }
    }

    fn get(&mut self, bounds: Rectangle, rounded: bool) -> &tiny_skia::Mask {
        if rounded {
            if let Some((layer, radii, visible)) = self.pending.take() {
                adjust_clip_mask_rounded(self.pixels, layer, radii, visible);
                self.rectangle = None;
            }
        } else if self.rectangle != Some(bounds) {
            adjust_clip_mask(self.pixels, bounds);
            self.rectangle = Some(bounds);
        }
        self.pixels
    }

    pub fn rounded(&mut self, bounds: Rectangle, radii: [f32; 4], visible: Rectangle) {
        self.pending = Some((bounds, radii, visible));
    }
}

fn adjust_clip_mask(clip_mask: &mut tiny_skia::Mask, bounds: Rectangle) {
    clip_mask.clear();

    let path = tiny_skia::PathBuilder::from_rect(
        tiny_skia::Rect::from_xywh(bounds.x, bounds.y, bounds.width, bounds.height)
            .expect("Create clip rectangle"),
    );

    clip_mask.fill_path(
        &path,
        tiny_skia::FillRule::EvenOdd,
        false,
        tiny_skia::Transform::default(),
    );
}

/// Sets `clip_mask` to a **rounded** rectangle: `bounds` with corner radii
/// `border_radius` (enzICED #41).
///
/// This is the rounded-corner counterpart of [`adjust_clip_mask`]. It reuses
/// the same `rounded_rectangle` path builder the quad renderer already uses,
/// so a rounded clip layer masks its children to exactly the same arc a
/// rounded quad of the same bounds/radius would paint. `border_radius` is in
/// the same physical coordinate space as `bounds` (already scaled).
///
/// Antialiasing is enabled (unlike the hard rectangular mask) so the corner
/// arc is smooth rather than stair-stepped.
///
/// The mask is cut to `visible`, the region being redrawn: the arc follows the
/// full `bounds`, but a partial redraw must not paint past its damage
/// (enzUI-ICED #3447).
pub fn adjust_clip_mask_rounded(
    clip_mask: &mut tiny_skia::Mask,
    bounds: Rectangle,
    border_radius: [f32; 4],
    visible: Rectangle,
) {
    clip_mask.clear();

    // Radii cannot exceed half the box in either axis, matching draw_quad.
    let mut radius = border_radius;
    for r in &mut radius {
        *r = r.min(bounds.width / 2.0).min(bounds.height / 2.0).max(0.0);
    }

    let path = rounded_rectangle(bounds, radius);

    clip_mask.fill_path(
        &path,
        tiny_skia::FillRule::EvenOdd,
        true,
        tiny_skia::Transform::default(),
    );

    if !bounds.is_within(&visible)
        && let Some(rect) =
            tiny_skia::Rect::from_xywh(visible.x, visible.y, visible.width, visible.height)
    {
        // A hard, pixel-aligned scissor only removes coverage outside its edges.
        // intersect_path allocates and multiplies a second window-sized mask.
        if [rect.left(), rect.top(), rect.right(), rect.bottom()]
            .iter()
            .all(|v| v.fract() == 0.0)
        {
            let width = clip_mask.width() as usize;
            let height = clip_mask.height() as usize;
            let left = (rect.left() as usize).min(width);
            let right = (rect.right() as usize).min(width);
            let top = (rect.top() as usize).min(height);
            let bottom = (rect.bottom() as usize).min(height);
            let pixels = clip_mask.data_mut();
            pixels[..top * width].fill(0);
            pixels[bottom * width..].fill(0);
            for row in pixels[top * width..bottom * width].chunks_exact_mut(width) {
                row[..left].fill(0);
                row[right..].fill(0);
            }
            return;
        }
        clip_mask.intersect_path(
            &tiny_skia::PathBuilder::from_rect(rect),
            tiny_skia::FillRule::EvenOdd,
            false,
            tiny_skia::Transform::default(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangular_clip_is_restored_after_a_rounded_layer() {
        let mut pixels = tiny_skia::Mask::new(16, 16).unwrap();
        let mut mask = ClipMask::new(&mut pixels);
        let full = Rectangle::with_size(Size::new(16.0, 16.0));
        let half = Rectangle::with_size(Size::new(8.0, 16.0));
        assert_eq!(mask.get(full, false).data()[0], 255);
        mask.rounded(full, [8.0; 4], full);
        assert_eq!(mask.get(half, true).data()[0], 0);
        assert_eq!(mask.get(full, false).data()[0], 255);
        assert_eq!(mask.get(half, false).data()[15], 0);
    }
}
