// Modified by enzUI contributors. See FORK.md.
use crate::core::svg::{Data, Handle};
use crate::core::{Color, Radians, Rectangle, Size};

use resvg::usvg;
use rustc_hash::{FxHashMap, FxHashSet};
use tiny_skia::Transform;

use std::cell::RefCell;
use std::collections::hash_map;
use std::fs;
use std::panic;
#[cfg(feature = "svg-text")]
use std::sync::Arc;

#[derive(Debug)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

impl Pipeline {
    pub fn new() -> Self {
        Self {
            cache: RefCell::new(Cache::default()),
        }
    }

    pub fn viewport_dimensions(&self, handle: &Handle) -> Size<u32> {
        self.cache
            .borrow_mut()
            .viewport_dimensions(handle)
            .unwrap_or(Size::new(0, 0))
    }

    pub fn draw(
        &mut self,
        handle: &Handle,
        color: Option<Color>,
        bounds: Rectangle,
        opacity: f32,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        transform: Transform,
        rotation: Radians,
        clip_mask: Option<&tiny_skia::Mask>,
    ) {
        if let Some(image) = self.cache.borrow_mut().draw(
            handle,
            color,
            Size::new(
                (bounds.width * transform.sx) as u32,
                (bounds.height * transform.sy) as u32,
            ),
        ) {
            let x = (bounds.x * transform.sx) as i32;
            let y = (bounds.y * transform.sy) as i32;

            // Rotating about the raster's own center keeps quarter turns of a
            // square icon on whole pixels.
            let (rotation, quality) = if rotation == Radians(0.0) {
                (Transform::default(), tiny_skia::FilterQuality::Nearest)
            } else {
                (
                    Transform::from_rotate_at(
                        f32::from(rotation).to_degrees(),
                        x as f32 + image.width() as f32 / 2.0,
                        y as f32 + image.height() as f32 / 2.0,
                    ),
                    tiny_skia::FilterQuality::Bilinear,
                )
            };

            pixels.draw_pixmap(
                x,
                y,
                image,
                &tiny_skia::PixmapPaint {
                    opacity,
                    quality,
                    ..tiny_skia::PixmapPaint::default()
                },
                rotation,
                clip_mask,
            );
        }
    }

    pub fn trim_cache(&mut self) {
        self.cache.borrow_mut().trim();
    }
}

#[derive(Default)]
struct Cache {
    trees: FxHashMap<u64, Option<resvg::usvg::Tree>>,
    tree_hits: FxHashSet<u64>,
    rasters: FxHashMap<RasterKey, tiny_skia::Pixmap>,
    raster_hits: FxHashSet<RasterKey>,
    #[cfg(feature = "svg-text")]
    fontdb: Option<Arc<usvg::fontdb::Database>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RasterKey {
    id: u64,
    color: Option<[u8; 4]>,
    size: Size<u32>,
}

impl Cache {
    fn load(&mut self, handle: &Handle) -> Option<&usvg::Tree> {
        let id = handle.id();

        // TODO: Reuse `cosmic-text` font database
        #[cfg(feature = "svg-text")]
        if self.fontdb.is_none() {
            let mut fontdb = usvg::fontdb::Database::new();
            fontdb.load_system_fonts();

            self.fontdb = Some(Arc::new(fontdb));
        }

        let options = usvg::Options {
            #[cfg(feature = "svg-text")]
            fontdb: self
                .fontdb
                .as_ref()
                .expect("fontdb must be initialized")
                .clone(),
            ..usvg::Options::default()
        };

        if let hash_map::Entry::Vacant(entry) = self.trees.entry(id) {
            let svg = match handle.data() {
                Data::Path(path) => fs::read_to_string(path)
                    .ok()
                    .and_then(|contents| usvg::Tree::from_str(&contents, &options).ok()),
                Data::Bytes(bytes) => usvg::Tree::from_data(bytes, &options).ok(),
            };

            let _ = entry.insert(svg);
        }

        let _ = self.tree_hits.insert(id);
        self.trees.get(&id).unwrap().as_ref()
    }

    fn viewport_dimensions(&mut self, handle: &Handle) -> Option<Size<u32>> {
        let tree = self.load(handle)?;
        let size = tree.size();

        Some(Size::new(size.width() as u32, size.height() as u32))
    }

