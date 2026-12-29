use objc2::MainThreadMarker;
use objc2_core_foundation::CGRect;

use crate::engine::gif::GifNode;
use crate::engine::image::ImageNode;
use crate::engine::layer::{LayerSet, without_actions};
use crate::engine::page::PageNode;
use crate::engine::scene::{Change, SceneNode};
use crate::engine::video::VideoNode;
use crate::engine::window::WallpaperWindow;
use crate::geometry::Size;
use crate::model::ItemKind;
use crate::platform::spaces::SurfaceKey;

pub enum Node {
    Video(VideoNode),
    Gif(GifNode),
    Image(ImageNode),
    Scene(Box<SceneNode>),
    Page(Box<PageNode>),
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

    pub fn attach(&mut self, key: &SurfaceKey, window: &WallpaperWindow) {
        let root = window.root();
        without_actions(|| match self {
            Self::Video(node) => node.attach(key, root),
            Self::Gif(node) => node.attach(key, root),
            Self::Image(node) => node.attach(key, root),
            Self::Scene(node) => node.attach(key, root),
            Self::Page(node) => node.attach(key, window),
        });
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
            // It fills the screen, whatever its shape.
            Self::Page(_) => Size::new(0.0, 0.0),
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

    pub fn page_mut(&mut self) -> Option<&mut PageNode> {
        return match self {
            Self::Page(node) => Some(node),
            _ => None,
        };
    }

    pub fn ready(&self, key: &SurfaceKey) -> bool {
        return match self {
            Self::Video(node) => node.problem().is_some() || node.shows_frame(key),
            Self::Scene(node) => node.ready(),
            Self::Page(node) => node.ready(),
            _ => true,
        };
    }

    pub fn problem(&self) -> Option<&str> {
        return match self {
            Self::Video(node) => node.problem(),
            Self::Gif(node) => node.problem(),
            Self::Scene(node) => node.problem(),
            Self::Page(node) => node.problem(),
            Self::Image(_) => None,
        };
    }

    // Whether the wallpaper gave its memory back and left a picture on the screen.
    pub fn unloaded(&self) -> bool {
        return match self {
            Self::Scene(node) => node.unloaded(),
            Self::Page(node) => node.unloaded(),
            _ => false,
        };
    }

    pub fn update(&mut self, mtm: MainThreadMarker) -> Change {
        return match self {
            Self::Scene(node) => node.update(),
            Self::Page(node) => node.update(mtm),
            _ => Change::Nothing,
        };
    }

    // Scenes and pages answer to the mouse while they play.
    pub fn answers(&self) -> bool {
        return match self {
            Self::Scene(node) => node.is_playing(),
            Self::Page(node) => node.is_playing(),
            _ => false,
        };
    }

    pub fn press(&self, down: bool) {
        match self {
            Self::Scene(node) => node.press(down),
            Self::Page(node) => node.press(down),
            _ => {}
        }
    }

    // Where on the screen it takes clicks right now.
    pub fn grip(&self, screen: CGRect) -> Option<CGRect> {
        return match self {
            Self::Scene(node) => node.grip(screen),
            Self::Page(node) => node.grip(screen),
            _ => None,
        };
    }

    pub fn show_cover(&self, key: &SurfaceKey, max_px: usize) {
        match self {
            Self::Scene(node) => node.show_cover(key, max_px),
            Self::Page(node) => node.show_cover(key, max_px),
            _ => {}
        }
    }
}
