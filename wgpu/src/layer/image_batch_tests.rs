// Modified by enzUI contributors. See FORK.md.
use super::Layer;
use crate::core::{self, Background, Color, Rectangle, Transformation, Vector};
use crate::graphics::{Image, Layer as _};

const IMAGES_ENABLED: bool = cfg!(any(feature = "image", feature = "svg"));

fn commands() -> [Image; 2] {
    [
        Image::Raster {
            image: core::Image::new(core::image::Handle::from_rgba(1, 1, vec![255, 0, 0, 255])),
            bounds: Rectangle::new(core::Point::new(10.0, 20.0), core::Size::new(30.0, 40.0)),
            clip_bounds: Rectangle::new(core::Point::new(15.0, 25.0), core::Size::new(20.0, 30.0)),
        },
        Image::Vector {
            svg: core::Svg::new(core::svg::Handle::from_memory(
                b"<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/>".as_slice(),
            )),
            bounds: Rectangle::new(core::Point::new(60.0, 70.0), core::Size::new(80.0, 90.0)),
            clip_bounds: Rectangle::new(core::Point::new(65.0, 75.0), core::Size::new(70.0, 80.0)),
        },
    ]
}

fn layer() -> Layer {
    Layer::with_bounds(Rectangle::with_size(core::Size::new(200.0, 200.0)))
}

fn images(layer: &mut Layer) -> Vec<Image> {
    #[cfg(any(feature = "image", feature = "svg"))]
    {
        layer.images.iter_mut().map(|image| image.clone()).collect()
    }
    #[cfg(not(any(feature = "image", feature = "svg")))]
    {
        let _ = layer;
        Vec::new()
    }
}