    fn draw(
        &mut self,
        handle: &Handle,
        color: Option<Color>,
        size: Size<u32>,
    ) -> Option<tiny_skia::PixmapRef<'_>> {
        if size.width == 0 || size.height == 0 {
            return None;
        }

        let key = RasterKey {
            id: handle.id(),
            color: color.map(Color::into_rgba8),
            size,
        };

        #[allow(clippy::map_entry)]
        if !self.rasters.contains_key(&key) {
            let tree = self.load(handle)?;

            let mut image = tiny_skia::Pixmap::new(size.width, size.height)?;

            let tree_size = tree.size().to_int_size();

            let target_size = if size.width > size.height {
                tree_size.scale_to_width(size.width)
            } else {
                tree_size.scale_to_height(size.height)
            };

            let transform = if let Some(target_size) = target_size {
                let tree_size = tree_size.to_size();
                let target_size = target_size.to_size();

                tiny_skia::Transform::from_scale(
                    target_size.width() / tree_size.width(),
                    target_size.height() / tree_size.height(),
                )
            } else {
                tiny_skia::Transform::default()
            };

            // SVG rendering can panic on malformed or complex vectors.
            // We catch panics to prevent crashes and continue gracefully.
            let render = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                resvg::render(tree, transform, &mut image.as_mut());
            }));

            if let Err(error) = render {
                log::warn!("SVG rendering for {handle:?} panicked: {error:?}");
            }

            if let Some([r, g, b, a]) = key.color {
                // Apply color filter. The tint's own alpha `a` is folded into
                // the glyph's coverage (the source premultiplied alpha in the
                // top byte) so a translucent tint fades the stroke, matching
                // how `text` treats a translucent colour. `a == 255` (opaque)
                // is a no-op. This composes multiplicatively with the separate
                // `Svg::opacity` blit (`PixmapPaint::opacity`), which is
                // applied when the raster is drawn, not here.
                for pixel in bytemuck::cast_slice_mut::<u8, u32>(image.data_mut()) {
                    let src_alpha = (*pixel >> 24) as u8;
                    let tinted_alpha = (u16::from(src_alpha) * u16::from(a) / 255) as u8;
                    *pixel = bytemuck::cast(
                        tiny_skia::ColorU8::from_rgba(b, g, r, tinted_alpha).premultiply(),
                    );
                }
            } else {
                // Swap R and B channels for `softbuffer` presentation
                for pixel in bytemuck::cast_slice_mut::<u8, u32>(image.data_mut()) {
                    *pixel = *pixel & 0xFF00_FF00
                        | ((0x0000_00FF & *pixel) << 16)
                        | ((0x00FF_0000 & *pixel) >> 16);
                }
            }

            let _ = self.rasters.insert(key, image);
        }

        let _ = self.raster_hits.insert(key);
        self.rasters.get(&key).map(tiny_skia::Pixmap::as_ref)
    }

    fn trim(&mut self) {
        self.trees.retain(|key, _| self.tree_hits.contains(key));
        self.rasters.retain(|key, _| self.raster_hits.contains(key));

        self.tree_hits.clear();
        self.raster_hits.clear();
    }
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("tree_hits", &self.tree_hits)
            .field("rasters", &self.rasters)
            .field("raster_hits", &self.raster_hits)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_turn_moves_the_filled_side() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect x="4" width="4" height="8"/></svg>"#;
        let mut pixmap = tiny_skia::Pixmap::new(8, 8).expect("Create pixmap");

        Pipeline::new().draw(
            &Handle::from_memory(svg.as_bytes()),
            None,
            Rectangle::with_size(Size::new(8.0, 8.0)),
            1.0,
            &mut pixmap.as_mut(),
            Transform::default(),
            Radians(std::f32::consts::FRAC_PI_2),
            None,
        );

        // The right side of the picture faces down after a clockwise turn.
        let alpha = |x, y| pixmap.pixel(x, y).expect("Pixel in bounds").alpha();
        assert_eq!((alpha(1, 6), alpha(6, 6)), (255, 255));
        assert_eq!((alpha(1, 1), alpha(6, 1)), (0, 0));
    }
}
