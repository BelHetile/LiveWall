//! Read-only complete native display/Space observation. No window creation,
//! renderer, wallpaper/media read, assignment, native setter, or persistent ID.
//! Called only at a future Engine's explicitly guarded topology boundaries,
//! not per frame. Legacy one-screen rendering policy remains independent.
use objc2::MainThreadMarker;
use serde::Deserialize;
use uuid::Uuid;

use super::default_screen;
use super::multi_display_planner::{
    self as planner, CurrentSpaceObservation, DisplayKey, DisplayObservation, Geometry, ObservationEpoch, SpaceKind,
    SpaceObservation, TopologyObservation, VerifiedSpaceKey,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum NativeRefusal {
    DisplayUnverified,
    DisplayLimit,
    MirroredDisplay,
    AsleepDisplay,
    InactiveDisplay,
    LockUnverified,
    LockedSession,
    AuthorityUnverified,
    TopologyUnverified,
    SnapshotChanged,
    WireInvalid,
    PlanInvalid,
    EpochExhausted,
    Unavailable,
}

/// Separate process-local accepted-inventory revision for stable UI tickets.
/// Epoch tracks identity continuity, `SurfaceInstance` generation tracks a
/// renderer; revision changes for semantic inventory/authority loss/reacquire.
/// Serialized only inside process-local represented UI actions; checked
/// against fresh exact inventory, never persisted or native setter authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct TopologyRevision(u64);

/// Public physical-only witness for the caller's *existing* legacy single
/// display policy. Does not authorize a new renderer, assignment or CGS pin.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SinglePhysicalDisplay {
    pub display: DisplayKey,
    pub display_number: u32,
    pub geometry: Geometry,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Capture {
    pub epoch: Option<ObservationEpoch>,
    pub displays: Vec<DisplayObservation>,
    pub refusal: Option<NativeRefusal>,
    pub revision: Option<TopologyRevision>,
    pub single_physical_display: Option<SinglePhysicalDisplay>,
}

impl Capture {
    fn refused(reason: NativeRefusal, single_physical_display: Option<SinglePhysicalDisplay>) -> Self {
        Self { epoch: None, displays: Vec::new(), refusal: Some(reason), revision: None, single_physical_display }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConsoleSet {
    present: bool,
    #[serde(default)]
    value: Option<u32>,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuiEpoch {
    login: u32,
    user: u32,
    console: ConsoleSet,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowServerEpoch {
    pid: u32,
    start_seconds: i64,
    start_microseconds: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeAuthority {
    boot: String,
    gui: GuiEpoch,
    windowserver: WindowServerEpoch,
    connection: u32,
}

impl NativeAuthority {
    fn normalized(mut self) -> Option<Self> {
        if self.boot.len() != 36
            || self.gui.login == 0
            || self.gui.login == u32::MAX
            || self.gui.user == 0
            || self.gui.console.present != self.gui.console.value.is_some()
            || self.windowserver.pid == 0
            || self.windowserver.pid > i32::MAX.unsigned_abs()
            || self.windowserver.start_seconds <= 0
            || self.windowserver.start_microseconds >= 1_000_000
            || self.connection == 0
        {
            return None;
        }
        let boot = Uuid::parse_str(&self.boot).ok()?;
        if boot.is_nil() {
            return None;
        }
        self.boot = boot.to_string();
        Some(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGeometry {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
}
impl From<RawGeometry> for Geometry {
    fn from(value: RawGeometry) -> Self {
        Self { x: value.x, y: value.y, width: value.width, height: value.height, scale: value.scale }
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools, reason = "independent typed native wire flags, each required and validated")]
struct RawPhysical {
    physical_uuid: String,
    display_number: u32,
    primary: bool,
    online: bool,
    active: bool,
    awake: bool,
    mirrored: bool,
    geometry: RawGeometry,
}
impl RawPhysical {
    fn verified(&self) -> Option<(DisplayKey, Geometry)> {
        let key = DisplayKey::parse(&self.physical_uuid)?;
        let geometry = Geometry::from(self.geometry);
        if self.display_number == 0
            || !self.online
            || !self.active
            || !self.awake
            || self.mirrored
            || geometry.pixel_count().is_none()
        {
            return None;
        }
        Some((key, geometry))
    }
    fn single(&self) -> Option<SinglePhysicalDisplay> {
        let (display, geometry) = self.verified()?;
        self.primary.then_some(SinglePhysicalDisplay { display, display_number: self.display_number, geometry })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum RawKind {
    User,
    System,
    Fullscreen,
}
impl From<RawKind> for SpaceKind {
    fn from(value: RawKind) -> Self {
        match value {
            RawKind::User => Self::User,
            RawKind::System => Self::System,
            RawKind::Fullscreen => Self::Fullscreen,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSpace {
    raw_uuid: String,
    space_number: u64,
    kind: RawKind,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCurrent {
    raw_uuid: String,
    space_number: u64,
    kind: Option<RawKind>,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTopology {
    current: RawCurrent,
    spaces: Vec<RawSpace>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDisplay {
    physical: RawPhysical,
    topology: RawTopology,
}
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum LegacyLockProof {
    Absent,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyWitness {
    physical: RawPhysical,
    authority: NativeAuthority,
    lock: LegacyLockProof,
}
impl LegacyWitness {
    fn verified(self) -> Option<SinglePhysicalDisplay> {
        let LegacyLockProof::Absent = self.lock;
        self.authority.normalized()?;
        self.physical.single()
    }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case", deny_unknown_fields)]
enum Reading {
    Snapshot { authority: NativeAuthority, displays: Vec<RawDisplay>, single: Option<RawPhysical> },
    Refused { reason: NativeRefusal, legacy: Option<LegacyWitness> },
}

fn verified_raw_space(raw: String) -> Option<String> {
    if raw.is_empty() || VerifiedSpaceKey::parse(&raw).is_some() {
        Some(raw) // literal observed spelling; planner parses canonical key separately
    } else {
        None
    }
}
impl RawDisplay {
    fn observation(self) -> Option<DisplayObservation> {
        let (display, geometry) = self.physical.verified()?;
        let RawTopology { current, spaces } = self.topology;
        if spaces.is_empty() || spaces.len() > planner::MAX_SPACES_PER_DISPLAY {
            return None;
        }
        // Exact literal current/listed correspondence is required in addition
        // to the planner's canonical typed identity checks. An alias spelling
        // may never accidentally activate an old raw-key assignment.
        if !spaces.iter().any(|row| {
            row.space_number == current.space_number
                && row.raw_uuid == current.raw_uuid
                && current.kind.is_none_or(|kind| row.kind == kind)
        }) {
            return None;
        }
        let current = CurrentSpaceObservation {
            raw_uuid: Some(verified_raw_space(current.raw_uuid)?),
            space_number: current.space_number,
            kind: current.kind.map(Into::into),
        };
        let mut rows = Vec::with_capacity(spaces.len());
        for row in spaces {
            rows.push(SpaceObservation {
                raw_uuid: Some(verified_raw_space(row.raw_uuid)?),
                space_number: row.space_number,
                kind: row.kind.into(),
            });
        }
        rows.sort_by_key(|row| row.space_number);
        Some(DisplayObservation {
            physical_uuid: display.as_str().to_owned(),
            display_number: self.physical.display_number,
            primary: self.physical.primary,
            mirrored: false,
            geometry,
            topology: Some(TopologyObservation { current, spaces: rows }),
        })
    }
}

fn validated(
    physical: Vec<RawDisplay>,
    single: Option<RawPhysical>,
) -> Option<(Vec<DisplayObservation>, Option<SinglePhysicalDisplay>)> {
    if physical.is_empty() || physical.len() > planner::MAX_DISPLAYS {
        return None;
    }
    let single = if physical.len() == 1 {
        // The native single witness must agree exactly with its accepted row.
        let witness = single?.single()?;
        if physical[0].physical.single().as_ref() != Some(&witness) {
            return None;
        }
        Some(witness)
    } else {
        if single.is_some() {
            return None;
        }
        None
    };
    let mut displays = physical.into_iter().map(RawDisplay::observation).collect::<Option<Vec<_>>>()?;
    displays.sort_by(|a, b| a.physical_uuid.cmp(&b.physical_uuid));
    let plan = planner::plan(&displays).ok()?;
    // Shared verified/native Space identities and ambiguous raw-empty User
    // Spaces remain explicit planner refusals. Invalid/missing/malformed peer
    // data instead invalidates the entire accepted inventory, never omits it.
    if plan.refusals.values().any(|reason| {
        !matches!(
            reason,
            planner::Refusal::SharedSpace | planner::Refusal::NoUserSpace | planner::Refusal::UnverifiedUserSpace
        )
    }) {
        return None;
    }
    Some((displays, single))
}

#[derive(Default)]
pub(crate) struct Observer {
    last_authority: Option<NativeAuthority>,
    last_inventory: Vec<DisplayObservation>,
    epoch_counter: u64,
    revision_counter: u64,
    lost: bool,
    exhausted: bool,
}

impl Observer {
    /// Real call is guarded by the existing native read bridge: no staging,
    /// test-support or overridden production profile. The future caller must
    /// additionally be in native mode, not a held/recovering install, and must
    /// reconcile/retire on topology, lock/sleep and session invalidation.
    pub(crate) fn capture(&mut self, mtm: MainThreadMarker) -> Capture {
        let reading = default_screen::read_multi_display::<Reading>(mtm)
            .unwrap_or(Reading::Refused { reason: NativeRefusal::Unavailable, legacy: None });
        self.accept(reading)
    }

    /// On sleep/lock/authority loss, retire all new rendering/tickets promptly;
    /// no native call or desktop setter. Reacquire with a fresh observation.
    pub(crate) fn invalidate(&mut self) -> Capture {
        self.lost = true;
        Capture::refused(NativeRefusal::AuthorityUnverified, None)
    }

    fn refuse(&mut self, reason: NativeRefusal, single: Option<SinglePhysicalDisplay>) -> Capture {
        self.lost = true;
        Capture::refused(reason, single)
    }

    fn accept(&mut self, reading: Reading) -> Capture {
        if self.exhausted {
            return self.refuse(NativeRefusal::EpochExhausted, None);
        }
        let (authority, raw, single) = match reading {
            Reading::Snapshot { authority, displays, single } => (authority, displays, single),
            Reading::Refused { reason, legacy } => {
                // A failed owner/epoch/CGS proof never returns a physical-only
                // legacy witness. The native bridge independently brackets
                // exact positive GUI identity with *only* lock-key absence.
                let witness = if reason == NativeRefusal::LockUnverified {
                    legacy.and_then(LegacyWitness::verified)
                } else {
                    None
                };
                return self.refuse(reason, witness);
            }
        };
        let Some(authority) = authority.normalized() else {
            return self.refuse(NativeRefusal::AuthorityUnverified, None);
        };
        let Some((displays, single)) = validated(raw, single) else {
            return self.refuse(NativeRefusal::PlanInvalid, None);
        };
        let continuity = !self.lost && self.last_authority.as_ref() == Some(&authority);
        // No guessed display ID or same geometry can bridge an epoch discontinuity.
        let epoch = if continuity { Some(self.epoch_counter) } else { self.epoch_counter.checked_add(1) };
        let revision = if continuity && self.last_inventory == displays {
            Some(self.revision_counter)
        } else {
            self.revision_counter.checked_add(1)
        };
        let (Some(epoch), Some(revision)) = (epoch, revision) else {
            self.exhausted = true;
            return self.refuse(NativeRefusal::EpochExhausted, None);
        };
        let Some(epoch_token) = ObservationEpoch::new(epoch) else {
            self.exhausted = true;
            return self.refuse(NativeRefusal::EpochExhausted, None);
        };
        self.epoch_counter = epoch;
        self.revision_counter = revision;
        self.last_authority = Some(authority);
        self.last_inventory.clone_from(&displays);
        self.lost = false;
        Capture {
            epoch: Some(epoch_token),
            displays,
            refusal: None,
            revision: Some(TopologyRevision(revision)),
            single_physical_display: single,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn uid(n: u64) -> String {
        format!("00000000-0000-4000-8000-{n:012x}")
    }
    fn auth() -> Value {
        json!({"boot":uid(1000),"gui":{"login":1,"user":501,"console":{"present":false}},"windowserver":{"pid":42,"start_seconds":100,"start_microseconds":1},"connection":5})
    }
    fn physical(n: u64, number: u32, primary: bool) -> Value {
        json!({"physical_uuid":uid(n),"display_number":number,"primary":primary,"online":true,"active":true,"awake":true,"mirrored":false,"geometry":{"x":if primary{0.0}else{-1920.0},"y":-40.0,"width":1920.0,"height":1080.0,"scale":if primary{2.0}else{1.0}}})
    }
    fn display(n: u64, number: u32, primary: bool, space: u64) -> Value {
        json!({"physical":physical(n,number,primary),"topology":{"current":{"raw_uuid":uid(space),"space_number":space,"kind":null},"spaces":[{"raw_uuid":uid(space),"space_number":space,"kind":"user"}]}})
    }
    fn reading(displays: &[Value]) -> Reading {
        let single = if displays.len() == 1 { displays[0]["physical"].clone() } else { Value::Null };
        serde_json::from_value(json!({"status":"snapshot","authority":auth(),"displays":displays,"single":single}))
            .unwrap()
    }
    #[test]
    fn typed_complete_two_display_inventory_and_canonical_order() {
        let a = display(100, 1, true, 11);
        let b = display(200, 2, false, 21);
        let mut observer = Observer::default();
        let first = observer.accept(reading(&[a.clone(), b.clone()]));
        assert_eq!(first.displays.len(), 2);
        assert!(first.single_physical_display.is_none());
        assert!(first.epoch.is_some() && first.revision.is_some());
        assert_eq!(planner::plan(&first.displays).unwrap().surfaces.len(), 2);
        let repeat = observer.accept(reading(&[b, a]));
        assert_eq!(first, repeat);
    }
    #[test]
    fn geometry_or_primary_changes_revision_not_authority_and_loss_rotates_both() {
        let mut a = display(100, 1, true, 11);
        let mut observer = Observer::default();
        let first = observer.accept(reading(std::slice::from_ref(&a)));
        a["physical"]["geometry"]["scale"] = json!(1.0);
        let resize = observer.accept(reading(std::slice::from_ref(&a)));
        assert_eq!(resize.epoch, first.epoch);
        assert_ne!(resize.revision, first.revision);
        let lost = observer.invalidate();
        assert!(lost.epoch.is_none() && lost.revision.is_none() && lost.displays.is_empty());
        let back = observer.accept(reading(std::slice::from_ref(&a)));
        assert_ne!(back.epoch, resize.epoch);
        assert_ne!(back.revision, resize.revision);
    }
    #[test]
    fn exact_missing_lock_key_positive_owner_witness_is_physical_only() {
        let p: RawPhysical = serde_json::from_value(physical(100, 1, true)).unwrap();
        let authority: NativeAuthority = serde_json::from_value(auth()).unwrap();
        let legacy = LegacyWitness { physical: p, authority, lock: LegacyLockProof::Absent };
        let mut observer = Observer::default();
        let old = observer.accept(reading(&[display(100, 1, true, 11)]));
        let unknown =
            observer.accept(Reading::Refused { reason: NativeRefusal::LockUnverified, legacy: Some(legacy.clone()) });
        assert!(unknown.single_physical_display.is_some());
        assert!(unknown.epoch.is_none() && unknown.revision.is_none() && unknown.displays.is_empty());
        for reason in
            [NativeRefusal::LockedSession, NativeRefusal::AuthorityUnverified, NativeRefusal::TopologyUnverified]
        {
            let refused = observer.accept(Reading::Refused { reason, legacy: Some(legacy.clone()) });
            assert!(refused.single_physical_display.is_none());
        }
        let mut bad = legacy;
        bad.authority.gui.user = 0;
        assert!(
            observer
                .accept(Reading::Refused { reason: NativeRefusal::LockUnverified, legacy: Some(bad) })
                .single_physical_display
                .is_none()
        );
        let back = observer.accept(reading(&[display(100, 1, true, 11)]));
        assert_ne!(old.epoch, back.epoch);
    }
    #[test]
    fn exact_raw_spelling_retained_alias_mismatch_rejected_without_new_epoch() {
        let mut a = display(100, 1, true, 0x00ab_cdef);
        let literal = "00000000-0000-4000-8000-000000ABcDEf";
        a["topology"]["current"]["raw_uuid"] = json!(literal);
        a["topology"]["spaces"][0]["raw_uuid"] = json!(literal);
        let mut observer = Observer::default();
        let mixed = observer.accept(reading(std::slice::from_ref(&a)));
        let topology = mixed.displays[0].topology.as_ref().unwrap();
        assert_eq!(topology.current.raw_uuid.as_deref(), Some(literal));
        assert_eq!(topology.spaces[0].raw_uuid.as_deref(), Some(literal));
        let plan = planner::plan(&mixed.displays).unwrap();
        let canonical = literal.to_ascii_lowercase();
        a["topology"]["current"]["raw_uuid"] = json!(canonical.clone());
        a["topology"]["spaces"][0]["raw_uuid"] = json!(canonical);
        let lower = observer.accept(reading(std::slice::from_ref(&a)));
        assert_eq!(mixed.epoch, lower.epoch);
        assert_ne!(mixed.revision, lower.revision);
        assert_eq!(plan.surfaces, planner::plan(&lower.displays).unwrap().surfaces);
        a["topology"]["current"]["raw_uuid"] = json!(literal);
        let refused = observer.accept(reading(std::slice::from_ref(&a)));
        assert_eq!(refused.refusal, Some(NativeRefusal::PlanInvalid));
        assert!(refused.single_physical_display.is_none());
    }
    #[test]
    fn incomplete_topology_or_duplicate_physical_numeric_identity_invalidates_all() {
        let a = display(100, 1, true, 11);
        let mut b = display(200, 2, false, 21);
        let mut observer = Observer::default();
        let good = observer.accept(reading(&[a.clone(), b.clone()]));
        b["physical"]["display_number"] = json!(1);
        let refused = observer.accept(reading(&[a.clone(), b]));
        assert_eq!(refused.refusal, Some(NativeRefusal::PlanInvalid));
        assert!(refused.epoch.is_none() && refused.displays.is_empty());
        let mut bad = a.clone();
        bad["topology"]["current"]["space_number"] = json!(99);
        let refused = observer.accept(reading(std::slice::from_ref(&bad)));
        assert!(refused.single_physical_display.is_none() && refused.epoch.is_none());
        let resumed = observer.accept(reading(std::slice::from_ref(&a)));
        assert_ne!(resumed.epoch, good.epoch);
    }
    #[test]
    fn raw_empty_remains_runtime_only_and_authority_change_retires_tickets() {
        let mut a = display(100, 1, true, 11);
        a["topology"]["current"]["raw_uuid"] = json!("");
        a["topology"]["spaces"][0]["raw_uuid"] = json!("");
        let mut observer = Observer::default();
        let first = observer.accept(reading(std::slice::from_ref(&a)));
        let plan = planner::plan(&first.displays).unwrap();
        assert!(plan.surfaces.keys().next().unwrap().persistent_target().is_none());
        let mut next = reading(std::slice::from_ref(&a));
        if let Reading::Snapshot { authority, .. } = &mut next {
            authority.windowserver.start_seconds += 1;
        }
        let changed = observer.accept(next);
        assert_ne!(changed.epoch, first.epoch);
        assert_ne!(changed.revision, first.revision);
    }
    #[test]
    fn unknown_json_fields_and_invalid_native_authority_are_not_accepted() {
        assert!(
            serde_json::from_value::<Reading>(
                json!({"status":"refused","reason":"lock-unverified","legacy":null,"unexpected":1})
            )
            .is_err()
        );
        let mut malformed = reading(&[display(100, 1, true, 11)]);
        if let Reading::Snapshot { authority, .. } = &mut malformed {
            authority.gui.login = 0;
        }
        let mut observer = Observer::default();
        assert_eq!(observer.accept(malformed).refusal, Some(NativeRefusal::AuthorityUnverified));
    }
    #[test]
    fn observation_epoch_and_ui_revision_exhaustion_never_wrap() {
        for (epoch_counter, revision_counter) in [(u64::MAX, 0), (0, u64::MAX)] {
            let mut observer = Observer { epoch_counter, revision_counter, ..Observer::default() };
            let refused = observer.accept(reading(&[display(100, 1, true, 11)]));
            assert_eq!(refused.refusal, Some(NativeRefusal::EpochExhausted));
            assert!(refused.epoch.is_none() && refused.revision.is_none());
            assert_eq!(
                observer.accept(reading(&[display(100, 1, true, 11)])).refusal,
                Some(NativeRefusal::EpochExhausted)
            );
        }
    }
}

#[cfg(test)]
#[path = "observer_lifecycle_stress.rs"]
mod observer_lifecycle_stress;
