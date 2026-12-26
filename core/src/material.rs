// Modified by enzUI contributors. See FORK.md.
//! Backdrop material and renderer support.
//!
//! [`Material`] describes a region in logical pixels that filters the content
//! underneath it. Query [`Renderer::material_support`](crate::Renderer::material_support)
//! before using [`Renderer::start_layer_material`](crate::Renderer::start_layer_material).
//! Unsupported backends need an opaque fallback. [`Uniform::new`] scales
//! the parameters to physical pixels for the composite shader.

use crate::{Color, Point, Rectangle, Size};

/// The active backend's backdrop-filtering support and blur limit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Support {
    /// The backend cannot sample the backdrop: unsupported target format,
    /// unsupported backend, a lost device, or a platform preference for
    /// reduced transparency or increased contrast.
    Unsupported,
    /// The backend filters a sampled backdrop, with a ceiling on the filter
    /// radius it will spend a pass on.
    Optical {
        /// The largest blur sigma, in logical pixels, the backend honours.
        max_blur_sigma: f32,
    },
}

impl Support {
    /// The backend's blur ceiling, if it filters at all.
    pub fn max_blur_sigma(self) -> Option<f32> {
        match self {
            Self::Unsupported => None,
            Self::Optical { max_blur_sigma } => Some(max_blur_sigma),
        }
    }

    /// Whether this backend filters a sampled backdrop.
    pub fn is_optical(self) -> bool {
        matches!(self, Self::Optical { .. })
    }
}

/// Backdrop filtering and tint parameters for one region, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Material {
    /// Corner radii of the region, clockwise from the top left.
    pub radii: [f32; 4],
    /// Gaussian sigma of the backdrop blur.
    pub blur_sigma: f32,
    /// Gain applied to the refracted displacement; `0.0` removes refraction
    /// without removing the blur.
    pub refraction: f32,
    /// Lateral width of the refracting bevel, measured inward. At `0.0` a
    /// refracting material is liquid glass; see [`is_liquid`](Self::is_liquid).
    pub bevel_width: f32,
    /// Refractive index of the slab. `1.0` or below does not refract.
    pub index_of_refraction: f32,
    /// Per-channel spread of the refractive index.
    pub dispersion: f32,
    /// Strength of the colour that bleeds inward from behind the rim.
    pub color_diffusion: f32,
    /// How far that colour reaches inward.
    pub color_reach: f32,
    /// Distance a refracted ray travels to the backing plane.
    pub optical_depth: f32,
    /// The material's own colour: the tint mixed into the filtered backdrop,
    /// and the colour an unsupported backend must fill the region with.
    pub tint: Color,
    /// How much of `tint` is mixed in. `1.0` is fully opaque, so the backdrop
    /// is not worth sampling.
    pub tint_opacity: f32,
    /// Saturation applied to the filtered backdrop.
    pub saturation: f32,
    /// Edge highlight strength (the library's `edgeHighlight`).
    pub highlight: f32,
    /// Brightness change of the glass, `-0.5` to `0.5`.
    pub brightness: f32,
    /// Direction of the light, in degrees.
    pub light_angle: f32,
    /// Exponent of the bevel's cross-section profile.
    pub profile_curvature: f32,
    /// How strongly the filtered backdrop is pulled toward a legible
    /// luminance under the region's own content.
    pub contrast_protection: f32,
    /// Inset within which contrast protection reaches full strength. The rim
    /// itself is protected at 70%.
    pub protected_inset: f32,
    /// A key under which the renderer measures the backdrop's average
    /// brightness, for content that adapts its ink to it; `0` measures
    /// nothing. Read the result back with
    /// [`Renderer::material_luminance`](crate::Renderer::material_luminance).
    pub probe: u64,
    /// Measure the backdrop under [`probe`](Self::probe) without drawing
    /// the region: for adaptive content that must not appear before it knows
    /// its ink.
    pub measure_only: bool,
    /// Non-zero: the caller vouches that the backdrop beneath this region is
    /// static under this key (a wallpaper, say) while the key stays the same.
    /// The backend may then filter the whole backdrop once and composite the
    /// region from that cache in later frames, wherever the region moves.
    /// `0` samples the live backdrop every frame.
    pub backdrop_key: u64,
}

impl Material {
    /// Whether the region is opaque, so sampling a backdrop would not change
    /// one pixel of it.
    pub fn is_opaque(&self) -> bool {
        self.tint_opacity >= 1.0
    }

    /// Whether this material displaces the backdrop at all.
    pub fn refracts(&self) -> bool {
        self.refraction > 0.0 && self.index_of_refraction > 1.0 && self.optical_depth > 0.0
    }

