use objc2_core_foundation::CGRect;
use objc2_quartz_core::CALayer;

use crate::engine::gif::GifNode;
use crate::engine::image::ImageNode;
use crate::engine::layer::{LayerSet, without_actions};
use crate::engine::page::PageNode;
use crate::engine::scene::SceneNode;
use crate::engine::video::VideoNode;
use crate::geometry::Size;
use crate::model::ItemKind;
use crate::platform::spaces::SurfaceKey;

pub enum Node {
    Video(VideoNode),
    Gif(GifNode),
    Image(ImageNode),
    Scene(SceneNode),
    Page(PageNode),
}

impl Node {
    pub fn kind(&self) -> ItemKind {
        return match self {
            Self::Video(_) => ItemKind::Video,
            Self::Gif(_) => ItemKind::Gif,
            Self::Image(_) => ItemKind::Image,
            Self::Scene(_) => ItemKind::Scene,
            Self::Page(_) => ItemKind::Web,
        };
    }

    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        without_actions(|| match self {
            Self::Video(node) => node.attach(key, root),
            Self::Gif(node) => node.attach(key, root),
            Self::Image(node) => node.attach(key, root),
            Self::Scene(node) => node.attach(key, root),
            Self::Page(node) => node.attach(key, root),
        });
    }

    pub fn set_frame(&mut self, key: &SurfaceKey, frame: CGRect) {
        match self {
            Self::Video(node) => node.layers.set_frame(key, frame),
            Self::Gif(node) => node.layers.set_frame(key, frame),
            Self::Image(node) => node.layers.set_frame(key, frame),
            Self::Scene(node) => node.set_frame(key, frame),
            Self::Page(node) => node.set_frame(key, frame),
        }
    }

    pub fn layers(&self) -> &LayerSet {
        return match self {
            Self::Video(node) => &node.layers,
            Self::Gif(node) => &node.layers,
            Self::Image(node) => &node.layers,
            Self::Scene(node) => &node.layers,
            Self::Page(node) => &node.layers,
        };
    }

    pub fn layers_mut(&mut self) -> &mut LayerSet {
        return match self {
            Self::Video(node) => &mut node.layers,
            Self::Gif(node) => &mut node.layers,
            Self::Image(node) => &mut node.layers,
            Self::Scene(node) => &mut node.layers,
            Self::Page(node) => &mut node.layers,
        };
    }

    pub fn size(&self) -> Size {
        return match self {
            Self::Video(node) => node.size,
            Self::Gif(node) => node.size,
            Self::Image(node) => node.size,
            Self::Scene(node) => node.size,
            Self::Page(node) => node.size,
        };
    }

    pub fn video(&self) -> Option<&VideoNode> {
        return match self {
            Self::Video(node) => Some(node),
            _ => None,
        };
    }

    pub fn video_mut(&mut self) -> Option<&mut VideoNode> {
        return match self {
            Self::Video(node) => Some(node),
            _ => None,
        };
    }

    pub fn gif_mut(&mut self) -> Option<&mut GifNode> {
        return match self {
            Self::Gif(node) => Some(node),
            _ => None,
        };
    }

    pub fn scene(&self) -> Option<&SceneNode> {
        return match self {
            Self::Scene(node) => Some(node),
            _ => None,
        };
    }

    pub fn scene_mut(&mut self) -> Option<&mut SceneNode> {
        return match self {
            Self::Scene(node) => Some(node),
            _ => None,
        };
    }

    pub fn page(&self) -> Option<&PageNode> {
        return match self {
            Self::Page(node) => Some(node),
            _ => None,
        };
    }

    pub fn page_mut(&mut self) -> Option<&mut PageNode> {
        return match self {
            Self::Page(node) => Some(node),
            _ => None,
        };
    }
}
