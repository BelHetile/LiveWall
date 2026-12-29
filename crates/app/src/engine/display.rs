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

/// Narrow existing isolated QA profile shape, not an arbitrary production
/// environment override. It can only authorize the old public LIVE lane.
#[cfg(feature = "test-support")]
pub(super) fn qa_live_profile(paths: &crate::paths::Paths) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::path::Path;
    if cfg!(test) || crate::staging_active() || paths.media_root().is_some() {
        return false;
    }
    let (Some(data), Some(socket)) = (std::env::var_os("LIVEWALL_DATA_DIR"), std::env::var_os("LIVEWALL_SOCKET"))
    else {
        return false;
    };
    let data = Path::new(&data);
    let socket = Path::new(&socket);
    let (Ok(base), Ok(actual_data)) = (paths.control_dir().canonicalize(), data.canonicalize()) else {
        return false;
    };
    let Some(parent) = base.parent() else {
        return false;
    };
    let prefix = parent.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or_default();
    // SAFETY: reads only the process effective numeric user identity.
    let uid = unsafe { libc::geteuid() };
    let directory = |path: &Path| {
        std::fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o777 == 0o700)
    };
    base == actual_data
        && data.file_name().is_some_and(|name| name == "data")
        && base.file_name().is_some_and(|name| name == "data")
        && parent.parent() == Some(Path::new("/private/tmp"))
        && ["lwperf.", "lwscale.", "livewall-e2e-"].iter().any(|allowed| prefix.starts_with(*allowed))
        && directory(parent)
        && directory(data)
        && directory(&base)
        && socket.parent().and_then(|path| path.canonicalize().ok()).as_deref() == Some(parent)
        && socket.file_name().is_some_and(|name| name == "ipc.sock" || name == "control.sock")
        && std::fs::symlink_metadata(socket)
            .is_ok_and(|meta| meta.file_type().is_socket() && meta.uid() == uid && meta.mode() & 0o777 == 0o600)
}

/// Compatibility witness for the already-authorized ordinary native QA
/// renderer when the new production-only authority bridge is unavailable.
/// No session/Space/desktop lease authority is inferred from this read.
/// Staging, test unit processes and update-hold never invoke it.
#[cfg(feature = "test-support")]
pub(super) fn qa_single_physical(
    mtm: MainThreadMarker,
) -> Option<crate::platform::multi_display::SinglePhysicalDisplay> {
    if cfg!(test) || crate::staging_active() || crate::platform::default_screen::allowed() {
        return None;
    }
    let first = read_single_physical(mtm)?;
    let second = read_single_physical(mtm)?;
    (first == second).then_some(first)
}

#[cfg(feature = "test-support")]
fn read_single_physical(mtm: MainThreadMarker) -> Option<crate::platform::multi_display::SinglePhysicalDisplay> {
    use crate::platform::multi_display::SinglePhysicalDisplay;
    use crate::platform::multi_display_planner::{DisplayKey, Geometry};
    use objc2_core_graphics::{
        CGDisplayIsActive, CGDisplayIsAsleep, CGDisplayIsInMirrorSet, CGDisplayIsOnline, CGDisplayMirrorsDisplay,
        CGError, CGGetActiveDisplayList, CGGetOnlineDisplayList, CGMainDisplayID,
    };
    if crate::staging_active() {
        return None;
    }
    let screens = NSScreen::screens(mtm);
    if screens.count() != 1 {
        return None;
    }
    let screen = screens.objectAtIndex(0);
    let id = screen_number(&screen).filter(|id| *id != 0)?;
    let mut online = [0u32; 2];
    let mut active = [0u32; 2];
    let mut online_count = 0;
    let mut active_count = 0;
    // SAFETY: exact two-entry output arrays and initialized count locals.
    let online_status = unsafe { CGGetOnlineDisplayList(2, online.as_mut_ptr(), &raw mut online_count) };
    let active_status = unsafe { CGGetActiveDisplayList(2, active.as_mut_ptr(), &raw mut active_count) };
    if online_status != CGError::Success
        || active_status != CGError::Success
        || online_count != 1
        || active_count != 1
        || online[0] != id
        || active[0] != id
        || CGMainDisplayID() != id
        || !CGDisplayIsActive(id)
        || !CGDisplayIsOnline(id)
        || CGDisplayIsAsleep(id)
        || CGDisplayIsInMirrorSet(id)
        || CGDisplayMirrorsDisplay(id) != 0
    {
        return None;
    }
    let uuid = unsafe { objc2_color_sync::CGDisplayCreateUUIDFromDisplayID(id) };
    let name = objc2_core_foundation::CFUUID::new_string(None, Some(&uuid))?.to_string();
    let display = DisplayKey::parse(&name)?;
    let frame = screen.frame();
    let geometry = Geometry {
        x: frame.origin.x,
        y: frame.origin.y,
        width: frame.size.width,
        height: frame.size.height,
        scale: screen.backingScaleFactor(),
    };
    geometry.pixel_count()?;
    Some(SinglePhysicalDisplay { display, display_number: id, geometry })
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
