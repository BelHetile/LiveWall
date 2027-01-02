use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::OnceLock;

#[cfg(not(test))]
use objc2::MainThreadMarker;
#[cfg(not(test))]
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};

use crate::cf::{cf_i64, cf_ref, cf_string, cf_u64, downcast_array, downcast_dict};
use crate::model::scoped_assignment::DisplayKey;

pub const ALL_SPACES: &str = "*";

/// Local logical assignment fixture, not a physical CGS Space.
pub(crate) fn staging_topology() -> Topology {
    let name = "qa-staging-space".to_owned();
    Topology {
        current: name.clone(),
        spaces: vec![Space { uuid: name, id: 1, kind: SpaceKind::User }],
        fallback: false,
    }
}

const CORE_GRAPHICS: &std::ffi::CStr = c"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpaceKind {
    User,
    System,
    Fullscreen,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Space {
    pub uuid: String,
    pub id: u64,
    pub kind: SpaceKind,
}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct Topology {
    pub current: String,
    pub spaces: Vec<Space>,
    pub fallback: bool,
}

impl Topology {
    #[cfg(test)]
    pub fn is_active(&self, space_uuid: &str) -> bool {
        if space_uuid == ALL_SPACES {
            return true;
        }
        return self.current == space_uuid;
    }
}

/// One live wallpaper: a desktop of a display under the name the system gave it. The first desktop has an empty name,
/// and `ALL_SPACES` is a window that is on every desktop.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SurfaceKey {
    pub display: DisplayKey,
    pub space: String,
}

impl SurfaceKey {
    pub fn new(display: DisplayKey, space: impl Into<String>) -> Self {
        Self { display, space: space.into() }
    }
}

/// Whether all displays show the same desktops, as the user has turned off that they have separate ones. macOS takes that
/// over at the next login only.
#[cfg(not(test))]
pub(crate) fn shared() -> bool {
    static SHARED: OnceLock<bool> = OnceLock::new();
    let ask = |mtm| *SHARED.get_or_init(|| !NSScreen::screensHaveSeparateSpaces(mtm));
    return MainThreadMarker::new().is_some_and(ask);
}

#[cfg(test)]
pub(crate) use tests::shared;

/// The names of the desktops that can have a wallpaper of their own.
pub fn plan(topology: &Topology) -> Vec<String> {
    topology.spaces.iter().filter(|space| space.kind == SpaceKind::User).map(|space| space.uuid.clone()).collect()
}

type CgsMainConnectionId = unsafe extern "C" fn() -> u32;
type CgsCopyManagedDisplaySpaces = unsafe extern "C" fn(u32) -> *mut c_void;
type CgsChangeWindowsOfSpaces = unsafe extern "C" fn(u32, *const c_void, *const c_void);

#[derive(Clone, Copy)]
struct FnPtrs {
    main_connection: CgsMainConnectionId,
    copy_display_spaces: CgsCopyManagedDisplaySpaces,
    /// To put windows on a desktop and to take them off it.
    pins: Option<(CgsChangeWindowsOfSpaces, CgsChangeWindowsOfSpaces)>,
}

static SYMBOLS: OnceLock<Option<FnPtrs>> = OnceLock::new();

#[derive(Clone, Copy)]
pub struct Cgs {
    ptrs: Option<FnPtrs>,
}

impl Cgs {
    pub fn load() -> Self {
        if crate::staging_active() {
            return Self::disabled();
        }
        let ptrs = *SYMBOLS.get_or_init(resolve);
        return Self { ptrs };
    }

    pub(crate) const fn disabled() -> Self {
        Self { ptrs: None }
    }

    #[cfg(test)]
    pub fn is_available(&self) -> bool {
        return self.ptrs.is_some();
    }

    /// Without this a window can only be on all desktops at once.
    pub fn can_pin(&self) -> bool {
        self.ptrs.is_some_and(|ptrs| ptrs.pins.is_some())
    }

    fn connection(&self) -> u32 {
        let Some(ptrs) = self.ptrs else { return 0 };
        return unsafe { (ptrs.main_connection)() };
    }

