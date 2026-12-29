use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::OnceLock;

use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};

#[cfg(test)]
use crate::cf::cf_ref;
use crate::cf::{cf_i64, cf_string, cf_u64, downcast_array, downcast_dict};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SurfaceKey {
    pub space: String,
    // Legacy single-display keys remain local to the old route. New live
    // keys distinguish physical display, actual Space and binding generation;
    // never serialize these as durable native wallpaper authority.
    pub(crate) live:
        Option<(super::multi_display_planner::SurfaceKey, super::multi_display_planner::Generation, uuid::Uuid)>,
}

impl SurfaceKey {
    pub fn new(space: impl Into<String>) -> Self {
        Self { space: space.into(), live: None }
    }

    pub(crate) fn observed(
        space: String,
        key: super::multi_display_planner::SurfaceKey,
        generation: super::multi_display_planner::Generation,
        binding: uuid::Uuid,
    ) -> Self {
        Self { space, live: Some((key, generation, binding)) }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceSpec {
    pub key: SurfaceKey,
    pub space_id: Option<u64>,
    pub can_join_all: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Existing {
    pub key: SurfaceKey,
    pub space_id: Option<u64>,
    pub can_join_all: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Create(SurfaceSpec),
    Remove(SurfaceKey),
    Repin(SurfaceKey, Option<u64>),
}

fn all_spaces() -> SurfaceSpec {
    return SurfaceSpec { key: SurfaceKey::new(ALL_SPACES), space_id: None, can_join_all: true };
}

pub fn plan(topology: &Topology) -> Vec<SurfaceSpec> {
    if topology.fallback {
        return vec![all_spaces()];
    }
    let specs: Vec<SurfaceSpec> = topology
        .spaces
        .iter()
        .filter(|space| space.kind == SpaceKind::User)
        .map(|space| SurfaceSpec {
            key: SurfaceKey::new(space.uuid.clone()),
            space_id: Some(space.id),
            can_join_all: false,
        })
        .collect();
    if specs.is_empty() {
        return vec![all_spaces()];
    }
    return specs;
}

pub fn diff(existing: &[Existing], plan: &[SurfaceSpec]) -> Vec<Action> {
    let mut actions = Vec::new();
    for spec in plan {
        match existing.iter().find(|entry| entry.key == spec.key) {
            None => actions.push(Action::Create(spec.clone())),
            Some(entry) => {
                if entry.can_join_all != spec.can_join_all {
                    actions.push(Action::Remove(spec.key.clone()));
                    actions.push(Action::Create(spec.clone()));
                } else if entry.space_id != spec.space_id {
                    actions.push(Action::Repin(spec.key.clone(), spec.space_id));
                }
            }
        }
    }
    for entry in existing {
        if !plan.iter().any(|spec| spec.key == entry.key) {
            actions.push(Action::Remove(entry.key.clone()));
        }
    }
    return actions;
}

type CgsMainConnectionId = unsafe extern "C" fn() -> u32;
type CgsCopyManagedDisplaySpaces = unsafe extern "C" fn(u32) -> *mut c_void;
#[cfg(test)]
type CgsAddWindowsToSpaces = unsafe extern "C" fn(u32, *const c_void, *const c_void);
#[cfg(test)]
type CgsRemoveWindowsFromSpaces = unsafe extern "C" fn(u32, *const c_void, *const c_void);

#[derive(Clone, Copy)]
struct FnPtrs {
    main_connection: CgsMainConnectionId,
    copy_display_spaces: CgsCopyManagedDisplaySpaces,
    #[cfg(test)]
    add_windows: CgsAddWindowsToSpaces,
    #[cfg(test)]
    remove_windows: CgsRemoveWindowsFromSpaces,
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
        let Some(display) = parse_displays(entries).into_iter().find(|display| display.uuid == main_uuid) else {
            return Topology { current: String::new(), spaces: Vec::new(), fallback: true };
        };
        return Topology { current: display.current, spaces: display.spaces, fallback: false };
    }

    /// Legacy public-only live compatibility, not a native desktop identity
    /// or pin capability. Require one exact currently observed ordinary User
    /// row on the independently verified physical display. No fallback from
    /// a missing/unknown type or a system/fullscreen current Space.
    pub(crate) fn exact_current_user(&self, physical: &str) -> Option<String> {
        if crate::staging_active() {
            return None;
        }
        let ptrs = self.ptrs?;
        let cid = self.connection();
        if cid == 0 {
            return None;
        }
        let raw = unsafe { (ptrs.copy_display_spaces)(cid) };
        let ptr = NonNull::new(raw.cast::<CFArray>())?;
        let array = unsafe { CFRetained::from_raw(ptr) };
        let entries: &CFArray<CFType> = unsafe { array.cast_unchecked() };
        exact_legacy_current(entries, physical)
    }

    #[cfg(test)]
    pub fn pin_window(&self, window: u32, space_id: u64) {
        self.move_windows(&[window], &[space_id], true);
    }

    #[cfg(test)]
    pub fn unpin_window(&self, window: u32, space_id: u64) {
        self.move_windows(&[window], &[space_id], false);
    }

    #[cfg(test)]
    fn move_windows(&self, windows: &[u32], spaces: &[u64], add: bool) {
        if crate::staging_active() {
            return;
        }
        let Some(ptrs) = self.ptrs else { return };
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
                (ptrs.add_windows)(cid, window_ptr, space_ptr);
            } else {
                (ptrs.remove_windows)(cid, window_ptr, space_ptr);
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
        // Production C1 only reads the legacy current ordinary Space; the
        // old disabled-adapter regression may still exercise no-op pins.
        #[cfg(test)]
        let add_windows = libc::dlsym(handle, c"CGSAddWindowsToSpaces".as_ptr());
        #[cfg(test)]
        let remove_windows = libc::dlsym(handle, c"CGSRemoveWindowsFromSpaces".as_ptr());
        #[cfg(test)]
        if add_windows.is_null() || remove_windows.is_null() {
            return None;
        }
        return Some(FnPtrs {
            main_connection: std::mem::transmute::<*mut c_void, CgsMainConnectionId>(main_connection),
            copy_display_spaces: std::mem::transmute::<*mut c_void, CgsCopyManagedDisplaySpaces>(copy_display_spaces),
            #[cfg(test)]
            add_windows: std::mem::transmute::<*mut c_void, CgsAddWindowsToSpaces>(add_windows),
            #[cfg(test)]
            remove_windows: std::mem::transmute::<*mut c_void, CgsRemoveWindowsFromSpaces>(remove_windows),
        });
    }
}

struct DisplayTopology {
    uuid: String,
    current: String,
    spaces: Vec<Space>,
}

fn exact_integer(value: Option<&CFType>) -> Option<i64> {
    let number = value?.downcast_ref::<CFNumber>()?;
    (!number.is_float_type()).then(|| number.as_i64()).flatten()
}

fn strict_space_row(dict: &CFDictionary<CFString, CFType>, current: bool) -> Option<(String, u64, Option<i64>)> {
    let raw = cf_string(dict.get(&CFString::from_str("uuid")).as_deref())?;
    if !raw.is_empty() && super::multi_display_planner::VerifiedSpaceKey::parse(&raw).is_none() {
        return None;
    }
    let id =
        u64::try_from(exact_integer(dict.get(&CFString::from_str("id64")).as_deref())?).ok().filter(|id| *id > 0)?;
    let kind = match dict.get(&CFString::from_str("type")) {
        Some(value) => Some(exact_integer(Some(&value))?),
        None if current => None,
        None => return None,
    };
    if kind.is_some_and(|kind| !matches!(kind, 0 | 2 | 4)) {
        return None;
    }
    Some((raw, id, kind))
}

fn exact_legacy_current(entries: &CFArray<CFType>, physical: &str) -> Option<String> {
    use super::multi_display_planner::{DisplayKey, MAX_SPACES_PER_DISPLAY, VerifiedSpaceKey};
    let expected = DisplayKey::parse(physical)?;
    // Legacy startup was independently witnessed as one physical display.
    // Do not accept aliases, shared extra displays or partially parsed rows.
    if entries.len() != 1 {
        return None;
    }
    let entry = entries.iter().next()?;
    let dict = downcast_dict(Some(&entry))?;
    let raw_display = cf_string(dict.get(&CFString::from_str("Display Identifier")).as_deref())?;
    if DisplayKey::parse(&raw_display)? != expected {
        return None;
    }
    let current_entry = dict.get(&CFString::from_str("Current Space"));
    let (raw, id, kind) = strict_space_row(downcast_dict(current_entry.as_deref())?, true)?;
    if kind.is_some_and(|kind| kind != 0) {
        return None;
    }
    let rows_entry = dict.get(&CFString::from_str("Spaces"));
    let rows = downcast_array(rows_entry.as_deref())?;
    if rows.len() == 0 || rows.len() > MAX_SPACES_PER_DISPLAY {
        return None;
    }
    if raw.is_empty() && rows.len() != 1 {
        return None;
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut keys = std::collections::BTreeSet::new();
    let mut matched = false;
    for entry in rows.iter() {
        let (space, number, row_kind) = strict_space_row(downcast_dict(Some(&entry))?, false)?;
        if !ids.insert(number) {
            return None;
        }
        if let Some(key) = VerifiedSpaceKey::parse(&space) {
            if !keys.insert(key) {
                return None;
            }
        } else if space.is_empty() && rows.len() != 1 {
            return None;
        }
        if number == id {
            if space != raw || row_kind != Some(0) {
                return None;
            }
            matched = true;
        }
    }
    matched.then_some(raw)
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
mod tests {
    use super::*;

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
        assert!(!cgs.is_available());
        // With no resolved native pointers even direct fixture calls cannot
        // pin windows or query a physical topology.
        cgs.pin_window(7, 42);
        cgs.unpin_window(7, 42);
        assert!(cgs.topology("not-a-display").fallback);
    }

    #[test]
    fn plan_creates_one_surface_per_user_space() {
        let topology = topology("s1", &[("s1", 10, 0), ("s2", 11, 0), ("sys", 12, 2)]);
        let specs = plan(&topology);
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].key, SurfaceKey::new("s1"));
        assert_eq!(specs[0].space_id, Some(10));
        assert!(!specs[0].can_join_all);
        assert_eq!(specs[1].space_id, Some(11));
    }

    #[test]
    fn plan_falls_back_when_symbols_are_missing() {
        let specs = plan(&Topology { current: String::new(), spaces: Vec::new(), fallback: true });
        assert_eq!(specs.len(), 1);
        assert!(specs[0].can_join_all);
        assert_eq!(specs[0].key, SurfaceKey::new(ALL_SPACES));
    }

    #[test]
    fn plan_falls_back_when_no_user_spaces_exist() {
        let specs = plan(&topology("sys", &[("sys", 12, 2)]));
        assert_eq!(specs.len(), 1);
        assert!(specs[0].can_join_all);
    }

    #[test]
    fn diff_creates_new_and_removes_stale() {
        let specs = plan(&topology("s1", &[("s1", 10, 0)]));
        let existing = vec![
            Existing { key: SurfaceKey::new("s9"), space_id: Some(99), can_join_all: false },
            Existing { key: SurfaceKey::new("s0"), space_id: Some(1), can_join_all: false },
        ];
        let actions = diff(&existing, &specs);
        assert!(actions.contains(&Action::Create(specs[0].clone())));
        assert!(actions.contains(&Action::Remove(SurfaceKey::new("s9"))));
        assert!(actions.contains(&Action::Remove(SurfaceKey::new("s0"))));
    }

    #[test]
    fn diff_repins_when_runtime_id_changes() {
        let specs = plan(&topology("s1", &[("s1", 42, 0)]));
        let existing = vec![Existing { key: SurfaceKey::new("s1"), space_id: Some(7), can_join_all: false }];
        let actions = diff(&existing, &specs);
        assert_eq!(actions, vec![Action::Repin(SurfaceKey::new("s1"), Some(42))]);
    }

    #[test]
    fn diff_recreates_when_collection_behavior_changes() {
        let specs = plan(&Topology { current: String::new(), spaces: Vec::new(), fallback: true });
        let existing = vec![Existing { key: SurfaceKey::new(ALL_SPACES), space_id: None, can_join_all: false }];
        let actions = diff(&existing, &specs);
        assert_eq!(actions, vec![Action::Remove(SurfaceKey::new(ALL_SPACES)), Action::Create(specs[0].clone())]);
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
        assert!(Cgs::load().is_available(), "CGS symbols did not resolve");
    }
}
