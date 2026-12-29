use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_quartz_core::{CALayer, kCAGravityResize};

use crate::engine::layer::{LayerSet, set_image};
use crate::geometry::Size;
use crate::platform::spaces::SurfaceKey;

pub struct ImageNode {
    pub size: Size,
    pub layers: LayerSet,
    image: CFRetained<CGImage>,
}

// Twice the screen leaves room for zooming in; Core Animation draws nothing at all beyond the second number.
const SCREENS: u32 = 2;
const LONGEST: u32 = 16_384;

impl ImageNode {
    pub fn new(path: &str, screen: u32) -> Option<Self> {
        let limit = screen.saturating_mul(SCREENS).min(LONGEST);
        Self::new_limited(path, limit, usize::MAX)
    }

    pub(super) fn new_limited(path: &str, limit: u32, budget: usize) -> Option<Self> {
        let (image, (width, height)) = crate::media::orient::upright_image(std::path::Path::new(path), limit)?;
        super::multi_live::retained_pixel_bytes(
            CGImage::bytes_per_row(Some(&image)),
            CGImage::height(Some(&image)),
            budget,
        )?;
        let size = Size::new(f64::from(width), f64::from(height));
        return Some(Self { size, layers: LayerSet::default(), image });
    }

    // Keep the original video geometry, including Center/custom zoom, while
    // sharing a single immutable decoded picture across all its surfaces.
    pub fn from_frame(image: CFRetained<CGImage>, size: Size) -> Self {
        let size = if size.w > 0.0 && size.h > 0.0 {
            size
        } else {
            let width = u32::try_from(CGImage::width(Some(&image))).map_or(0.0, f64::from);
            let height = u32::try_from(CGImage::height(Some(&image))).map_or(0.0, f64::from);
            Size::new(width, height)
        };
        return Self { size, layers: LayerSet::default(), image };
    }

    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        let layer = CALayer::layer();
        layer.setContentsGravity(unsafe { kCAGravityResize });
        set_image(&layer, &self.image);
        self.layers.add(key, layer, root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_picture_preserves_media_geometry_across_displays() {
        let picture = || crate::media::orient::image_from_pixels(4, 2, &[255; 4 * 2 * 4]).expect("image");
        let size = Size::new(3840.0, 2160.0);
        let frozen = ImageNode::from_frame(picture(), size);
        assert_eq!(frozen.size, size);
        let fallback = ImageNode::from_frame(picture(), Size::new(0.0, 0.0));
        assert_eq!(fallback.size, Size::new(4.0, 2.0));
    }
}