    pub fn topology(&self, main_uuid: &str) -> Topology {
        if crate::staging_active() {
            return staging_topology();
        }
        let Some(ptrs) = self.ptrs else {
            return Topology { current: String::new(), spaces: Vec::new(), fallback: true };
        };
        let cid = self.connection();
        let raw = unsafe { (ptrs.copy_display_spaces)(cid) };
        let Some(ptr) = NonNull::new(raw.cast::<CFArray>()) else {
            return Topology { current: String::new(), spaces: Vec::new(), fallback: true };
        };
        let array = unsafe { CFRetained::from_raw(ptr) };
        let entries: &CFArray<CFType> = unsafe { array.cast_unchecked() };
        // "Main" stands for all displays while they do not have separate Spaces.
        let shared = |display: &DisplayTopology| display.uuid == "Main";
        let displays = parse_displays(entries);
        let found = displays.iter().position(|display| display.uuid == main_uuid);
        let Some(display) =
            found.or_else(|| displays.iter().position(shared)).and_then(|at| displays.into_iter().nth(at))
        else {
            return Topology { current: String::new(), spaces: Vec::new(), fallback: true };
        };
        return Topology { current: display.current, spaces: display.spaces, fallback: false };
    }

    pub fn pin_window(&self, window: u32, space_id: u64) {
        self.move_windows(&[window], &[space_id], true);
    }

    pub fn unpin_window(&self, window: u32, space_id: u64) {
        self.move_windows(&[window], &[space_id], false);
    }

    fn move_windows(&self, windows: &[u32], spaces: &[u64], add: bool) {
        if crate::staging_active() {
            return;
        }
        let Some((add_windows, remove_windows)) = self.ptrs.and_then(|ptrs| ptrs.pins) else { return };
        let cid = self.connection();
        let window_numbers: Vec<CFRetained<CFNumber>> =
            windows.iter().map(|id| CFNumber::new_i64(i64::from(*id))).collect();
        let space_numbers: Vec<CFRetained<CFNumber>> =
            spaces.iter().map(|id| CFNumber::new_i64(i64::try_from(*id).unwrap_or(i64::MAX))).collect();
        let window_refs: Vec<&CFType> = window_numbers.iter().map(|n| cf_ref(&**n)).collect();
        let space_refs: Vec<&CFType> = space_numbers.iter().map(|n| cf_ref(&**n)).collect();
        let window_array = CFArray::<CFType>::from_objects(&window_refs);
        let space_array = CFArray::<CFType>::from_objects(&space_refs);
        let window_ptr = CFRetained::as_ptr(&window_array).as_ptr().cast::<c_void>();
        let space_ptr = CFRetained::as_ptr(&space_array).as_ptr().cast::<c_void>();
        unsafe {
            if add {
                add_windows(cid, window_ptr, space_ptr);
            } else {
                remove_windows(cid, window_ptr, space_ptr);
            }
        }
    }
}

fn resolve() -> Option<FnPtrs> {
    if crate::staging_active() {
        return None;
    }
    unsafe {
        let handle = libc::dlopen(CORE_GRAPHICS.as_ptr(), libc::RTLD_LAZY);
        if handle.is_null() {
            return None;
        }
        let main_connection = libc::dlsym(handle, c"CGSMainConnectionID".as_ptr());
        let copy_display_spaces = libc::dlsym(handle, c"CGSCopyManagedDisplaySpaces".as_ptr());
        if main_connection.is_null() || copy_display_spaces.is_null() {
            return None;
        }
        let change = |name: &std::ffi::CStr| {
            let symbol = libc::dlsym(handle, name.as_ptr());
            (!symbol.is_null()).then(|| std::mem::transmute::<*mut c_void, CgsChangeWindowsOfSpaces>(symbol))
        };
        return Some(FnPtrs {
            main_connection: std::mem::transmute::<*mut c_void, CgsMainConnectionId>(main_connection),
            copy_display_spaces: std::mem::transmute::<*mut c_void, CgsCopyManagedDisplaySpaces>(copy_display_spaces),
            pins: change(c"CGSAddWindowsToSpaces").zip(change(c"CGSRemoveWindowsFromSpaces")),
        });
    }
}

