//! Pure, bounded multi-display live-rendering topology planner.
//!
//! This module never reads the OS, starts a renderer, manages native desktop
//! wallpaper/Lock Screen or authorizes a setter. Numeric display/Space IDs are
//! observations only. Only canonical physical-display and verified Space UUID
//! pairs may be passed to a future durable assignment model. An exactly observed
//! singleton empty Space can render the inherited default ephemerally, not be
//! saved, pinned by guessed identity, or reused as cross-session authority.
use std::collections::{BTreeMap, BTreeSet};

// Initial explicit policy bounds, not measured hardware capabilities. A caller
// must expose refusals; never silently truncate a topology or render workload.
pub const MAX_DISPLAYS: usize = 4;
pub const MAX_SPACES_PER_DISPLAY: usize = 16;
pub const MAX_SURFACES: usize = 32;
pub const MAX_ACTIVE_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_SIDE_PIXELS: u32 = 16_384;

fn canonical_uuid(raw: &str) -> Option<String> {
    if raw.len() != 36 {
        return None;
    }
    let mut nonzero = false;
    for (index, byte) in raw.bytes().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
        } else {
            if !byte.is_ascii_hexdigit() {
                return None;
            }
            nonzero |= byte != b'0';
        }
    }
    nonzero.then(|| raw.to_ascii_lowercase())
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DisplayKey(String);

