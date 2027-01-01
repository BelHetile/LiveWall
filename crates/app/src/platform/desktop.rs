use std::ffi::c_void;
use std::ptr::{self, NonNull};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSScreen, NSWorkspace, NSWorkspaceDesktopImageOptionKey};
use objc2_core_foundation::{
    CFArray, CFData, CFDictionary, CFNumber, CFPropertyListFormat, CFRetained, CFString, CFType,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use plist::Value;

use crate::cf::{cf_ref, cf_string, file_url};
use crate::platform::multi_display::display_uuid;

/// Only for the probe.
pub fn note(text: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open("/tmp/lw-trace.txt") {
        let _ = writeln!(file, "{} {text}", jiff::Zoned::now().strftime("%H:%M:%S%.3f"));
    }
}

/// The picture every Mac comes with.
pub const MAC_PICTURE: &str = "/System/Library/CoreServices/DefaultDesktop.heic";

/// Where macOS writes down what the desktops show. This is not documented, so whatever looks different means nothing.
const RECORDS: &str = "Library/Application Support/com.apple.wallpaper/Store/Index.plist";

const HI_SERVICES: &std::ffi::CStr =
    c"/System/Library/Frameworks/ApplicationServices.framework/Frameworks/HIServices.framework/HIServices";

type CopyPicture = unsafe extern "C" fn(u32, i32, *const c_void) -> *mut c_void;
type SetPicture = unsafe extern "C" fn(u32, *const c_void, i32, i32, *const c_void);

#[derive(Clone, Copy)]
struct SpaceFns {
    copy: CopyPicture,
    set: SetPicture,
    shows_mac_picture: fn(u32, &str) -> bool,
}

static SYMBOLS: std::sync::OnceLock<Option<SpaceFns>> = std::sync::OnceLock::new();

#[derive(Clone, Copy)]
pub struct DesktopApi {
    space: Option<SpaceFns>,
}

impl DesktopApi {
    pub fn load() -> Self {
        if crate::staging_active() {
            return Self::disabled();
        }
        return Self { space: *SYMBOLS.get_or_init(resolve) };
    }

    pub(crate) const fn disabled() -> Self {
        Self { space: None }
    }

    pub fn per_space(&self) -> bool {
        return !crate::staging_active() && self.space.is_some();
    }

    pub fn copy(&self, display: u32, space: &str) -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
        if crate::staging_active() {
            return None;
        }
        let fns = self.space?;
        let name = CFString::from_str(space);
        let raw = unsafe { (fns.copy)(display, 0, CFRetained::as_ptr(&name).as_ptr().cast()) };
        let pointer = NonNull::new(raw.cast::<CFDictionary>())?;
        let config = unsafe { CFRetained::from_raw(pointer) };
        let config = unsafe { CFRetained::cast_unchecked(config) };
        return Some(if is_empty(&config) && (fns.shows_mac_picture)(display, space) {
            still_config(MAC_PICTURE)
        } else {
            config
        });
    }

    /// True means the native void setter was actually invoked, never that
    /// macOS confirmed the requested wallpaper. Staging cannot invoke it.
    pub fn set(&self, display: u32, config: &CFDictionary<CFString, CFType>, space: &str) -> bool {
        if crate::staging_active() {
            return false;
        }
        let Some(fns) = self.space else { return false };
        let space = CFString::from_str(space);
        note(&format!("native set on '{space}' of {display}: {:?}", image_path(config)));
        unsafe {
            (fns.set)(display, std::ptr::from_ref(config).cast(), 0, 0, CFRetained::as_ptr(&space).as_ptr().cast());
        }
        true
    }
}

pub fn screen_path(mtm: MainThreadMarker, display: u32) -> Option<String> {
    if crate::staging_active() {
        return None;
    }
    let screen = screen_for(mtm, display)?;
    let url = NSWorkspace::sharedWorkspace().desktopImageURLForScreen(&screen)?;
    return url.path().map(|value| value.to_string());
}

pub fn screen_set(mtm: MainThreadMarker, display: u32, path: &str) -> Result<(), String> {
    if crate::staging_active() {
        return Err("System wallpaper setters are unavailable in staging.".into());
    }
    let screen = screen_for(mtm, display).ok_or_else(|| format!("no screen for display {display}"))?;
    let url = file_url(path);
    let options = NSDictionary::<NSWorkspaceDesktopImageOptionKey, AnyObject>::new();
    return unsafe {
        NSWorkspace::sharedWorkspace().setDesktopImageURL_forScreen_options_error(&url, &screen, &options)
    }
    .map_err(|error| error.localizedDescription().to_string());
}