struct DisplayTopology {
    uuid: String,
    current: String,
    spaces: Vec<Space>,
}

fn parse_displays(entries: &CFArray<CFType>) -> Vec<DisplayTopology> {
    let mut displays = Vec::new();
    for entry in entries.iter() {
        let Some(dict) = downcast_dict(Some(&entry)) else {
            continue;
        };
        if let Some(display) = parse_display(dict) {
            displays.push(display);
        }
    }
    return displays;
}

fn parse_display(dict: &CFDictionary<CFString, CFType>) -> Option<DisplayTopology> {
    let identifier_key = CFString::from_str("Display Identifier");
    let spaces_key = CFString::from_str("Spaces");
    let current_key = CFString::from_str("Current Space");

    let uuid = cf_string(dict.get(&identifier_key).as_deref())?;

    let current_entry = dict.get(&current_key);
    let current_dict = downcast_dict(current_entry.as_deref());
    let uuid_key = CFString::from_str("uuid");
    let current = cf_string(current_dict.and_then(|current| current.get(&uuid_key)).as_deref()).unwrap_or_default();

    let mut spaces = Vec::new();
    let spaces_entry = dict.get(&spaces_key);
    if let Some(list) = downcast_array(spaces_entry.as_deref()) {
        for entry in list.iter() {
            if let Some(space) = downcast_dict(Some(&entry)).and_then(parse_space) {
                spaces.push(space);
            }
        }
    }
    return Some(DisplayTopology { uuid, current, spaces });
}

