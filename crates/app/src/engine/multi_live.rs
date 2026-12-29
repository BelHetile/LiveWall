//! Live-window authority and binding policy only. The topology observer and
//! pure reconciler never grant native desktop/Lock wallpaper setter authority.
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use objc2::MainThreadMarker;

#[cfg(test)]
use super::scoped_live::supports_material;
use super::scoped_live::{LiveScope, NativePolicy};
use crate::app::display_inventory::SharedDisplayInventory;
use crate::engine::display::Display;
#[cfg(test)]
use crate::model::ItemKind;
use crate::model::Library;
#[cfg(feature = "test-support")]
use crate::platform::multi_display::NativeRefusal;
use crate::platform::multi_display::{Capture, SinglePhysicalDisplay};
use crate::platform::multi_display_planner as plan;
use crate::platform::spaces::SurfaceKey;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum LiveMode {
    #[default]
    Unverified,
    LegacySingle,
    VerifiedSingle,
    VerifiedMultiple,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum LiveTargetState {
    #[default]
    Empty,
    UnsupportedMaterial,
    UnsupportedAssignment,
    Waiting,
    Attached,
    Unavailable,
    Protected,
}

/// Redacted, bounded, actual current live-render status. No item UUID,
/// filename, source, full OS authority or system desktop assignment state.
#[derive(Clone, Debug)]
pub(crate) struct LiveTargetStatus {
    pub display: String,
    pub space: Option<String>,
    pub primary: bool,
    pub scope: LiveScope,
    pub state: LiveTargetState,
    pub revision: crate::platform::multi_display::TopologyRevision,
}

#[derive(Clone, Debug)]
pub(super) struct Candidate {
    pub instance: plan::SurfaceInstance,
    pub raw_space: String,
    pub primary: bool,
    pub binding: uuid::Uuid,
}

impl Candidate {
    pub fn key(&self) -> SurfaceKey {
        SurfaceKey::observed(
            self.raw_space.clone(),
            self.instance.spec.key.clone(),
            self.instance.generation,
            self.binding,
        )
    }

    #[cfg(test)]
    pub fn accepts(&self, kind: ItemKind) -> bool {
        supports_material(self.primary, kind)
    }

    pub fn scope(&self) -> Option<LiveScope> {
        let key = &self.instance.spec.key;
        match &key.space {
            plan::SpaceKey::Verified(space) => {
                LiveScope::verified(key.display.as_str(), space.as_str(), &self.raw_space, self.primary)
            }
            plan::SpaceKey::RuntimeDefaultOnly if self.raw_space.is_empty() => {
                Some(LiveScope::runtime_default(self.primary))
            }
            plan::SpaceKey::RuntimeDefaultOnly => None,
        }
    }
}

/// A planner row without an exact model-scope projection is not a
/// complete native inventory. In particular a strict single-screen gate
/// must not be issued when the current typed binding cannot be resolved.
fn admit_scope(candidate: Option<&Candidate>, refused: &mut usize) -> bool {
    if candidate.is_some_and(|candidate| candidate.scope().is_some()) {
        return true;
    }
    *refused = refused.saturating_add(1);
    false
}

fn binding_for(
    previous: Option<&Candidate>,
    instance: &plan::SurfaceInstance,
    raw_space: &str,
    primary: bool,
) -> uuid::Uuid {
    previous
        .filter(|old| old.instance == *instance && old.primary == primary && old.raw_space == raw_space)
        .map_or_else(uuid::Uuid::new_v4, |old| old.binding)
}

/// A failed observation after *any* new typed authority must never silently
/// rebuild the old primary fallback. Legacy is startup compatibility only;
/// once typed authority has been seen a fresh exact plan is required.
#[derive(Default)]
struct Continuity {
    typed_seen: bool,
}

impl Continuity {
    fn mode(&mut self, verified: bool, displays: usize, physical_single: bool) -> LiveMode {
        if verified && displays > 1 {
            self.typed_seen = true;
            return LiveMode::VerifiedMultiple;
        }
        if verified && displays == 1 && physical_single {
            self.typed_seen = true;
            return LiveMode::VerifiedSingle;
        }
        if !self.typed_seen && !verified && physical_single {
            return LiveMode::LegacySingle;
        }
        LiveMode::Unverified
    }
}

#[derive(Default)]
pub(super) struct MultiLive {
    shared: Rc<SharedDisplayInventory>,
    latest: Option<Capture>,
    #[cfg(feature = "test-support")]
    qa_live: bool,
    planner: plan::Reconciler,
    continuity: Continuity,
    mode: LiveMode,
    legacy: Option<SinglePhysicalDisplay>,
    candidates: BTreeMap<plan::SurfaceKey, Candidate>,
    retired: BTreeSet<(plan::SurfaceKey, plan::Generation)>,
    refused: usize,
    demand: BTreeMap<plan::SurfaceKey, LiveTargetState>,
}

impl MultiLive {
    pub fn for_profile(paths: &crate::paths::Paths, native: bool, shared: Rc<SharedDisplayInventory>) -> Self {
        #[cfg(not(feature = "test-support"))]
        let _ = (paths, native);
        Self {
            shared,
            #[cfg(feature = "test-support")]
            qa_live: native && super::display::qa_live_profile(paths),
            ..Self::default()
        }
    }

    pub fn mode(&self) -> LiveMode {
        self.mode
    }

    pub fn legacy(&self) -> bool {
        self.mode == LiveMode::LegacySingle
    }

    /// Cached-only exact continuity check. An ordinary native revalidation
    /// can publish a changed/refused observation before the next App sync;
    /// the old planner binding alone never authorizes another layer touch.
    pub fn authority_current(&self) -> bool {
        if self.mode == LiveMode::Unverified {
            return false;
        }
        let Some(expected) = self.latest.as_ref() else {
            return false;
        };
        #[cfg(feature = "test-support")]
        if self.legacy() && self.qa_live && expected.refusal == Some(NativeRefusal::Unavailable) {
            return self.shared.qa_live_allowed();
        }
        self.shared.matches_current(expected)
    }

    pub fn mark_render_invalidation(&self) {
        self.shared.mark_render_invalidation();
    }

    pub fn native_single(&self) -> bool {
        self.mode == LiveMode::VerifiedSingle && self.refused == 0
    }

    pub fn inventory(&self) -> Option<&Capture> {
        self.latest.as_ref()
    }

    pub fn native_gate(&self) -> Option<NativeGate> {
        if !self.native_single() || self.latest.as_ref()?.revision.is_none() {
            return None;
        }
        Some(NativeGate { shared: Rc::clone(&self.shared), expected: self.latest.clone()? })
    }

    pub fn set_demand(&mut self, demand: BTreeMap<plan::SurfaceKey, LiveTargetState>) {
        self.demand = demand;
    }

    pub fn demand(&self, candidate: &Candidate) -> LiveTargetState {
        self.demand.get(&candidate.instance.spec.key).copied().unwrap_or_default()
    }

    pub fn candidates(&self) -> impl Iterator<Item = &Candidate> {
        self.candidates.values()
    }

    pub fn candidate(&self, key: &SurfaceKey) -> Option<&Candidate> {
        let (live, generation, binding) = key.live.as_ref()?;
        self.planner.accepts_render_callback(live, *generation).then_some(())?;
        self.candidates.get(live).filter(|candidate| candidate.raw_space == key.space && &candidate.binding == binding)
    }

    pub fn retire_before_install(&self, key: &SurfaceKey, legacy_changed: bool) -> bool {
        if let Some((live, generation, _)) = key.live.as_ref() {
            self.retired.contains(&(live.clone(), *generation)) || self.candidate(key).is_none()
        } else {
            !self.legacy() || legacy_changed
        }
    }

    pub fn can_install(&self, key: &SurfaceKey, freshly_observed: bool) -> bool {
        freshly_observed && self.candidate(key).is_some()
    }

    /// Returns true if existing legacy bindings must be rebuilt. A verified
    /// binding is valid only if its composite key and planner generation are
    /// still in candidates; all invalid bindings retire before installation.
    pub fn refresh(&mut self, mtm: MainThreadMarker, primary: &Display, fresh: bool) -> bool {
        let Some(capture) = self.read(mtm, fresh) else {
            return self.invalidate();
        };
        self.accept(&capture, primary)
    }

    fn read(&self, mtm: MainThreadMarker, fresh: bool) -> Option<Capture> {
        let observed = if fresh { self.shared.capture_current(mtm) } else { self.shared.current() };
        if observed.is_some() {
            return observed;
        }
        #[cfg(feature = "test-support")]
        if self.qa_live && self.shared.qa_live_allowed() && !self.continuity.typed_seen {
            let single = super::display::qa_single_physical(mtm)?;
            // Legacy QA witness remains internal; never publishes typed
            // authority or a production inventory into the shared cache.
            return Some(Capture {
                epoch: None,
                displays: Vec::new(),
                refusal: Some(NativeRefusal::Unavailable),
                revision: None,
                single_physical_display: Some(single),
            });
        }
        None
    }

    fn accept(&mut self, capture: &Capture, primary: &Display) -> bool {
        let exact_single = capture.single_physical_display.as_ref().is_some_and(|single| {
            plan::DisplayKey::parse(&primary.uuid).as_ref() == Some(&single.display)
                && primary.id == single.display_number
                && single.geometry
                    == plan::Geometry {
                        x: primary.frame.origin.x,
                        y: primary.frame.origin.y,
                        width: primary.frame.size.width,
                        height: primary.frame.size.height,
                        scale: primary.scale,
                    }
        });
        let result = self.planner.reconcile(capture.epoch, &capture.displays);
        self.retired.clear();
        // Consume actual planner retire/install actions, not just display
        // count. Native bindings are removed before any later installation.
        for action in &result.actions {
            match action {
                plan::Action::Remove(old) | plan::Action::RetireForReconfigure(old) => {
                    self.retired.insert((old.spec.key.clone(), old.generation));
                }
                plan::Action::Create(next) => {
                    debug_assert_eq!(self.planner.instances().get(&next.spec.key), Some(next));
                }
                plan::Action::Reconfigure { previous, next } => {
                    debug_assert_ne!(previous.generation, next.generation);
                    debug_assert_eq!(self.planner.instances().get(&next.spec.key), Some(next));
                }
            }
        }
        let exact_primary = plan::DisplayKey::parse(&primary.uuid);
        let primary_frame_matches = exact_primary.is_some()
            && result.primary == exact_primary
            && capture.displays.iter().any(|display| {
                plan::DisplayKey::parse(&display.physical_uuid) == exact_primary
                    && display.display_number == primary.id
                    && display.geometry
                        == (plan::Geometry {
                            x: primary.frame.origin.x,
                            y: primary.frame.origin.y,
                            width: primary.frame.size.width,
                            height: primary.frame.size.height,
                            scale: primary.scale,
                        })
            });
        // If a valid epoch was returned with an inconsistent plan, refuse;
        // do not interpret malformed authority as a legacy fallback or clear
        // the prior multiple-display latch from an ambiguous one-screen plan.
        let verified = result.authority_epoch.is_some()
            && result.failure.is_none()
            && primary_frame_matches
            && (capture.displays.len() > 1 || result.refusals.is_empty());
        if capture.epoch.is_some() {
            self.continuity.typed_seen = true;
        }
        let permit_legacy = exact_single && capture.epoch.is_none();
        let next =
            self.continuity.mode(verified, capture.displays.len(), if verified { exact_single } else { permit_legacy });
        let legacy = if next == LiveMode::LegacySingle { capture.single_physical_display.clone() } else { None };
        // A physical-only legacy witness deliberately carries no stable
        // session epoch. Recreate on each accepted boundary rather than
        // identifying a new session by equal display geometry.
        let restart_legacy = next == LiveMode::LegacySingle || self.legacy != legacy || self.mode != next;
        self.mode = next;
        self.legacy = legacy;
        let previous = std::mem::take(&mut self.candidates);
        self.latest = Some(capture.clone());
        self.refused = result.refusals.len();
        if !matches!(next, LiveMode::VerifiedSingle | LiveMode::VerifiedMultiple) {
            return restart_legacy;
        }
        for (key, instance) in self.planner.instances() {
            if !instance.spec.active {
                continue;
            }
            // Preserve the actual observed raw spelling for existing per-Space
            // assignments. Verified key normalization is for identity only.
            let raw = capture
                .displays
                .iter()
                .find(|display| plan::DisplayKey::parse(&display.physical_uuid).as_ref() == Some(&key.display))
                .and_then(|display| display.topology.as_ref())
                .and_then(|topology| {
                    topology.spaces.iter().find(|space| space.space_number == instance.spec.observed_space_number)
                })
                .and_then(|space| space.raw_uuid.clone());
            let Some(raw_space) = raw else {
                admit_scope(None, &mut self.refused);
                continue;
            };
            let primary = result.primary.as_ref() == Some(&key.display);
            let binding = binding_for(previous.get(key), instance, &raw_space, primary);
            let candidate = Candidate { instance: instance.clone(), raw_space, primary, binding };
            if admit_scope(Some(&candidate), &mut self.refused) {
                self.candidates.insert(key.clone(), candidate);
            }
        }
        self.demand.retain(|key, _| {
            self.candidates.get(key).zip(previous.get(key)).is_some_and(|(next, old)| next.binding == old.binding)
        });
        restart_legacy
    }

    /// A legacy witness is never continuity across events. During one
    /// bounded public-only install, repeat the physical witness after decode
    /// and do not order anything if it differs or positive authority changes.
    pub fn revalidate_legacy_install(&mut self, mtm: MainThreadMarker, primary: &Display) -> bool {
        if !self.legacy() {
            return false;
        }
        let Some(capture) = self.read(mtm, true) else {
            self.invalidate();
            return false;
        };
        let identical = capture.epoch.is_none() && capture.single_physical_display == self.legacy;
        if identical {
            self.latest = Some(capture);
            true
        } else {
            self.accept(&capture, primary);
            false
        }
    }

    /// Events that break graphical/session continuity retire typed bindings
    /// immediately. No native capture here. The observer advances its epoch
    /// on the next verified observation; the planner refuses old callbacks.
    pub fn invalidate(&mut self) -> bool {
        let _ = self.planner.reconcile(None, &[]);
        self.latest = None;
        self.legacy = None;
        self.mode = LiveMode::Unverified;
        self.candidates.clear();
        self.retired.clear();
        self.demand.clear();
        self.refused = 0;
        true
    }

    /// Bound reusable image/GIF decode scale to the largest accepted active
    /// viewport, with an explicit initial cap. Image/GIF data are shared once
    /// per media ID, independent of how many surfaces display that item.
    pub fn decode_px(&self) -> u32 {
        self.candidates
            .values()
            .map(|candidate| {
                let geometry = candidate.instance.spec.geometry;
                let side = geometry.width.max(geometry.height) * geometry.scale;
                display_px(side)
            })
            .max()
            .unwrap_or(0)
    }
}

/// Reuses the same observer and process-local epoch/revision. A cached
/// snapshot is never a native setter or durable lease release authorization.
/// Every actual ordinary operation must get an identical fresh complete
/// observation; one-screen legacy witness alone never builds a gate.
#[derive(Clone)]
pub(super) struct NativeGate {
    shared: Rc<SharedDisplayInventory>,
    expected: Capture,
}

impl NativeGate {
    fn valid_single_inventory(&self) -> Option<(&SinglePhysicalDisplay, &plan::DisplayObservation)> {
        self.expected.epoch?;
        let single = self.expected.single_physical_display.as_ref()?;
        if self.expected.displays.len() != 1 {
            return None;
        }
        let display = &self.expected.displays[0];
        if !display.primary
            || display.mirrored
            || display.geometry != single.geometry
            || !self.physical_matches(display.display_number, &display.physical_uuid)
        {
            return None;
        }
        let planned = plan::plan(&self.expected.displays).ok()?;
        if !planned.refusals.is_empty() || planned.primary.as_ref() != Some(&single.display) {
            return None;
        }
        let topology = display.topology.as_ref()?;
        // Planner checks unique positive IDs/verified canonical identities;
        // also require exact *raw* current/list spelling before old APIs.
        let current = topology.spaces.iter().find(|row| row.space_number == topology.current.space_number)?;
        if current.raw_uuid != topology.current.raw_uuid {
            return None;
        }
        Some((single, display))
    }

    pub fn target(&self, target: &super::desktop::Target, mode: super::desktop::Mode) -> bool {
        let Some((single, display)) = self.valid_single_inventory() else {
            return false;
        };
        if single.display_number != target.display_id || plan::VerifiedSpaceKey::parse(&target.space).is_none() {
            return false;
        }
        let Some(topology) = display.topology.as_ref() else {
            return false;
        };
        topology.spaces.iter().any(|space| {
            space.kind == plan::SpaceKind::User
                && space.raw_uuid.as_deref() == Some(target.space.as_str())
                && space.space_number > 0
                && (mode == super::desktop::Mode::PerSpace
                    || (topology.current.space_number == space.space_number
                        && topology.current.raw_uuid == space.raw_uuid))
        })
    }

    pub fn physical_matches(&self, id: u32, raw_uuid: &str) -> bool {
        self.expected.single_physical_display.as_ref().is_some_and(|single| {
            single.display_number == id && plan::DisplayKey::parse(raw_uuid).as_ref() == Some(&single.display)
        })
    }

    /// Complete actual verified ordinary User Space set, never a lossy CGS
    /// parser subset. Every row must have a literal nonempty UUID, or return
    /// None and retain all legacy artwork debt. `Mode::Screen` limits to the
    /// actual current row and never licenses a wildcard.
    pub fn exact_targets(&self, mode: super::desktop::Mode) -> Option<Vec<super::desktop::Target>> {
        let (single, display) = self.valid_single_inventory()?;
        let topology = display.topology.as_ref()?;
        let mut ids = BTreeSet::new();
        let mut rows = Vec::new();
        for row in topology.spaces.iter().filter(|row| row.kind == plan::SpaceKind::User) {
            let raw = row.raw_uuid.as_ref()?;
            let verified = plan::VerifiedSpaceKey::parse(raw)?;
            if row.space_number == 0 || !ids.insert(verified) {
                return None;
            }
            let target = super::desktop::Target { display_id: single.display_number, space: raw.clone() };
            // Full topology was validated above; no repeated plan allocation
            // per row. Every raw User row must itself be verified, even if a
            // Screen-mode setter can address only the actual current one.
            if mode == super::desktop::Mode::PerSpace
                || (topology.current.space_number == row.space_number && topology.current.raw_uuid == row.raw_uuid)
            {
                rows.push(target);
            }
        }
        (!rows.is_empty()).then_some(rows)
    }

    /// A legacy native recovery may load its saved `PerSpace` mode even if
    /// current policy was Screen. Inspect every exact observed User row,
    /// including inactive destinations, rather than only live windows.
    fn destination_scopes(&self) -> Option<Vec<LiveScope>> {
        let single = self.expected.single_physical_display.as_ref()?;
        self.exact_targets(super::desktop::Mode::PerSpace)?
            .into_iter()
            .map(|target| {
                let space = plan::VerifiedSpaceKey::parse(&target.space)?;
                if target.display_id != single.display_number {
                    return None;
                }
                LiveScope::verified(single.display.as_str(), space.as_str(), &target.space, true)
            })
            .collect()
    }

    pub fn permits_ordinary_bindings(&self, library: &Library, policy: NativePolicy) -> bool {
        self.destination_scopes().is_some_and(|scopes| policy.permits_ordinary(library, scopes))
    }

    pub fn fresh(&self, mtm: MainThreadMarker) -> bool {
        self.shared.capture_current(mtm).as_ref() == Some(&self.expected)
            && self.shared.current().as_ref() == Some(&self.expected)
    }
}

// Four admitted active displays; retain at most one old and one new
// artwork node per display during reconciliation, even with no transitions.
// This is an upper bound on decoded pixel storage estimates, not AppKit,
// ImageIO internals, GPU allocation or process RSS. A GIF reserves half its
// share for its actual cache and half for a layer-held prior frame.
pub(super) const MULTI_ARTWORK_BUDGET: usize = 128 * 1024 * 1024;
pub(super) const MULTI_ARTWORK_SLOTS: usize = plan::MAX_DISPLAYS * 2;
pub(super) const MULTI_ITEM_BUDGET: usize = MULTI_ARTWORK_BUDGET / MULTI_ARTWORK_SLOTS;
pub(super) const MULTI_GIF_BUDGET: usize = MULTI_ITEM_BUDGET / 2;
const MAX_SHARED_SIDE: u32 = 1448;

pub(super) fn artwork_demand(
    rows: impl IntoIterator<Item = (crate::model::ItemId, f64)>,
) -> BTreeMap<crate::model::ItemId, u32> {
    let mut limits = BTreeMap::new();
    for (item, side) in rows {
        let side = display_px(side);
        if side > 0 {
            limits.entry(item).and_modify(|previous: &mut u32| *previous = (*previous).max(side)).or_insert(side);
        }
    }
    limits
}

pub(super) fn retained_pixel_bytes(row: usize, height: usize, budget: usize) -> Option<usize> {
    let bytes = row.checked_mul(height)?;
    (bytes > 0 && bytes <= budget).then_some(bytes)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn display_px(side: f64) -> u32 {
    if !side.is_finite() || side <= 0.0 {
        return 0;
    }
    side.ceil().min(f64::from(MAX_SHARED_SIDE)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_unverified_fallback_after_any_typed_authority_loss() {
        let mut continuity = Continuity::default();
        assert_eq!(continuity.mode(false, 0, true), LiveMode::LegacySingle);
        assert_eq!(continuity.mode(true, 2, false), LiveMode::VerifiedMultiple);
        for _ in 0..4 {
            assert_eq!(continuity.mode(false, 0, true), LiveMode::Unverified);
        }
        assert_eq!(continuity.mode(true, 1, true), LiveMode::VerifiedSingle);
        assert_eq!(continuity.mode(false, 0, true), LiveMode::Unverified);
        assert_eq!(continuity.mode(false, 0, false), LiveMode::Unverified);
        let mut single = Continuity::default();
        assert_eq!(single.mode(true, 1, true), LiveMode::VerifiedSingle);
        assert_eq!(single.mode(false, 0, true), LiveMode::Unverified);
        assert_eq!(single.mode(true, 1, true), LiveMode::VerifiedSingle);
    }

    #[test]
    fn primary_role_swap_retires_video_binding_even_when_topology_generation_is_unchanged() {
        let id = "00000000-0000-4000-8000-000000000001";
        let space = "00000000-0000-4000-8000-000000000002";
        let observed = plan::DisplayObservation {
            physical_uuid: id.into(),
            display_number: 1,
            primary: true,
            mirrored: false,
            geometry: plan::Geometry { x: 0., y: 0., width: 100., height: 100., scale: 1. },
            topology: Some(plan::TopologyObservation {
                current: plan::CurrentSpaceObservation {
                    raw_uuid: Some(space.into()),
                    space_number: 2,
                    kind: Some(plan::SpaceKind::User),
                },
                spaces: vec![plan::SpaceObservation {
                    raw_uuid: Some(space.into()),
                    space_number: 2,
                    kind: plan::SpaceKind::User,
                }],
            }),
        };
        let mut reconciler = plan::Reconciler::default();
        reconciler.reconcile(plan::ObservationEpoch::new(1), &[observed]);
        let instance = reconciler.instances().values().next().unwrap().clone();
        let old = Candidate {
            instance: instance.clone(),
            raw_space: space.into(),
            primary: true,
            binding: uuid::Uuid::new_v4(),
        };
        assert_eq!(binding_for(Some(&old), &instance, space, true), old.binding);
        let accepted = old.scope().expect("exact observed scope");
        assert_eq!(accepted.raw_space(), Some(space));
        let mut mismatched = old.clone();
        mismatched.raw_space = id.into();
        assert!(mismatched.scope().is_none(), "a mismatched raw UUID cannot become a global context");
        let mut live = MultiLive { mode: LiveMode::VerifiedSingle, ..MultiLive::default() };
        assert!(admit_scope(Some(&old), &mut live.refused));
        assert!(live.native_single());
        assert!(!admit_scope(Some(&mismatched), &mut live.refused));
        assert!(!admit_scope(None, &mut live.refused));
        assert_eq!(live.refused, 2);
        assert!(!live.native_single(), "incomplete scope projection may not authorize native requests");
        let secondary = Candidate {
            instance: instance.clone(),
            raw_space: space.into(),
            primary: false,
            binding: binding_for(Some(&old), &instance, space, false),
        };
        assert_ne!(old.key(), secondary.key());
        assert!(!secondary.accepts(ItemKind::Video));
        assert!(secondary.accepts(ItemKind::Image));
        assert_ne!(binding_for(Some(&secondary), &instance, space, true), old.binding);
    }

    #[test]
    fn interactive_and_video_materials_never_bind_secondary_layers() {
        for kind in [ItemKind::Image, ItemKind::Gif, ItemKind::Video, ItemKind::Scene, ItemKind::Web] {
            assert!(supports_material(true, kind));
            assert_eq!(supports_material(false, kind), matches!(kind, ItemKind::Image | ItemKind::Gif));
        }
    }

    #[test]
    fn aggregate_reserve_actual_stride_and_per_item_demand_are_bounded() {
        assert_eq!(MULTI_ARTWORK_SLOTS * MULTI_ITEM_BUDGET, MULTI_ARTWORK_BUDGET);
        assert_eq!(2 * MULTI_GIF_BUDGET, MULTI_ITEM_BUDGET);
        assert!(retained_pixel_bytes(usize::MAX, 2, MULTI_ITEM_BUDGET).is_none());
        assert!(retained_pixel_bytes(4096, 4097, MULTI_ITEM_BUDGET).is_none());
        assert_eq!(retained_pixel_bytes(4096, 4096, MULTI_ITEM_BUDGET), Some(MULTI_ITEM_BUDGET));
        let a = crate::model::ItemId::new_v4();
        let b = crate::model::ItemId::new_v4();
        let rows = artwork_demand([(a, 3000.0), (b, 640.0), (a, 1000.0), (a, f64::NAN)]);
        assert_eq!(rows[&a], MAX_SHARED_SIDE);
        assert_eq!(rows[&b], 640);
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn shared_decode_resolution_has_finite_bounded_policy() {
        assert_eq!(display_px(f64::NAN), 0);
        assert_eq!(display_px(f64::INFINITY), 0);
        assert_eq!(display_px(-1.0), 0);
        assert_eq!(display_px(720.1), 721);
        assert_eq!(display_px(1920.1), 1448);
        assert_eq!(display_px(100_000.0), MAX_SHARED_SIDE);
    }
}

#[cfg(test)]
#[path = "multi_live_stress.rs"]
mod multi_live_stress;
#[cfg(test)]
#[path = "multi_resource_stress.rs"]
mod multi_resource_stress;
