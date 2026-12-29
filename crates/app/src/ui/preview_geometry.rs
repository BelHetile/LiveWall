//! The preview uses the same geometry solver as the desktop surfaces.
//! Resolve in physical screen pixels (important for Center), then project
//! into an aspect-correct viewport without opening another media decoder.

use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_quartz_core::{CALayer, CATransaction};
use proto::{FillMode, Geometry};

use crate::geometry::{self, Size};
use crate::ui::view::Item;

#[derive(Clone, Copy, PartialEq)]
pub struct Crop {
    mode: FillMode,
    geometry: Geometry,
    media: Size,
    screen: Size,
}

impl Crop {
    pub fn from_item(item: &Item, screen: Size) -> Self {
        let settings = &item.settings;
        Self {
            mode: if item.kind == crate::model::ItemKind::Web { FillMode::Stretch } else { settings.mode },
            geometry: Geometry { x: settings.x, y: settings.y, zoom: settings.zoom },
            media: Size::new(f64::from(item.width), f64::from(item.height)),
            screen,
        }
    }

    fn frames(self, bounds: CGSize) -> (CGRect, CGRect) {
        let extent = |value: f64| {
            if value.is_finite() { value.max(0.0) } else { 0.0 }
        };
        let (w, h) = (extent(bounds.width), extent(bounds.height));
        let screen = self.screen;
        if screen.w <= 0.0 || screen.h <= 0.0 || !screen.w.is_finite() || !screen.h.is_finite() {
            let frame = CGRect::new(CGPoint::ZERO, CGSize::new(w, h));
            return (frame, frame);
        }
        let scale = (w / screen.w).min(h / screen.h);
        let size = CGSize::new(screen.w * scale, screen.h * scale);
        let viewport = CGRect::new(CGPoint::new((w - size.width) / 2.0, (h - size.height) / 2.0), size);
        let place = geometry::resolve(self.mode, self.geometry, self.media, screen).rect;
        let media =
            CGRect::new(CGPoint::new(place.x * scale, place.y * scale), CGSize::new(place.w * scale, place.h * scale));
        (viewport, media)
    }

    pub fn apply(self, clip: &CALayer, media: &CALayer, bounds: CGSize) {
        let (viewport, frame) = self.frames(bounds);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        clip.setFrame(viewport);
        media.setFrame(frame);
        CATransaction::commit();
    }
}

/// No-follow identity for owned media while a preview worker runs. Metadata
/// alone (mtime) is insufficient when a path is replaced with an alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceStamp {
    canonical: std::path::PathBuf,
    dev: u64,
    ino: u64,
    bytes: u64,
    modified: Option<std::time::SystemTime>,
    directory: bool,
}

pub fn managed_stamp(path: &std::path::Path) -> Option<SourceStamp> {
    use std::os::unix::fs::MetadataExt;
    let read = || {
        let metadata = std::fs::symlink_metadata(path).ok()?;
        if metadata.file_type().is_symlink()
            || (!metadata.is_file() && !metadata.is_dir())
            || (metadata.is_file() && metadata.nlink() != 1)
        {
            return None;
        }
        Some((metadata.dev(), metadata.ino(), metadata.len(), metadata.modified().ok(), metadata.is_dir()))
    };
    let before = read()?;
    let canonical = path.canonicalize().ok()?;
    let (dev, ino, bytes, modified, directory) = read()?;
    if before != (dev, ino, bytes, modified, directory) {
        return None;
    }
    Some(SourceStamp { canonical, dev, ino, bytes, modified, directory })
}

fn preview_available(reference: bool, availability: crate::model::Availability, recovery_held: bool) -> bool {
    use crate::model::Availability;
    !recovery_held
        && availability != Availability::Unavailable
        && (!reference || availability == Availability::Available)
}

/// A reopened unresolved production installer retains a read-only recovery
/// projection. Neither that state nor unavailable App authority may start
/// local preview playback or resume a retained native AV player.
pub(super) fn local_playback_allowed() -> bool {
    !crate::staging_active() && crate::app::with(|app| !app.update_recovery_held()).unwrap_or(false)
}

pub fn model_source_matches(app: &crate::app::App, item: &crate::model::Item) -> bool {
    preview_available(item.is_external(), item.availability, app.update_recovery_held())
        && (!item.is_external() || !app.library().is_private(item))
        && app.source_path_available(item.id)
}

pub fn source_matches(item: &Item) -> bool {
    if !preview_available(item.reference, item.availability, false) {
        return false;
    }
    crate::app::with(|app| {
        app.library().items.iter().find(|entry| entry.id == item.id).is_some_and(|entry| {
            std::path::Path::new(&entry.path) == item.path
                && entry.source_fingerprint().copied() == item.source_fingerprint
                && model_source_matches(app, entry)
        })
    })
    .unwrap_or(false)
}

pub fn screen_size(mtm: MainThreadMarker) -> Size {
    if crate::staging_active() {
        return Size::new(1920.0, 1080.0);
    }
    // Match the current primary-only renderer, not whichever display owns
    // the focused Library window. Future multi-display targets supply their
    // own verified frame/scale instead of guessing here.
    let screens = NSScreen::screens(mtm);
    if screens.count() == 0 {
        return Size::new(1920.0, 1200.0);
    }
    let screen = screens.objectAtIndex(0);
    let frame = screen.frame();
    let scale = screen.backingScaleFactor();
    Size::new(frame.size.width * scale, frame.size.height * scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unavailable_managed_and_unvalidated_external_preview_are_denied() {
        use crate::model::Availability;
        assert!(!preview_available(false, Availability::Unavailable, false));
        assert!(!preview_available(true, Availability::Unavailable, false));
        assert!(!preview_available(true, Availability::Unknown, false));
        assert!(preview_available(true, Availability::Available, false));
        assert!(preview_available(false, Availability::Available, false));
        // Recovery-held state wins before source authorization or any decode.
        for reference in [false, true] {
            for availability in [Availability::Unknown, Availability::Available, Availability::Unavailable] {
                assert!(!preview_available(reference, availability, true));
            }
        }
    }

    #[test]
    fn center_preserves_physical_size_and_target_aspect() {
        let crop = Crop {
            mode: FillMode::Center,
            geometry: Geometry::default(),
            media: Size::new(400.0, 200.0),
            screen: Size::new(2000.0, 1000.0),
        };
        let (clip, media) = crop.frames(CGSize::new(300.0, 300.0));
        assert!((clip.origin.y - 75.0).abs() < 1e-6);
        assert!((clip.size.height - 150.0).abs() < 1e-6);
        assert!((media.size.width - 60.0).abs() < 1e-6);
        assert!((media.origin.x - 120.0).abs() < 1e-6);
    }

    #[test]
    fn fill_pan_uses_desktop_overflow_inside_clipped_viewport() {
        let crop = Crop {
            mode: FillMode::Fill,
            geometry: Geometry { x: 1.0, y: 0.0, zoom: 1.0 },
            media: Size::new(2000.0, 1000.0),
            screen: Size::new(1000.0, 1000.0),
        };
        let (clip, media) = crop.frames(CGSize::new(400.0, 200.0));
        assert!((clip.origin.x - 100.0).abs() < 1e-6);
        assert!((media.origin.x).abs() < 1e-6);
        assert!((media.size.width - 400.0).abs() < 1e-6);
    }
}