impl DisplayKey {
    pub fn parse(raw: &str) -> Option<Self> {
        canonical_uuid(raw).map(Self)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VerifiedSpaceKey(String);

impl VerifiedSpaceKey {
    pub fn parse(raw: &str) -> Option<Self> {
        canonical_uuid(raw).map(Self)
    }
    #[cfg(test)]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpaceKey {
    Verified(VerifiedSpaceKey),
    /// A logical live-render surface only. No durable assignment identity.
    RuntimeDefaultOnly,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SurfaceKey {
    pub display: DisplayKey,
    pub space: SpaceKey,
}

// Read-only inventory does not expose logical assignment authority yet.
#[cfg(test)]
impl SurfaceKey {
    /// This is a key for a future *logical* assignment, never native setter authority.
    pub fn persistent_target(&self) -> Option<(&DisplayKey, &VerifiedSpaceKey)> {
        match &self.space {
            SpaceKey::Verified(space) => Some((&self.display, space)),
            SpaceKey::RuntimeDefaultOnly => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

impl Geometry {
    pub fn pixel_count(self) -> Option<u64> {
        if ![self.x, self.y, self.width, self.height, self.scale].into_iter().all(f64::is_finite)
            || self.x.abs() > 1_000_000.0
            || self.y.abs() > 1_000_000.0
            || self.width <= 0.0
            || self.height <= 0.0
            || !(0.5..=4.0).contains(&self.scale)
        {
            return None;
        }
        let pixels = |points: f64| {
            let px = (points * self.scale).ceil();
            if !(1.0..=f64::from(MAX_SIDE_PIXELS)).contains(&px) {
                return None;
            }
            // Exactly bounded finite positive integral value after ceil.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "positive integral pixels bounded to 16384 above"
            )]
            let pixels = px as u32;
            Some(u64::from(pixels))
        };
        pixels(self.width)?.checked_mul(pixels(self.height)?)
    }
}

/// Native adapter input. The adapter must independently collect a fresh,
/// bounded NSScreen/CGS snapshot and distinguish mirrored/unknown topology.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayObservation {
    pub physical_uuid: String,
    pub display_number: u32,
    pub primary: bool,
    pub mirrored: bool,
    pub geometry: Geometry,
    pub topology: Option<TopologyObservation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopologyObservation {
    pub current: CurrentSpaceObservation,
    pub spaces: Vec<SpaceObservation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceKind {
    User,
    System,
    Fullscreen,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceObservation {
    // None means absent/unknown, Some("") means native raw empty string.
    pub raw_uuid: Option<String>,
    pub space_number: u64,
    pub kind: SpaceKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurrentSpaceObservation {
    pub raw_uuid: Option<String>,
    pub space_number: u64,
    // Native Current Space sometimes omits type; exact matched listed row
    // establishes it. A contradictory explicit type always refuses.
    pub kind: Option<SpaceKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    MirroredDisplay,
    UnknownTopology,
    InvalidGeometry,
    SpaceLimit,
    InvalidSpace,
    AmbiguousSpace,
    UnverifiedUserSpace,
    SharedSpace,
    NoUserSpace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    DisplayLimit,
    UnknownDisplayIdentity,
    DuplicateDisplayIdentity,
    PrimaryUnverified,
    SurfaceLimit,
    TopologyLimit,
    ActivePixelLimit,
    #[cfg(test)]
    GenerationExhausted,
    #[cfg(test)]
    AuthorityUnverified,
    #[cfg(test)]
    StaleAuthorityEpoch,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceSpec {
    pub key: SurfaceKey,
    pub geometry: Geometry,
    /// Runtime observations only. Do not treat either number as a durable identity.
    pub display_number: u32,
    pub observed_space_number: u64,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub primary: Option<DisplayKey>,
    pub surfaces: BTreeMap<SurfaceKey, SurfaceSpec>,
    pub refusals: BTreeMap<DisplayKey, Refusal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ObservedUuid {
    Verified(VerifiedSpaceKey),
    Empty,
}

fn space_uuid(raw: Option<&str>) -> Option<ObservedUuid> {
    let raw = raw?;
    if raw.is_empty() {
        return Some(ObservedUuid::Empty);
    }
    VerifiedSpaceKey::parse(raw).map(ObservedUuid::Verified)
}

#[derive(Clone)]
struct Row {
    uuid: ObservedUuid,
    number: u64,
    kind: SpaceKind,
}

#[derive(Clone)]
struct CheckedTopology {
    rows: Vec<Row>,
    current_number: u64,
}

fn check_topology(topology: &TopologyObservation) -> Result<CheckedTopology, Refusal> {
    if topology.spaces.is_empty() {
        return Err(Refusal::UnknownTopology);
    }
    if topology.spaces.len() > MAX_SPACES_PER_DISPLAY {
        return Err(Refusal::SpaceLimit);
    }
    let mut numbers = BTreeSet::new();
    let mut uuids = BTreeSet::new();
    let mut rows = Vec::with_capacity(topology.spaces.len());
    for observed in &topology.spaces {
        if observed.space_number == 0 || observed.space_number > i64::MAX as u64 || observed.kind == SpaceKind::Unknown
        {
            return Err(Refusal::InvalidSpace);
        }
        let uuid = space_uuid(observed.raw_uuid.as_deref()).ok_or(Refusal::InvalidSpace)?;
        if !numbers.insert(observed.space_number)
            || matches!(&uuid, ObservedUuid::Verified(id) if !uuids.insert(id.clone()))
        {
            return Err(Refusal::AmbiguousSpace);
        }
        rows.push(Row { uuid, number: observed.space_number, kind: observed.kind });
    }
    let current = &topology.current;
    let current_uuid = space_uuid(current.raw_uuid.as_deref()).ok_or(Refusal::InvalidSpace)?;
    let current_row = rows.iter().find(|row| row.number == current.space_number).ok_or(Refusal::InvalidSpace)?;
    if current_row.uuid != current_uuid || current.kind.is_some_and(|kind| kind != current_row.kind) {
        return Err(Refusal::InvalidSpace);
    }
    let user_count = rows.iter().filter(|row| row.kind == SpaceKind::User).count();
    if user_count == 0 {
        return Err(Refusal::NoUserSpace);
    }
    // Do not collapse multiple unknown User Spaces into one surface and do not
    // persist a guessed UUID. Only the exactly observed singleton can use an
    // ephemeral default-only live overlay. Nothing here authorizes native pin/set.
    if rows.iter().any(|row| row.kind == SpaceKind::User && row.uuid == ObservedUuid::Empty)
        && (rows.len() != 1 || current_row.kind != SpaceKind::User)
    {
        return Err(Refusal::UnverifiedUserSpace);
    }
    Ok(CheckedTopology { rows, current_number: current.space_number })
}

/// The physical identity map must be unambiguous across the entire snapshot.
/// Individual unsupported displays are explicitly refused while independent
/// valid ones can render. Shared/duplicate Space UUID or numeric identity is
/// treated as unknown *independent* authority on every involved display.
pub fn plan(displays: &[DisplayObservation]) -> Result<Plan, PlanError> {
    if displays.len() > MAX_DISPLAYS {
        return Err(PlanError::DisplayLimit);
    }
    let mut primary = None;
    let mut by_number = BTreeSet::new();
    let mut by_key = BTreeMap::new();
    for display in displays {
        let key = DisplayKey::parse(&display.physical_uuid).ok_or(PlanError::UnknownDisplayIdentity)?;
        if display.display_number == 0 {
            return Err(PlanError::UnknownDisplayIdentity);
        }
        if !by_number.insert(display.display_number) || by_key.insert(key.clone(), display).is_some() {
            return Err(PlanError::DuplicateDisplayIdentity);
        }
        if display.primary && primary.replace(key).is_some() {
            return Err(PlanError::PrimaryUnverified);
        }
    }
    if !displays.is_empty() && primary.is_none() {
        return Err(PlanError::PrimaryUnverified);
    }
    let mut result = Plan { primary, surfaces: BTreeMap::new(), refusals: BTreeMap::new() };
    let mut checked = BTreeMap::new();
    let mut space_uuid_owners: BTreeMap<VerifiedSpaceKey, BTreeSet<DisplayKey>> = BTreeMap::new();
    let mut space_number_owners: BTreeMap<u64, BTreeSet<DisplayKey>> = BTreeMap::new();
    for (key, display) in &by_key {
        // Observe identifiers from *all* bounded rows, even a refused mirror
        // or malformed display. A valid peer may not claim an overlapping
        // Space identity merely because the other display cannot render.
        if let Some(topology) = &display.topology {
            // An over-limit peer cannot safely be treated as an absent one:
            // there may be an unexamined overlapping identity in its rows.
            if topology.spaces.len() > MAX_SPACES_PER_DISPLAY {
                return Err(PlanError::TopologyLimit);
            }
            for (number, raw_uuid) in topology
                .spaces
                .iter()
                .map(|row| (row.space_number, row.raw_uuid.as_deref()))
                .chain(std::iter::once((topology.current.space_number, topology.current.raw_uuid.as_deref())))
            {
                if number > 0 {
                    space_number_owners.entry(number).or_default().insert(key.clone());
                }
                if let Some(id) = raw_uuid.and_then(VerifiedSpaceKey::parse) {
                    space_uuid_owners.entry(id).or_default().insert(key.clone());
                }
            }
        }
        let candidate = if display.mirrored {
            Err(Refusal::MirroredDisplay)
        } else if display.geometry.pixel_count().is_none() {
            Err(Refusal::InvalidGeometry)
        } else {
            display.topology.as_ref().ok_or(Refusal::UnknownTopology).and_then(check_topology)
        };
        match candidate {
            Ok(topology) => {
                checked.insert(key.clone(), topology);
            }
            Err(reason) => {
                result.refusals.insert(key.clone(), reason);
            }
        }
    }
    for owners in space_uuid_owners.values().chain(space_number_owners.values()).filter(|owners| owners.len() > 1) {
        for display in owners {
            checked.remove(display);
            result.refusals.entry(display.clone()).or_insert(Refusal::SharedSpace);
        }
    }
    let mut active_pixels = 0u64;
    for (key, topology) in checked {
        let display = by_key[&key];
        for row in topology.rows.into_iter().filter(|row| row.kind == SpaceKind::User) {
            if result.surfaces.len() == MAX_SURFACES {
                return Err(PlanError::SurfaceLimit);
            }
            let space = match row.uuid {
                ObservedUuid::Verified(id) => SpaceKey::Verified(id),
                ObservedUuid::Empty => SpaceKey::RuntimeDefaultOnly,
            };
            let surface = SurfaceKey { display: key.clone(), space };
            let active = topology.current_number == row.number;
            if active {
                active_pixels = active_pixels
                    .checked_add(display.geometry.pixel_count().ok_or(PlanError::ActivePixelLimit)?)
                    .filter(|sum| *sum <= MAX_ACTIVE_PIXELS)
                    .ok_or(PlanError::ActivePixelLimit)?;
            }
            let spec = SurfaceSpec {
                key: surface.clone(),
                geometry: display.geometry,
                display_number: display.display_number,
                observed_space_number: row.number,
                active,
            };
            let replaced = result.surfaces.insert(surface, spec);
            debug_assert!(replaced.is_none());
        }
    }
    Ok(result)
}

/// Process-local, nonzero monotonically advancing adapter observation epoch.
/// A future native adapter must independently verify boot, graphical session,
/// `WindowServer` and connection continuity; on a discontinuity or loss of
/// authority, advance this token (never wrap) or pass None. This token is NOT
/// native authority, a Space UUID, or persistent/cross-process identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObservationEpoch(u64);

impl ObservationEpoch {
    pub fn new(value: u64) -> Option<Self> {
        (value != 0).then_some(Self(value))
    }
}

// Inventory-only integration must not bind or allocate renderer generations.
// Keep the pure future reconciliation contract in deterministic tests until
// a separately validated renderer integration actually consumes these types.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Generation(u64);

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceInstance {
    pub generation: Generation,
    pub spec: SurfaceSpec,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Remove(SurfaceInstance),
    /// Retire the previous render binding before ANY new binding is installed.
    /// The caller can retain its native window shell for a later Reconfigure.
    RetireForReconfigure(SurfaceInstance),
    Create(SurfaceInstance),
    /// Resize/repin/activate/deactivate are future caller decisions, not actual
    /// native mutations here. Any changed observation invalidates stale work.
    Reconfigure {
        previous: SurfaceInstance,
        next: SurfaceInstance,
    },
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub struct Reconciliation {
    pub actions: Vec<Action>,
    pub authority_epoch: Option<ObservationEpoch>,
    pub primary: Option<DisplayKey>,
    pub refusals: BTreeMap<DisplayKey, Refusal>,
    /// Fatal inconsistency clears all previous surfaces (fail closed).
    pub failure: Option<PlanError>,
}

/// Topology generations cover detach/reconnect, active-Space and geometry
/// changes. Future media assignments need their own per-render generation;
/// a topology callback cannot by itself authorize a new renderer or native setter.
#[cfg(test)]
pub struct Reconciler {
    current: BTreeMap<SurfaceKey, SurfaceInstance>,
    next_generation: u64,
    last_epoch: Option<ObservationEpoch>,
    authority_lost: bool,
}

#[cfg(test)]
impl Default for Reconciler {
    fn default() -> Self {
        Self { current: BTreeMap::new(), next_generation: 1, last_epoch: None, authority_lost: false }
    }
}

#[cfg(test)]
impl Reconciler {
    pub fn instances(&self) -> &BTreeMap<SurfaceKey, SurfaceInstance> {
        &self.current
    }

    pub fn accepts_render_callback(&self, key: &SurfaceKey, generation: Generation) -> bool {
        self.current.get(key).is_some_and(|instance| instance.generation == generation && instance.spec.active)
    }

    fn fail(&mut self, failure: PlanError) -> Reconciliation {
        let actions = std::mem::take(&mut self.current).into_values().map(Action::Remove).collect();
        Reconciliation {
            actions,
            authority_epoch: None,
            primary: None,
            refusals: BTreeMap::new(),
            failure: Some(failure),
        }
    }

    pub fn reconcile(&mut self, epoch: Option<ObservationEpoch>, displays: &[DisplayObservation]) -> Reconciliation {
        // Equal geometry and IDs alone never establish uninterrupted authority.
        // A missing/stale observation retires every prior surface and requires
        // a strictly newer adapter epoch before rendering again. The last seen
        // epoch is retained even on failure to reject replay.
        let Some(epoch) = epoch else {
            self.authority_lost = true;
            return self.fail(PlanError::AuthorityUnverified);
        };
        if self.last_epoch.is_some_and(|last| epoch < last || (epoch == last && self.authority_lost)) {
            self.authority_lost = true;
            return self.fail(PlanError::StaleAuthorityEpoch);
        }
        let continuity = self.last_epoch == Some(epoch) && !self.authority_lost;
        self.last_epoch = Some(epoch);
        self.authority_lost = false;
        let planned = match plan(displays) {
            Ok(plan) => plan,
            Err(error) => return self.fail(error),
        };
        let mut next = BTreeMap::new();
        let mut next_generation = self.next_generation;
        let mut actions = Vec::new();
        let mut install = Vec::new();
        // Remove disappeared/unsupported surfaces and retire every changed
        // previous binding before any install. This also covers simultaneous
        // numeric display-ID swaps across two physical displays.
        for (key, instance) in &self.current {
            if !continuity || !planned.surfaces.contains_key(key) {
                actions.push(Action::Remove(instance.clone()));
            }
        }
        for (key, spec) in planned.surfaces {
            if let Some(instance) = self.current.get(&key).filter(|instance| continuity && instance.spec == spec) {
                next.insert(key, instance.clone());
                continue;
            }
            let Some(after) = next_generation.checked_add(1) else {
                return self.fail(PlanError::GenerationExhausted);
            };
            let instance = SurfaceInstance { generation: Generation(next_generation), spec };
            next_generation = after;
            match self.current.get(&key).filter(|_| continuity) {
                Some(previous) => {
                    actions.push(Action::RetireForReconfigure(previous.clone()));
                    install.push(Action::Reconfigure { previous: previous.clone(), next: instance.clone() });
                }
                None => install.push(Action::Create(instance.clone())),
            }
            next.insert(key, instance);
        }
        actions.extend(install);
        self.next_generation = next_generation;
        self.current = next;
        Reconciliation {
            actions,
            authority_epoch: Some(epoch),
            primary: planned.primary,
            refusals: planned.refusals,
            failure: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uuid(n: u64) -> String {
        format!("00000000-0000-4000-8000-{n:012x}")
    }

    fn row(id: u64) -> SpaceObservation {
        SpaceObservation { raw_uuid: Some(uuid(id)), space_number: id, kind: SpaceKind::User }
    }

    fn current(row: &SpaceObservation) -> CurrentSpaceObservation {
        CurrentSpaceObservation { raw_uuid: row.raw_uuid.clone(), space_number: row.space_number, kind: None }
    }

    fn screen(physical: u64, number: u32, primary: bool, spaces: &[u64]) -> DisplayObservation {
        let rows: Vec<_> = spaces.iter().copied().map(row).collect();
        DisplayObservation {
            physical_uuid: uuid(physical),
            display_number: number,
            primary,
            mirrored: false,
            geometry: Geometry {
                x: if primary { 0.0 } else { -1920.0 },
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
                scale: if primary { 2.0 } else { 1.0 },
            },
            topology: Some(TopologyObservation { current: current(&rows[0]), spaces: rows }),
        }
    }

    fn key(physical: u64, space: u64) -> SurfaceKey {
        SurfaceKey {
            display: DisplayKey::parse(&uuid(physical)).unwrap(),
            space: SpaceKey::Verified(VerifiedSpaceKey::parse(&uuid(space)).unwrap()),
        }
    }

    fn assert_actions_replay(
        previous: &BTreeMap<SurfaceKey, SurfaceInstance>,
        result: &Reconciliation,
        next: &BTreeMap<SurfaceKey, SurfaceInstance>,
    ) {
        // Independent transaction oracle: all retiring work happens before
        // attachment, and attachments may not alias another physical display's
        // observed number. The same display may legitimately have many Spaces.
        let mut observed = previous.clone();
        let mut retired = BTreeMap::new();
        let mut installing = false;
        for action in &result.actions {
            match action {
                Action::Remove(instance) => {
                    assert!(!installing);
                    assert_eq!(observed.remove(&instance.spec.key).as_ref(), Some(instance));
                }
                Action::RetireForReconfigure(instance) => {
                    assert!(!installing);
                    assert_eq!(observed.remove(&instance.spec.key).as_ref(), Some(instance));
                    assert!(retired.insert(instance.spec.key.clone(), instance.clone()).is_none());
                }
                Action::Create(instance) => {
                    installing = true;
                    assert!(observed.insert(instance.spec.key.clone(), instance.clone()).is_none());
                }
                Action::Reconfigure { previous, next: instance } => {
                    installing = true;
                    assert_eq!(retired.remove(&instance.spec.key).as_ref(), Some(previous));
                    assert_ne!(previous.generation, instance.generation);
                    assert!(observed.insert(instance.spec.key.clone(), instance.clone()).is_none());
                }
            }
            let mut display_by_id = BTreeMap::new();
            for instance in observed.values() {
                assert!(
                    display_by_id
                        .insert(instance.spec.display_number, &instance.spec.key.display)
                        .is_none_or(|old| old == &instance.spec.key.display)
                );
            }
        }
        assert!(retired.is_empty());
        assert_eq!(&observed, next);
    }

    #[test]
    fn canonical_uuid_requires_exact_shape_and_nonzero_identity() {
        let upper = "ABCDEF12-ABCD-4000-8000-0123456789AB";
        assert_eq!(DisplayKey::parse(upper).unwrap().as_str(), upper.to_ascii_lowercase());
        assert_eq!(VerifiedSpaceKey::parse(upper).unwrap().as_str(), upper.to_ascii_lowercase());
        for bad in [
            "",
            "00000000-0000-0000-0000-000000000000",
            "abc",
            "*",
            "42",
            "{ABCDEF12-ABCD-4000-8000-0123456789AB}",
            "abcdef12-abcd-4000-8000-0123456789az",
        ] {
            assert!(DisplayKey::parse(bad).is_none());
            assert!(VerifiedSpaceKey::parse(bad).is_none());
        }
    }

    #[test]
    fn independently_verified_screens_keep_own_geometry_and_active_space() {
        let a = screen(100, 1, true, &[11, 12]);
        let mut b = screen(200, 2, false, &[21, 22]);
        let topology = b.topology.as_mut().unwrap();
        topology.current = current(&topology.spaces[1]);
        b.geometry.y = -240.0;
        let planned = plan(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(planned.surfaces.len(), 4);
        assert!(planned.refusals.is_empty());
        assert_eq!(planned.surfaces[&key(100, 11)].geometry, a.geometry);
        assert_eq!(planned.surfaces[&key(200, 22)].geometry, b.geometry);
        assert!(planned.surfaces[&key(100, 11)].active && planned.surfaces[&key(200, 22)].active);
        assert!(!planned.surfaces[&key(100, 12)].active && !planned.surfaces[&key(200, 21)].active);
        assert_eq!(planned.surfaces.values().filter(|s| s.active).count(), 2);
        assert_eq!(a.geometry.pixel_count(), Some(3840 * 2160));
        assert_eq!(b.geometry.pixel_count(), Some(1920 * 1080));
    }

    #[test]
    fn primary_and_observation_order_do_not_recreate_same_physical_surfaces() {
        let mut a = screen(100, 1, true, &[11]);
        let mut b = screen(200, 2, false, &[21]);
        let mut state = Reconciler::default();
        assert_eq!(state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone(), b.clone()]).actions.len(), 2);
        let before = state.instances().clone();
        a.primary = false;
        b.primary = true;
        let next = state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[b, a]);
        assert!(next.actions.is_empty());
        assert_eq!(state.instances(), &before);
        assert_eq!(next.primary, DisplayKey::parse(&uuid(200)));
    }

    #[test]
    fn detach_reconnect_and_numeric_swap_retire_all_old_bindings_first() {
        let mut a = screen(100, 1, true, &[11]);
        let mut b = screen(200, 2, false, &[21]);
        let mut state = Reconciler::default();
        state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone(), b.clone()]);
        let before = state.instances().clone();
        a.display_number = 2;
        b.display_number = 1;
        let swap = state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone(), b.clone()]);
        assert_actions_replay(&before, &swap, state.instances());
        assert_eq!(swap.actions.len(), 4);
        for old in before.values() {
            assert!(!state.accepts_render_callback(&old.spec.key, old.generation));
        }
        let attached = state.instances()[&key(200, 21)].clone();
        let before = state.instances().clone();
        let gone = state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone()]);
        assert_actions_replay(&before, &gone, state.instances());
        assert!(!state.accepts_render_callback(&attached.spec.key, attached.generation));
        let replacement = screen(300, 1, false, &[31]);
        state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone(), replacement]);
        assert!(!state.accepts_render_callback(&attached.spec.key, attached.generation));
        state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone()]);
        state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a, b]);
        assert_ne!(state.instances()[&key(200, 21)].generation, attached.generation);
    }

    #[test]
    fn resize_and_active_space_change_invalidate_stale_render_callbacks() {
        let mut a = screen(100, 1, true, &[11, 12]);
        let mut state = Reconciler::default();
        state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone()]);
        let old = state.instances()[&key(100, 11)].clone();
        let inactive = state.instances()[&key(100, 12)].clone();
        assert!(state.accepts_render_callback(&old.spec.key, old.generation));
        assert!(!state.accepts_render_callback(&inactive.spec.key, inactive.generation));
        a.geometry.width = 2048.0;
        a.topology.as_mut().unwrap().current = current(&a.topology.as_ref().unwrap().spaces[1]);
        let before = state.instances().clone();
        let change = state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a]);
        assert_actions_replay(&before, &change, state.instances());
        assert!(!state.accepts_render_callback(&old.spec.key, old.generation));
        assert!(!state.accepts_render_callback(&inactive.spec.key, inactive.generation));
        let active = &state.instances()[&key(100, 12)];
        assert!(state.accepts_render_callback(&active.spec.key, active.generation));
    }

    #[test]
    fn only_exact_single_raw_empty_user_space_can_render_ephemeral_default() {
        let mut a = screen(100, 1, true, &[11]);
        let topo = a.topology.as_mut().unwrap();
        topo.spaces[0].raw_uuid = Some(String::new());
        topo.current = current(&topo.spaces[0]);
        let parsed = plan(&[a.clone()]).unwrap();
        let surface = parsed.surfaces.values().next().unwrap();
        assert_eq!(surface.key.space, SpaceKey::RuntimeDefaultOnly);
        assert!(surface.key.persistent_target().is_none());
        assert!(surface.active);
        let mut ambiguous = a.clone();
        ambiguous.topology.as_mut().unwrap().spaces.push(row(12));
        let result = plan(&[ambiguous]).unwrap();
        assert!(result.surfaces.is_empty());
        assert_eq!(result.refusals[&surface.key.display], Refusal::UnverifiedUserSpace);
        a.topology.as_mut().unwrap().current.raw_uuid = None;
        let refused = plan(&[a]).unwrap();
        assert!(refused.surfaces.is_empty());
        assert_eq!(refused.refusals[&surface.key.display], Refusal::InvalidSpace);
    }

    #[test]
    fn mirror_unknown_and_shared_space_refusals_are_explicit_and_never_aliased() {
        let mut a = screen(100, 1, true, &[11]);
        let mut b = screen(200, 2, false, &[21]);
        let c = screen(300, 3, false, &[31]);
        // Shared numeric or UUID across two physical displays blocks both.
        b.topology.as_mut().unwrap().spaces[0].raw_uuid = Some(uuid(11));
        b.topology.as_mut().unwrap().current.raw_uuid = Some(uuid(11));
        let result = plan(&[a.clone(), b.clone(), c.clone()]).unwrap();
        assert_eq!(result.surfaces.len(), 1);
        assert!(result.surfaces.contains_key(&key(300, 31)));
        assert_eq!(result.refusals[&key(100, 11).display], Refusal::SharedSpace);
        assert_eq!(result.refusals[&key(200, 21).display], Refusal::SharedSpace);
        // Refusing a mirrored display does not grant its Space to a peer.
        b.mirrored = true;
        let result = plan(&[a.clone(), b, c.clone()]).unwrap();
        assert_eq!(result.refusals[&key(200, 21).display], Refusal::MirroredDisplay);
        assert_eq!(result.refusals[&key(100, 11).display], Refusal::SharedSpace);
        a.topology = None;
        let result = plan(&[a, c]).unwrap();
        assert_eq!(result.surfaces.len(), 1);
        assert_eq!(result.refusals[&key(100, 11).display], Refusal::UnknownTopology);
    }

    #[test]
    fn fullscreen_current_has_no_active_user_surface_and_unknown_kind_fails_closed() {
        let mut a = screen(100, 1, true, &[11, 12]);
        let top = a.topology.as_mut().unwrap();
        top.spaces[1].kind = SpaceKind::Fullscreen;
        top.current = current(&top.spaces[1]);
        let result = plan(&[a.clone()]).unwrap();
        assert_eq!(result.surfaces.len(), 1);
        assert!(!result.surfaces[&key(100, 11)].active);
        a.topology.as_mut().unwrap().spaces[0].kind = SpaceKind::Unknown;
        let result = plan(&[a]).unwrap();
        assert!(result.surfaces.is_empty());
        assert_eq!(result.refusals[&key(100, 11).display], Refusal::InvalidSpace);
    }

    #[test]
    fn duplicate_physical_or_numeric_identity_and_unverified_primary_clear_all() {
        let a = screen(100, 1, true, &[11]);
        let mut b = screen(200, 2, false, &[21]);
        let mut state = Reconciler::default();
        state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone(), b.clone()]);
        let before = state.instances().clone();
        b.display_number = 1;
        let refused = state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone(), b.clone()]);
        assert_eq!(refused.failure, Some(PlanError::DuplicateDisplayIdentity));
        assert_actions_replay(&before, &refused, state.instances());
        assert!(state.instances().is_empty());
        b.display_number = 2;
        b.physical_uuid = a.physical_uuid.to_ascii_uppercase();
        assert_eq!(plan(&[a.clone(), b]), Err(PlanError::DuplicateDisplayIdentity));
        let mut a = a;
        a.primary = false;
        assert_eq!(plan(&[a]), Err(PlanError::PrimaryUnverified));
        assert_eq!(plan(&[]).unwrap().primary, None);
    }

    #[test]
    fn capacity_and_geometry_limits_fail_explicitly() {
        let mut screens: Vec<_> =
            (0..4).map(|i| screen(100 + u64::from(i), i + 1, i == 0, &[1000 + u64::from(i)])).collect();
        assert_eq!(plan(&screens).unwrap().surfaces.len(), 4);
        screens.push(screen(105, 5, false, &[1005]));
        assert_eq!(plan(&screens), Err(PlanError::DisplayLimit));
        screens.pop();
        let mut a = screen(100, 1, true, &(1..=16).collect::<Vec<_>>());
        assert_eq!(plan(&[a.clone()]).unwrap().surfaces.len(), 16);
        a.topology.as_mut().unwrap().spaces.push(row(17));
        assert_eq!(plan(&[a]), Err(PlanError::TopologyLimit));
        let a = screen(100, 1, true, &(1..=16).collect::<Vec<_>>());
        let b = screen(200, 2, false, &(21..=36).collect::<Vec<_>>());
        assert_eq!(plan(&[a.clone(), b.clone()]).unwrap().surfaces.len(), MAX_SURFACES);
        assert_eq!(plan(&[a, b, screen(300, 3, false, &[41])]), Err(PlanError::SurfaceLimit));
        for d in &mut screens {
            d.geometry.width = 8192.0;
            d.geometry.height = 8192.0;
            d.geometry.scale = 1.0;
        }
        assert_eq!(plan(&screens), Err(PlanError::ActivePixelLimit));
        let mut a = screens.remove(0);
        a.geometry.scale = f64::NAN;
        assert_eq!(plan(&[a.clone()]).unwrap().refusals[&key(100, 1000).display], Refusal::InvalidGeometry);
        a.geometry.scale = 1.0;
        a.geometry.width = f64::INFINITY;
        assert_eq!(plan(&[a]).unwrap().refusals[&key(100, 1000).display], Refusal::InvalidGeometry);
    }

    #[test]
    fn generation_exhaustion_clears_previous_and_never_wraps() {
        let a = screen(100, 1, true, &[11]);
        let mut state = Reconciler { current: BTreeMap::new(), next_generation: u64::MAX - 1, ..Reconciler::default() };
        state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a.clone()]);
        let before = state.instances().clone();
        let mut a = a;
        a.geometry.scale = 1.0;
        let failed = state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &[a]);
        assert_eq!(failed.failure, Some(PlanError::GenerationExhausted));
        assert_actions_replay(&before, &failed, state.instances());
        assert!(state.instances().is_empty());
    }

    #[test]
    fn new_or_unknown_authority_epoch_invalidates_identical_snapshot_and_replay() {
        let a = screen(100, 1, true, &[11]);
        let epoch = |value| ObservationEpoch::new(value);
        assert_eq!(epoch(0), None);
        let mut state = Reconciler::default();
        state.reconcile(epoch(1), std::slice::from_ref(&a));
        let first = state.instances()[&key(100, 11)].clone();
        let before = state.instances().clone();
        let changed = state.reconcile(epoch(2), std::slice::from_ref(&a));
        assert_eq!(changed.authority_epoch, epoch(2));
        assert_eq!(changed.actions.len(), 2);
        assert!(matches!(changed.actions[0], Action::Remove(_)) && matches!(changed.actions[1], Action::Create(_)));
        assert_actions_replay(&before, &changed, state.instances());
        assert!(!state.accepts_render_callback(&first.spec.key, first.generation));
        let second = state.instances()[&key(100, 11)].clone();
        let lost = state.reconcile(None, std::slice::from_ref(&a));
        assert_eq!(lost.failure, Some(PlanError::AuthorityUnverified));
        assert!(state.instances().is_empty());
        assert!(!state.accepts_render_callback(&second.spec.key, second.generation));
        for stale in [1, 2] {
            let refused = state.reconcile(epoch(stale), std::slice::from_ref(&a));
            assert_eq!(refused.failure, Some(PlanError::StaleAuthorityEpoch));
            assert!(state.instances().is_empty());
        }
        let resumed = state.reconcile(epoch(3), std::slice::from_ref(&a));
        assert_eq!(resumed.authority_epoch, epoch(3));
        let third = state.instances()[&key(100, 11)].clone();
        assert!(third.generation > second.generation && second.generation > first.generation);
        // A replay arriving after the new epoch also clears previous work.
        let replay = state.reconcile(epoch(2), std::slice::from_ref(&a));
        assert_eq!(replay.failure, Some(PlanError::StaleAuthorityEpoch));
        assert!(!state.accepts_render_callback(&third.spec.key, third.generation));
        assert_eq!(state.reconcile(epoch(3), std::slice::from_ref(&a)).failure, Some(PlanError::StaleAuthorityEpoch));
        assert!(state.reconcile(epoch(4), &[a]).failure.is_none());
    }

    #[test]
    fn seeded_lifecycle_sequences_preserve_bounded_transaction_and_no_stale_generations() {
        // Standard-library deterministic xorshift, no host or external inputs.
        for seed in 1u64..=64 {
            let mut rng = seed;
            let mut pick = |limit: u64| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng % limit
            };
            let mut state = Reconciler::default();
            let mut seen_generations = BTreeSet::new();
            for _ in 0..96 {
                let mut observations = Vec::new();
                for index in 0..3u32 {
                    if pick(4) == 0 {
                        continue;
                    }
                    let n = 100 + u64::from(index);
                    let first = 1000 + 10 * u64::from(index);
                    let mut d = screen(n, index + 1, false, &[first, first + 1]);
                    d.geometry.x = f64::from(index) * 1920.0 - 1920.0;
                    d.geometry.scale = if pick(2) == 0 { 1.0 } else { 2.0 };
                    if pick(2) == 0 {
                        let t = d.topology.as_mut().unwrap();
                        t.current = current(&t.spaces[1]);
                    }
                    if pick(9) == 0 {
                        d.mirrored = true;
                    }
                    observations.push(d);
                }
                if !observations.is_empty() {
                    let primary = pick(observations.len() as u64) as usize;
                    observations[primary].primary = true;
                }
                if pick(2) == 0 {
                    observations.reverse();
                }
                if observations.len() > 1 && pick(12) == 0 {
                    observations[1].display_number = observations[0].display_number;
                }
                let before = state.instances().clone();
                let result = state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &observations);
                assert_actions_replay(&before, &result, state.instances());
                assert!(state.instances().len() <= MAX_SURFACES);
                assert!(state.instances().values().filter(|s| s.spec.active).count() <= MAX_DISPLAYS);
                for (key, next) in state.instances() {
                    if before.get(key).is_none_or(|old| old.generation != next.generation) {
                        assert!(seen_generations.insert(next.generation));
                    }
                }
                for (key, old) in &before {
                    let expected = state
                        .instances()
                        .get(key)
                        .is_some_and(|next| next.spec.active && next.generation == old.generation);
                    assert_eq!(state.accepts_render_callback(key, old.generation), expected);
                }
                let mut reversed = observations;
                reversed.reverse();
                let repeat = state.reconcile(Some(ObservationEpoch::new(1).unwrap()), &reversed);
                assert!(repeat.actions.is_empty());
                assert_eq!(repeat.failure, result.failure);
                assert_eq!(repeat.refusals, result.refusals);
            }
        }
    }
}

#[cfg(test)]
#[path = "planner_lifecycle_stress.rs"]
mod planner_lifecycle_stress;
