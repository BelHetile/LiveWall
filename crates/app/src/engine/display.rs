use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNumber, NSString};

pub struct Display {
    pub uuid: String,
    pub id: u32,
    pub frame: CGRect,
    pub scale: f64,
}

impl Display {
    pub fn main(mtm: MainThreadMarker) -> Self {
        if crate::staging_active() {
            return Self::synthetic();
        }
        let screens = NSScreen::screens(mtm);
        if screens.count() == 0 {
            return Self { uuid: String::new(), id: 0, frame: CGRect::ZERO, scale: 1.0 };
        }
        let screen = screens.objectAtIndex(0);
        return Self {
            uuid: uuid(&screen),
            id: screen_number(&screen).unwrap_or(0),
            frame: screen.frame(),
            scale: screen.backingScaleFactor(),
        };
    }

    pub(super) fn synthetic() -> Self {
        Self {
            uuid: "qa-staging-display".into(),
            id: 0, // never an actual native display authority
            frame: CGRect::new(CGPoint::ZERO, CGSize::new(1920.0, 1080.0)),
            scale: 1.0,
        }
    }

    // The menu bar and the Dock can change at any time, so this is read fresh instead of cached.
    pub fn usable(&self, mtm: MainThreadMarker) -> CGRect {
        if crate::staging_active() || self.id == 0 && self.uuid == "qa-staging-display" {
            return self.frame;
        }
        let screens = NSScreen::screens(mtm);
        if screens.count() == 0 {
            return self.frame;
        }
        return screens.objectAtIndex(0).visibleFrame();
    }

    pub fn max_px(&self) -> u32 {
        let width = pixel_size(self.frame.size.width * self.scale);
        let height = pixel_size(self.frame.size.height * self.scale);
        return width.max(height);
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pixel_size(points: f64) -> u32 {
    if !points.is_finite() || points <= 0.0 {
        return 0;
    }
    return points.min(f64::from(u32::MAX)) as u32;
}

fn screen_number(screen: &NSScreen) -> Option<u32> {
    let description = screen.deviceDescription();
    return description
        .objectForKey(&NSString::from_str("NSScreenNumber"))
        .and_then(|value| value.downcast_ref::<NSNumber>().map(NSNumber::unsignedIntValue));
}

/// A lease must identify the actual physical display, not a localized name
/// or a guessed/reused numerical ID. Disconnected displays are unknown.
pub(super) fn lease_uuid(mtm: MainThreadMarker, display: u32) -> Option<String> {
    if crate::staging_active() {
        return None;
    }
    let screens = NSScreen::screens(mtm);
    let identifier = (0..screens.count())
        .find_map(|index| screen_number(&screens.objectAtIndex(index)).filter(|identifier| *identifier == display))?;
    let uuid = unsafe { objc2_color_sync::CGDisplayCreateUUIDFromDisplayID(identifier) };
    objc2_core_foundation::CFUUID::new_string(None, Some(&uuid)).map(|string| string.to_string())
}

pub(super) fn lease_displays(mtm: MainThreadMarker) -> Option<Vec<(u32, String)>> {
    if crate::staging_active() {
        return None;
    }
    let screens = NSScreen::screens(mtm);
    (0..screens.count())
        .map(|index| {
            let id = screen_number(&screens.objectAtIndex(index))?;
            Some((id, lease_uuid(mtm, id)?))
        })
        .collect()
}

fn uuid(screen: &NSScreen) -> String {
    if let Some(identifier) = screen_number(screen) {
        let uuid = unsafe { objc2_color_sync::CGDisplayCreateUUIDFromDisplayID(identifier) };
        if let Some(string) = objc2_core_foundation::CFUUID::new_string(None, Some(&uuid)) {
            return string.to_string();
        }
    }
    return screen.localizedName().to_string();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_display_geometry_has_no_native_display_authority() {
        let display = Display::synthetic();
        assert_eq!(display.id, 0);
        assert_eq!(display.uuid, "qa-staging-display");
        assert_eq!(display.max_px(), 1920);
        assert_eq!(display.frame.size, CGSize::new(1920.0, 1080.0));
    }
}
