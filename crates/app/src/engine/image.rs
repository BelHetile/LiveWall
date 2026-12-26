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
        let (image, (width, height)) = crate::media::orient::upright_image(std::path::Path::new(path), limit)?;
        let size = Size::new(f64::from(width), f64::from(height));
        return Some(Self { size, layers: LayerSet::default(), image });
    }

    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        let layer = CALayer::layer();
        layer.setContentsGravity(unsafe { kCAGravityResize });
        set_image(&layer, &self.image);
        self.layers.add(key, layer, root);
    }
}