fn parse_space(dict: &CFDictionary<CFString, CFType>) -> Option<Space> {
    let uuid = cf_string(dict.get(&CFString::from_str("uuid")).as_deref())?;
    let id = cf_u64(dict.get(&CFString::from_str("id64")).as_deref());
    let kind = cf_i64(dict.get(&CFString::from_str("type")).as_deref()).map_or(SpaceKind::User, |value| match value {
        2 => SpaceKind::System,
        4 => SpaceKind::Fullscreen,
        _ => SpaceKind::User,
    });
    return Some(Space { uuid, id: id.unwrap_or(0), kind });
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static SHARED: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn shared() -> bool {
        SHARED.get()
    }

    /// As long as this is there, all displays have the same desktops.
    pub(crate) struct Sharing;

    impl Sharing {
        pub(crate) fn begin() -> Self {
            SHARED.set(true);
            Self
        }
    }

    impl Drop for Sharing {
        fn drop(&mut self) {
            SHARED.set(false);
        }
    }

    fn space(uuid: &str, id: u64, kind: i64) -> Space {
        return Space {
            uuid: uuid.into(),
            id,
            kind: match kind {
                2 => SpaceKind::System,
                4 => SpaceKind::Fullscreen,
                _ => SpaceKind::User,
            },
        };
    }

    fn topology(current: &str, spaces: &[(&str, u64, i64)]) -> Topology {
        return Topology {
            current: current.into(),
            spaces: spaces.iter().map(|(uuid, id, kind)| space(uuid, *id, *kind)).collect(),
            fallback: false,
        };
    }

    #[test]
    fn staging_topology_is_logical_only_and_disabled_cgs_has_no_symbols() {
        let topology = staging_topology();
        assert!(!topology.fallback);
        assert!(topology.is_active("qa-staging-space"));
        assert_eq!(topology.spaces.len(), 1);
        assert_eq!(plan(&topology).len(), 1);
        let cgs = Cgs::disabled();
        assert!(!cgs.is_available() && !cgs.can_pin());
        // With no resolved native pointers even direct fixture calls cannot
        // pin windows or query a physical topology.
        cgs.pin_window(7, 42);
        cgs.unpin_window(7, 42);
        assert!(cgs.topology("not-a-display").fallback);
    }

    #[test]
    fn only_user_desktops_can_have_a_wallpaper_of_their_own() {
        let topology = topology("s1", &[("s1", 10, 0), ("s2", 11, 0), ("app", 13, 4), ("sys", 12, 2)]);
        assert_eq!(plan(&topology), ["s1", "s2"]);
        assert!(plan(&Topology { current: String::new(), spaces: Vec::new(), fallback: true }).is_empty());
    }

    #[test]
    fn active_space_resolution() {
        let topology = topology("s1", &[("s1", 10, 0), ("s2", 11, 0)]);
        assert!(topology.is_active("s1"));
        assert!(!topology.is_active("s2"));
        assert!(topology.is_active(ALL_SPACES));
    }

    #[test]
    fn parse_from_core_foundation_structures() {
        let space = |uuid: &str, id: i64, kind: i64| {
            let keys = [CFString::from_str("uuid"), CFString::from_str("id64"), CFString::from_str("type")];
            let values: [CFRetained<CFType>; 3] = [
                unsafe { CFRetained::cast_unchecked(CFString::from_str(uuid)) },
                unsafe { CFRetained::cast_unchecked(CFNumber::new_i64(id)) },
                unsafe { CFRetained::cast_unchecked(CFNumber::new_i64(kind)) },
            ];
            let refs: Vec<&CFType> = values.iter().map(|v| cf_ref(&**v)).collect();
            let key_refs: Vec<&CFString> = keys.iter().map(|k| &**k).collect();
            return CFDictionary::<CFString, CFType>::from_slices(&key_refs, &refs);
        };

        let spaces = CFArray::<CFType>::from_objects(&[cf_ref(&space("s1", 10, 0)), cf_ref(&space("s2", 11, 2))]);

        let display_keys = [
            CFString::from_str("Display Identifier"),
            CFString::from_str("Spaces"),
            CFString::from_str("Current Space"),
        ];
        let current = {
            let keys = [CFString::from_str("uuid")];
            let uuid: CFRetained<CFType> = unsafe { CFRetained::cast_unchecked(CFString::from_str("s2")) };
            let values: [CFRetained<CFType>; 1] = [uuid];
            let refs: Vec<&CFType> = values.iter().map(|v| cf_ref(&**v)).collect();
            let key_refs: Vec<&CFString> = keys.iter().map(|k| &**k).collect();
            CFDictionary::<CFString, CFType>::from_slices(&key_refs, &refs)
        };
        let display_values: [CFRetained<CFType>; 3] = [
            unsafe { CFRetained::cast_unchecked(CFString::from_str("DISPLAY-UUID")) },
            unsafe { CFRetained::cast_unchecked(spaces) },
            unsafe { CFRetained::cast_unchecked(current) },
        ];
        let display_refs: Vec<&CFType> = display_values.iter().map(|v| cf_ref(&**v)).collect();
        let display_key_refs: Vec<&CFString> = display_keys.iter().map(|k| &**k).collect();
        let display = CFDictionary::<CFString, CFType>::from_slices(&display_key_refs, &display_refs);

        let display_retained: CFRetained<CFType> = unsafe { CFRetained::cast_unchecked(display) };
        let display_arr = CFArray::<CFType>::from_objects(&[cf_ref(&display_retained)]);
        let entries: &CFArray<CFType> = &display_arr;

        let parsed = parse_displays(entries);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].uuid, "DISPLAY-UUID");
        assert_eq!(parsed[0].current, "s2");
        assert_eq!(parsed[0].spaces.len(), 2);
        assert_eq!(parsed[0].spaces[0].uuid, "s1");
        assert_eq!(parsed[0].spaces[0].id, 10);
        assert_eq!(parsed[0].spaces[0].kind, SpaceKind::User);
        assert_eq!(parsed[0].spaces[1].kind, SpaceKind::System);
    }

    #[test]
    fn symbols_resolve_on_this_machine() {
        assert!(Cgs::load().is_available() && Cgs::load().can_pin(), "CGS symbols did not resolve");
    }
}