fn resolve() -> Option<SpaceFns> {
    if crate::staging_active() {
        return None;
    }
    unsafe {
        let handle = libc::dlopen(HI_SERVICES.as_ptr(), libc::RTLD_LAZY);
        if handle.is_null() {
            return None;
        }
        let copy = libc::dlsym(handle, c"DesktopPictureCopyDisplayForSpace".as_ptr());
        let set = libc::dlsym(handle, c"DesktopPictureSetDisplayForSpace".as_ptr());
        if copy.is_null() || set.is_null() {
            return None;
        }
        return Some(SpaceFns {
            copy: std::mem::transmute::<*mut c_void, CopyPicture>(copy),
            set: std::mem::transmute::<*mut c_void, SetPicture>(set),
            shows_mac_picture,
        });
    }
}

/// macOS 15 does not name the picture every Mac comes with, and set by its name it is that nameless one again. In newer
/// systems the nameless one can move and the named one is a picture like any other. For an app made with the tools of
/// macOS 15 those begin with the number 16.
fn shows_mac_picture(display: u32, space: &str) -> bool {
    if objc2::available!(macos = 16.0) {
        return false;
    }
    let records = crate::paths::account_home().ok().and_then(|home| Value::from_file(home.join(RECORDS)).ok());
    records.zip(display_uuid(display)).is_some_and(|(records, display)| only_mac_picture(&records, &display, space))
}

/// Of a picture with a file macOS tells the name. So a nameless desktop shows something else that is written down for it.
fn only_mac_picture(records: &Value, display: &str, space: &str) -> bool {
    fn inside<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
        value?.as_dictionary()?.get(key)
    }
    let records = Some(records);
    let desktop = inside(inside(records, "Spaces"), space);
    let written = [
        inside(records, "AllSpacesAndDisplays"),
        inside(inside(desktop, "Displays"), display),
        inside(desktop, "Default"),
        inside(inside(records, "Displays"), display),
        inside(records, "SystemDefault"),
    ];
    let pictures = written.into_iter().filter_map(|one| inside(one, "Desktop").or_else(|| inside(one, "Linked")));
    let mut nameless = pictures
        .flat_map(|one| inside(inside(Some(one), "Content"), "Choices").and_then(Value::as_array).into_iter().flatten())
        .map(|choice| inside(Some(choice), "Provider").and_then(Value::as_string)?.rsplit('.').next())
        .filter(|provider| *provider != Some("image"))
        .peekable();
    nameless.peek().is_some() && nameless.all(|provider| provider == Some("default"))
}

fn screen_for(mtm: MainThreadMarker, display: u32) -> Option<Retained<NSScreen>> {
    let screens = NSScreen::screens(mtm);
    for index in 0..screens.count() {
        let screen = screens.objectAtIndex(index);
        let description = screen.deviceDescription();
        if let Some(value) = description.objectForKey(&NSString::from_str("NSScreenNumber"))
            && let Some(number) = value.downcast_ref::<NSNumber>()
            && number.unsignedIntValue() == display
        {
            return Some(screen);
        }
    }
    return None;
}

pub fn encode(config: &CFDictionary<CFString, CFType>) -> Option<String> {
    let plist: &CFType = cf_ref(config);
    let data = unsafe {
        objc2_core_foundation::CFPropertyListCreateData(
            None,
            Some(plist),
            CFPropertyListFormat::BinaryFormat_v1_0,
            0,
            ptr::null_mut(),
        )
    }?;
    let bytes = unsafe { std::slice::from_raw_parts(data.byte_ptr(), usize::try_from(data.length()).ok()?) };
    return Some(STANDARD.encode(bytes));
}

pub fn decode(encoded: &str) -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
    let bytes = STANDARD.decode(encoded).ok()?;
    let data = unsafe { CFData::new(None, bytes.as_ptr(), isize::try_from(bytes.len()).ok()?) }?;
    let plist = unsafe {
        objc2_core_foundation::CFPropertyListCreateWithData(None, Some(&data), 0, ptr::null_mut(), ptr::null_mut())
    }?;
    let dict = plist.downcast::<CFDictionary>().ok()?;
    return Some(unsafe { CFRetained::cast_unchecked(dict) });
}

pub fn image_path(config: &CFDictionary<CFString, CFType>) -> Option<String> {
    let key = CFString::from_str("ImageFilePath");
    return cf_string(config.get(&key).as_deref());
}

pub fn is_empty(config: &CFDictionary<CFString, CFType>) -> bool {
    return config.len() == 0;
}