    /// Whether this is liquid glass: a face without a bevel that still
    /// refracts, so its whole surface bends the backdrop in uneven folds.
    pub fn is_liquid(&self) -> bool {
        self.bevel_width <= 0.0 && self.refraction > 0.0 && self.optical_depth > 0.0
    }

    /// Clamps blur to the renderer's limit, returning `None` if unsupported.
    pub fn within(self, support: Support) -> Option<Self> {
        let max_blur_sigma = support.max_blur_sigma()?;

        Some(Self {
            blur_sigma: self.blur_sigma.min(max_blur_sigma.max(0.0)),
            ..self
        })
    }

    /// Half of the shorter side of `size`: the cap every optical length obeys.
    fn short_half(size: Size) -> f32 {
        if size.width <= 0.0 || size.height <= 0.0 {
            0.0
        } else {
            size.width.min(size.height) / 2.0
        }
    }

    /// The single radius the composite pass evaluates its signed distance
    /// field with: the largest declared corner, capped to the shape.
    pub fn uniform_radius(&self, size: Size) -> f32 {
        self.radii
            .iter()
            .copied()
            .filter(|radius| radius.is_finite())
            .fold(0.0_f32, f32::max)
            .clamp(0.0, Self::short_half(size))
    }

    /// Bevel width in logical pixels, capped at half the shorter side.
    pub fn effective_bevel_width(&self, size: Size) -> f32 {
        let short_half = Self::short_half(size);

        if short_half <= 0.0 {
            return 0.0;
        }

        self.bevel_width.min(short_half).max(0.0)
    }

    /// The refraction scale, in logical pixels: `0.75 ×` it is how far the
    /// steepest part of the edge would sample at unit gain and slope. Zero
    /// for an empty shape.
    pub fn effective_optical_depth(&self, size: Size) -> f32 {
        if Self::short_half(size) <= 0.0 {
            return 0.0;
        }

        self.optical_depth.max(0.0)
    }

    /// Inward displacement in logical pixels at distance `inside` from the silhouette.
    /// Refraction is zero across the flat top or when optical depth or gain is zero.
    pub fn displacement_at(&self, size: Size, inside: f32) -> f32 {
        let rim = self.effective_bevel_width(size);

        if rim <= 0.0 || !inside.is_finite() || inside < 0.0 || self.index_of_refraction <= 1.0 {
            return 0.0;
        }

        let depth = self.effective_optical_depth(size);
        let thickness = rim_height(inside, rim) / rim;

        rim_slope(inside, rim)
            * (1.0 - 1.0 / self.index_of_refraction)
            * self.refraction
            * depth
            * 0.75
            * (2.0 + 0.5 * thickness)
    }

    /// The supremum of every sample offset a fragment applies, in logical
    /// pixels: the inward bend, the small pull toward the centre and the
    /// chromatic fringe. The sampled source is padded by this.
    pub fn max_displacement(&self, size: Size) -> f32 {
        if Self::short_half(size) <= 0.0 {
            return 0.0;
        }

        // The folds are lower on a thin surface, as in the shader.
        if self.is_liquid() {
            let thin = (Self::short_half(size) / 110.0).clamp(0.3, 1.0);
            return self.refraction.abs()
                * self.optical_depth
                * thin
                * (1.0 + self.dispersion.max(0.0));
        }

        let rim = self.effective_bevel_width(size);
        let fringe = CHROMA_PER_DISPERSION * self.dispersion.max(0.0);

        if rim <= 0.0 || self.index_of_refraction <= 1.0 {
            return fringe;
        }

        let bend = (0..=64)
            .map(|step| self.displacement_at(size, rim * step as f32 / 64.0))
            .fold(0.0_f32, f32::max);
        let pull = CENTRE_PULL * self.refraction;

        bend + pull + fringe
    }

    /// Padding in logical pixels for blur, displacement, and bilinear sampling.
    /// Include it so the source edge does not bleed into the material.
    pub fn sample_padding(&self, size: Size) -> f32 {
        let diffusion_sigma = if self.color_diffusion > 0.0 {
            self.color_reach
        } else {
            0.0
        };

        3.0 * self.blur_sigma.max(diffusion_sigma) + self.max_displacement(size) + 1.0
    }

    /// The sigma of the second, wider filter this material needs, if any.
    ///
    /// `None` means the composite can read the blurred source for both.
    pub fn diffusion_sigma(&self) -> Option<f32> {
        (self.color_diffusion > 0.0 && self.color_reach > self.blur_sigma)
            .then_some(self.color_reach)
    }
}

