use crate::core::Rectangle;

#[derive(Debug, Clone, PartialEq)]
pub enum Primitive {
    /// A path filled with some paint.
    Fill {
        /// The path to fill.
        path: tiny_skia::Path,
        /// The paint to use.
        paint: tiny_skia::Paint<'static>,
        /// The fill rule to follow.
        rule: tiny_skia::FillRule,
    },
    /// A path stroked with some paint.
    Stroke {
        /// The path to stroke.
        path: tiny_skia::Path,
        /// The paint to use.
        paint: tiny_skia::Paint<'static>,
        /// The stroke settings.
        stroke: tiny_skia::Stroke,
    },
}

impl Primitive {
    /// Returns the bounds of everything the [`Primitive`] can paint, including
    /// the width, caps and joins of a stroke but not antialiasing.
    pub fn visible_bounds(&self) -> Rectangle {
        let (bounds, reach) = match self {
            Primitive::Fill { path, .. } => (path.bounds(), 0.0),
            Primitive::Stroke { path, stroke, .. } => {
                let cap = match stroke.line_cap {
                    tiny_skia::LineCap::Square => std::f32::consts::SQRT_2,
                    tiny_skia::LineCap::Butt | tiny_skia::LineCap::Round => 1.0,
                };
                let join = match stroke.line_join {
                    tiny_skia::LineJoin::Miter | tiny_skia::LineJoin::MiterClip => {
                        stroke.miter_limit
                    }
                    tiny_skia::LineJoin::Round | tiny_skia::LineJoin::Bevel => 1.0,
                };

                (path.bounds(), stroke.width / 2.0 * cap.max(join))
            }
        };

        Rectangle {
            x: bounds.x(),
            y: bounds.y(),
            width: bounds.width(),
            height: bounds.height(),
        }
        .expand(reach)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_bounds_cover_the_width_of_a_level_line() {
        let mut path = tiny_skia::PathBuilder::new();
        path.move_to(10.0, 20.0);
        path.line_to(50.0, 20.0);

        let stroke = Primitive::Stroke {
            path: path.finish().unwrap(),
            paint: tiny_skia::Paint::default(),
            stroke: tiny_skia::Stroke {
                width: 6.0,
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                ..tiny_skia::Stroke::default()
            },
        };

        assert_eq!(
            stroke.visible_bounds(),
            Rectangle {
                x: 7.0,
                y: 17.0,
                width: 46.0,
                height: 6.0,
            }
        );
    }
}