pub fn still_config(path: &str) -> CFRetained<CFDictionary<CFString, CFType>> {
    let key_path = CFString::from_str("ImageFilePath");
    let key_placement = CFString::from_str("Placement");
    let key_color = CFString::from_str("BackgroundColor");
    let path = CFString::from_str(path);
    let placement = CFString::from_str("FillScreen");
    let black = [CFNumber::new_i64(0), CFNumber::new_i64(0), CFNumber::new_i64(0)];
    let color_refs: Vec<&CFType> = black.iter().map(|value| cf_ref(&**value)).collect();
    let color: CFRetained<CFType> = unsafe { CFRetained::cast_unchecked(CFArray::<CFType>::from_objects(&color_refs)) };
    let keys: [&CFString; 3] = [&key_path, &key_placement, &key_color];
    let values: [&CFType; 3] = [cf_ref(&*path), cf_ref(&*placement), cf_ref(&*color)];
    return CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
}

/// A macOS of its own for every test: it takes a picture a moment after it was set, and can lose one on the way.
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};
    use std::time::{Duration, Instant};

    use super::{
        CFDictionary, CFRetained, CFString, CFType, DesktopApi, MAC_PICTURE, SpaceFns, c_void, image_path, ptr,
    };

    const LANDING: Duration = Duration::from_millis(30);
    /// A moving wallpaper of macOS, of which it only tells that there is one.
    pub const NAMELESS: &str = "nameless";

    type Place = (u32, String);

    #[derive(Default)]
    struct System {
        shown: BTreeMap<Place, Option<String>>,
        coming: VecDeque<(Instant, Place, Option<String>)>,
        held: bool,
        lose: usize,
        sent: usize,
        reads: usize,
        immediate: bool,
        sequoia: bool,
    }

    thread_local! {
        static SYSTEM: RefCell<System> = RefCell::default();
    }

    fn system<R>(run: impl FnOnce(&mut System) -> R) -> R {
        SYSTEM.with_borrow_mut(|system| {
            while !system.held && system.coming.front().is_some_and(|(due, _, _)| *due <= Instant::now()) {
                let Some((_, place, path)) = system.coming.pop_front() else { break };
                system.shown.insert(place, path);
            }
            run(system)
        })
    }

    pub fn start(shown: &[(u32, &str, Option<&str>)]) -> DesktopApi {
        let place = |(display, space, path): &(u32, &str, Option<&str>)| {
            ((*display, (*space).to_owned()), path.map(str::to_owned))
        };
        SYSTEM.set(System { shown: shown.iter().map(place).collect(), ..System::default() });
        DesktopApi { space: Some(SpaceFns { copy, set, shows_mac_picture }) }
    }

    /// macOS 15, which does not name the picture every Mac comes with.
    pub fn sequoia() {
        system(|system| system.sequoia = true);
    }

    fn shows_mac_picture(display: u32, space: &str) -> bool {
        shown(display, space).is_some_and(|path| path == MAC_PICTURE)
    }

    /// The user or somebody else changes a picture.
    pub fn choose(display: u32, space: &str, path: Option<&str>) {
        system(|system| system.shown.insert((display, space.to_owned()), path.map(str::to_owned)));
    }

    pub fn shown(display: u32, space: &str) -> Option<String> {
        system(|system| system.shown.get(&(display, space.to_owned())).cloned().flatten())
    }

    /// With `true` no change arrives before the next call.
    pub fn hold(held: bool) {
        system(|system| system.held = held);
    }

    pub fn immediate() {
        system(|system| system.immediate = true);
    }

    pub fn calls() -> (usize, usize) {
        system(|system| (system.reads, system.sent))
    }

    /// Deliver only when the test advances the fake, independently of wall-clock speed.
    pub fn deliver_now() {
        system(|system| {
            while let Some((_, place, path)) = system.coming.pop_front() {
                system.shown.insert(place, path);
            }
        });
    }

    /// Loses the next changes and returns how many there have been so far.
    pub fn lose(next: usize) -> usize {
        system(|system| {
            system.lose = next;
            system.sent
        })
    }

    unsafe extern "C" fn copy(display: u32, _: i32, space: *const c_void) -> *mut c_void {
        let space = unsafe { &*space.cast::<CFString>() }.to_string();
        let (shown, sequoia) = system(|system| {
            system.reads += 1;
            (system.shown.get(&(display, space)).cloned(), system.sequoia)
        });
        match shown {
            None => ptr::null_mut(),
            Some(Some(path)) if path == NAMELESS || sequoia && path == MAC_PICTURE => {
                CFRetained::into_raw(CFDictionary::<CFString, CFType>::from_slices(&[], &[])).as_ptr().cast()
            }
            Some(path) => {
                let config = path.map_or_else(
                    || {
                        let (key, value) = (CFString::from_str("Placement"), CFString::from_str("Crop"));
                        CFDictionary::<CFString, CFType>::from_slices(&[&*key], &[super::cf_ref(&*value)])
                    },
                    |path| super::still_config(&path),
                );
                CFRetained::into_raw(config).as_ptr().cast()
            }
        }
    }

    unsafe extern "C" fn set(display: u32, config: *const c_void, _: i32, _: i32, space: *const c_void) {
        let space = unsafe { &*space.cast::<CFString>() }.to_string();
        let path = image_path(unsafe { &*config.cast::<CFDictionary<CFString, CFType>>() });
        system(|system| {
            system.sent += 1;
            if system.lose > 0 {
                system.lose -= 1;
            } else if system.immediate && !system.held {
                system.shown.insert((display, space), path);
            } else {
                system.coming.push_back((Instant::now() + LANDING, (display, space), path));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_resolve_on_this_machine() {
        assert!(DesktopApi::load().per_space(), "HIServices desktop-picture symbols did not resolve");
    }

    #[test]
    fn disabled_native_desktop_api_never_reads_or_reports_setter_invocation() {
        let api = DesktopApi::disabled();
        assert!(!api.per_space());
        assert!(api.copy(42, "S1").is_none());
        let config = still_config("/synthetic-not-opened.png");
        assert!(!api.set(42, &config, "S1"));
    }

    #[test]
    fn config_round_trips_through_base64() {
        let config = still_config("/tmp/a.png");
        let encoded = encode(&config).expect("encode");
        let decoded = decode(&encoded).expect("decode");
        assert_eq!(image_path(&decoded).as_deref(), Some("/tmp/a.png"));
        assert!(!is_empty(&decoded));
    }

    #[test]
    fn the_picture_of_a_new_mac_is_told_from_moving_ones_by_what_macos_writes_down() {
        fn table<const N: usize>(entries: [(&str, Value); N]) -> Value {
            Value::Dictionary(entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
        }
        let picture = |kind: &str, provider: &str| {
            let choices =
                Value::Array(vec![table([("Provider", provider.into()), ("Files", Value::Array(Vec::new()))])]);
            let idle =
                table([("Content", table([("Choices", Value::Array(vec![table([("Provider", "any".into())])]))]))]);
            table([(kind, table([("Content", table([("Choices", choices)]))])), ("Idle", idle)])
        };
        let (image, moving) = ("com.apple.wallpaper.choice.image", "com.apple.wallpaper.choice.aerials");
        let new = table([
            ("AllSpacesAndDisplays", picture("Linked", "default")),
            ("SystemDefault", picture("Linked", "default")),
            ("Displays", table([])),
            ("Spaces", table([])),
        ]);
        assert!(only_mac_picture(&new, "A", "") && only_mac_picture(&new, "A", "S"));
        // LiveWall has given the first desktop its picture back, the second one has another one.
        let used = |first: &str, display: &str| {
            let desktop = |provider: &str| {
                let displays = table([("A", picture("Desktop", provider)), ("B", picture("Desktop", moving))]);
                table([("Default", picture("Desktop", provider)), ("Displays", displays)])
            };
            table([
                ("AllSpacesAndDisplays", table([("Idle", picture("Linked", moving))])),
                ("SystemDefault", picture("Desktop", image)),
                ("Displays", table([("A", picture("Desktop", display)), ("B", picture("Desktop", moving))])),
                ("Spaces", table([("", desktop(first)), ("S", desktop(image))])),
            ])
        };
        let back = used("default", image);
        assert!(only_mac_picture(&back, "A", "") && !only_mac_picture(&back, "A", "S"));
        assert!(!only_mac_picture(&back, "B", ""), "nobody knows which of them it is");
        assert!(!only_mac_picture(&used(moving, "default"), "A", ""));
        assert!(!only_mac_picture(&used("default", moving), "A", ""));
        for unknown in [table([]), "text".into(), table([("SystemDefault", picture("Desktop", ""))])] {
            assert!(!only_mac_picture(&unknown, "A", ""));
        }
    }

    #[test]
    fn empty_config_is_recognized() {
        let empty = CFDictionary::<CFString, CFType>::from_slices(&[], &[]);
        assert!(is_empty(&empty));
    }
}