/// The height, in the unit of `rim`, of a glass edge rounded with radius
/// `rim`, `inside` units in from the silhouette.
///
/// A quarter circle: zero at the silhouette, rising steeply, and flat at
/// `rim` from there in. The shader's twin must agree.
pub fn rim_height(inside: f32, rim: f32) -> f32 {
    if inside <= 0.0 || rim <= 0.0 {
        0.0
    } else if inside >= rim {
        rim
    } else {
        (inside * (2.0 * rim - inside)).sqrt()
    }
}

/// The rim's slope at `inside`, by the same central difference the shader
/// takes, `SLOPE_STEP` either side. Finite at the silhouette, where the exact
/// slope is infinite, and zero on the flat top.
pub fn rim_slope(inside: f32, rim: f32) -> f32 {
    (rim_height(inside + SLOPE_STEP, rim) - rim_height(inside - SLOPE_STEP, rim))
        / (2.0 * SLOPE_STEP)
}

/// Half the central difference the rim's slope is taken over, in logical
/// pixels.
pub const SLOPE_STEP: f32 = 2.0;

/// The largest pull toward the centre a fully refracting face applies, in
/// logical pixels.
pub const CENTRE_PULL: f32 = 4.0;

/// The chromatic fringe, in logical pixels, per unit of dispersion (the
/// library's `chromAberration × 36`).
pub const CHROMA_PER_DISPERSION: f32 = 36.0;

/// Composite shader parameters in physical pixels.
///
/// Layout must match the eight 16-byte-aligned vectors in shader/material.wgsl.
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Uniform {
    /// Target width, target height, scale factor, reserved.
    pub surface: [f32; 4],
    /// Region centre x and y, then half width and half height.
    pub region: [f32; 4],
    /// Corner radius, bevel width, optical depth, profile curvature.
    pub shape: [f32; 4],
    /// Refraction gain, index of refraction, dispersion, blur sigma.
    pub optics: [f32; 4],
    /// Tint opacity, saturation, colour diffusion, diffusion reach.
    pub color: [f32; 4],
    /// Highlight, brightness, light angle in radians, contrast protection.
    pub finish: [f32; 4],
    /// The tint colour's red, green and blue channels, then its alpha.
    pub tint: [f32; 4],
    /// Protected inset, the sampled source's origin x and y, and whether the
    /// region must paint its opaque fallback instead of filtering.
    pub policy: [f32; 4],
}

impl Uniform {
    /// The number of floats in the block.
    pub const FLOATS: usize = 32;

    /// The block's size in bytes.
    pub const SIZE: u64 = 128;

    /// Builds composite parameters for one region.
    ///
    /// `region` and `target` use logical pixels. `source_origin` uses physical
    /// pixels. With `fallback`, the tint is drawn at full opacity.
    pub fn new(
        material: &Material,
        region: Rectangle,
        target: Size,
        source_origin: Point,
        scale: f32,
        fallback: bool,
    ) -> Self {
        let size = region.size();
        let center = region.center();

        Self {
            surface: [target.width * scale, target.height * scale, scale, 0.0],
            region: [
                center.x * scale,
                center.y * scale,
                region.width * scale / 2.0,
                region.height * scale / 2.0,
            ],
            shape: [
                material.uniform_radius(size) * scale,
                material.effective_bevel_width(size) * scale,
                material.effective_optical_depth(size) * scale,
                material.profile_curvature,
            ],
            optics: [
                material.refraction,
                material.index_of_refraction,
                material.dispersion,
                material.blur_sigma * scale,
            ],
            color: [
                material.tint_opacity,
                material.saturation,
                material.color_diffusion,
                material.color_reach * scale,
            ],
            finish: [
                material.highlight,
                material.brightness,
                material.light_angle.to_radians(),
                material.contrast_protection,
            ],
            tint: [
                material.tint.r,
                material.tint.g,
                material.tint.b,
                material.tint.a,
            ],
            policy: [
                material.protected_inset * scale,
                source_origin.x,
                source_origin.y,
                if fallback { 1.0 } else { 0.0 },
            ],
        }
    }

    /// The block as the floats the backend uploads.
    pub fn floats(&self) -> [f32; Self::FLOATS] {
        let mut floats = [0.0; Self::FLOATS];
        let blocks = [
            self.surface,
            self.region,
            self.shape,
            self.optics,
            self.color,
            self.finish,
            self.tint,
            self.policy,
        ];

        for (slot, value) in floats
            .iter_mut()
            .zip(blocks.iter().flat_map(|block| block.iter()))
        {
            *slot = *value;
        }

        floats
    }
}
