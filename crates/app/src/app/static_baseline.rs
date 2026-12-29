//! Explicit one-shot native default-Screen route. Ordinary Apply, Lock,
//! playlists, timers and the persisted preference never invoke its setter.
use proto::{ErrorCode, Request, Response};
use serde_json::json;
use uuid::Uuid;

use super::{App, ok};
use crate::engine::StaticBaselineStatus;
use crate::model::{ItemId, ItemKind, Library};

pub(super) const ACTIVE_LEASE: &str =
    "Restore the original screen before changing affected wallpaper media or disabling this option.";
const ENABLE: &str = "Enable the default-screen static option in Settings first.";
const QUIET: &str = "A clean, unassigned, awake single-screen session is required for the static system wallpaper.";
const ITEM: &str = "Choose an available public managed still image.";
const CONSENT: &str = "Review the current static baseline and explicitly confirm the change.";
const PLAN: &str = "The current static screen baseline could not be verified. No change was applied.";
const PROOF: &str = "The static screen proof expired or changed. Review it again.";
const CHANGE: &str = "The static screen change could not be verified. Check its status before trying again.";
const RESTORE: &str = "The original screen could not be verified or restored. The lease has been retained.";

pub(super) fn target_allowed(library: &Library, id: ItemId) -> bool {
    library.items.iter().find(|item| item.id == id).is_some_and(|item| {
        item.kind == ItemKind::Image && !item.is_external() && item.is_playable() && !library.is_private(item)
    })
}

pub(super) fn quiet_placement(library: &Library) -> bool {
    let empty = |a: &crate::model::Assignment| a.item.is_none() && a.playlist.is_none();
    let p = &library.placement;
    // Lock and its legacy shortcut history are local preview metadata.
    // Actual old native takeover debt is independently checked by Engine.
    empty(&p.default)
        && p.spaces.values().all(empty)
        && p.display_targets.assignments().all(empty)
        && p.shortcut_back.is_none()
}

#[derive(Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent explicit policy prerequisites")]
pub(super) struct PlanFacts {
    pub enabled: bool,
    pub native: bool,
    pub awake_single: bool,
    pub clean_idle: bool,
    pub quiet: bool,
    pub lease_free: bool,
}

pub(super) fn plan_allowed(facts: PlanFacts) -> bool {
    facts.enabled && facts.native && facts.awake_single && facts.clean_idle && facts.quiet && facts.lease_free
}

impl App {
    pub(crate) fn static_baseline_status(&self) -> StaticBaselineStatus {
        self.engine.static_baseline_status()
    }

    pub(crate) fn static_baseline_revision(&self) -> Option<Uuid> {
        self.engine.static_baseline_revision()
    }

    fn static_baseline_native(&self) -> bool {
        !cfg!(any(test, feature = "test-support"))
            && !crate::update_identity::production_overrides()
            && !self.is_staging()
            && !self.update_recovery_held()
            && !self.stopped
    }

    fn static_baseline_awake_single(&self) -> bool {
        self.displays == 1 && !self.display_asleep && !self.screen_locked && !self.screensaver
    }

    fn static_baseline_facts(&self, clean_idle: bool) -> PlanFacts {
        PlanFacts {
            enabled: self.settings.default_screen_static_opt_in,
            native: self.static_baseline_native(),
            awake_single: self.static_baseline_awake_single(),
            clean_idle,
            quiet: quiet_placement(&self.library)
                && !self.settings.auto_rotate
                && !self.engine.any_playing()
                && self.previewing.is_none(),
            lease_free: !self.engine.static_baseline_held(),
        }
    }

    /// Cheap UI admission only. Plan and Apply repeat all checks with real
    /// owner, storage, current native baseline, media and token evidence.
    pub(crate) fn static_baseline_target_allowed(&self, id: ItemId) -> bool {
        let status = self.persistence_status();
        let cheap_clean = !self.mutation_busy()
            && !status.library_dirty
            && !status.settings_dirty
            && !status.recovery_required
            && self.save_timer.is_none();
        plan_allowed(self.static_baseline_facts(cheap_clean)) && target_allowed(&self.library, id)
    }

    fn static_baseline_preflight(&self, id: ItemId) -> Result<(), Response> {
        if !self.settings.default_screen_static_opt_in {
            return Err(Response::err(ErrorCode::Invalid, ENABLE));
        }
        if self.engine.static_baseline_held() {
            return Err(Response::err(ErrorCode::Busy, ACTIVE_LEASE));
        }
        if !target_allowed(&self.library, id) {
            return Err(Response::err(ErrorCode::Invalid, ITEM));
        }
        if !plan_allowed(self.static_baseline_facts(self.clean_idle_for_static_baseline()))
            || crate::paths::verify_production_control_root(self.paths.control_dir()).is_err()
            || !self.source_path_available(id)
        {
            return Err(Response::err(ErrorCode::Busy, QUIET));
        }
        Ok(())
    }

    pub(super) fn static_baseline_wire_status(&self) -> Response {
        let status = self.static_baseline_status();
        ok(&json!({"enabled": self.settings.default_screen_static_opt_in, "phase":status.phase,"reason":status.reason}))
    }

    pub(super) fn static_baseline_plan(&mut self, item: &str) -> Response {
        // Replace, rather than keep multiple live user consent capabilities.
        self.engine.clear_static_baseline_plan();
        let Ok(id) = Uuid::parse_str(item) else { return Response::err(ErrorCode::Invalid, ITEM) };
        if let Err(error) = self.static_baseline_preflight(id) {
            return error;
        }
        let Some(entry) = self.library.items.iter().find(|item| item.id == id) else {
            return Response::err(ErrorCode::Invalid, ITEM);
        };
        match self.engine.static_baseline_plan(entry, &self.paths) {
            Ok(proof) => {
                crate::ui::changed();
                ok(&json!({"proof":proof.to_string()}))
            }
            Err(_) => Response::err(ErrorCode::Invalid, PLAN),
        }
    }

    pub(super) fn static_baseline_apply(&mut self, item: &str, proof: &str, consent: bool) -> Response {
        // No stale token survives a refused attempt, not even malformed IDs
        // or a missing user confirmation. Engine consumes the exact plan on
        // every invocation and revalidates source/session before its setter.
        let checked = (|| {
            if !consent {
                return Err(Response::err(ErrorCode::ConsentRequired, CONSENT));
            }
            let id = Uuid::parse_str(item).map_err(|_| Response::err(ErrorCode::Invalid, ITEM))?;
            let token = Uuid::parse_str(proof)
                .ok()
                .filter(|id| id.to_string() == proof)
                .ok_or_else(|| Response::err(ErrorCode::Invalid, PROOF))?;
            self.static_baseline_preflight(id)?;
            let entry = self
                .library
                .items
                .iter()
                .find(|item| item.id == id)
                .ok_or_else(|| Response::err(ErrorCode::Invalid, ITEM))?;
            self.engine
                .static_baseline_apply(entry, token, &self.paths)
                .map_err(|_| Response::err(ErrorCode::Internal, CHANGE))
        })();
        self.engine.clear_static_baseline_plan();
        crate::ui::changed();
        checked.map_or_else(|error| error, |()| self.static_baseline_wire_status())
    }

    pub(super) fn static_baseline_restore(&mut self, consent: bool) -> Response {
        self.engine.clear_static_baseline_plan();
        if !consent {
            return Response::err(ErrorCode::ConsentRequired, CONSENT);
        }
        if !self.engine.static_baseline_held() {
            return Response::err(ErrorCode::Invalid, "There is no static screen lease to restore.");
        }
        if !self.static_baseline_native()
            || !self.static_baseline_awake_single()
            || self.mutation_busy()
            || !self.verify_persistence_owner()
            || crate::paths::verify_production_control_root(self.paths.control_dir()).is_err()
        {
            return Response::err(ErrorCode::Busy, QUIET);
        }
        // Restoration is explicit even if the preference is false; a
        // retained lease from an interrupted operation must be recoverable.
        let result = self.engine.static_baseline_restore();
        crate::ui::changed();
        result.map_or_else(|_| Response::err(ErrorCode::Internal, RESTORE), |()| self.static_baseline_wire_status())
    }

    pub(super) fn invalidate_static_baseline_request(&mut self, request: &Request) {
        // A planned confirmation is tied to one snapshot and cannot survive
        // another mutation or independently begun media job. Ordinary reads
        // and the exact Apply itself do not discard it.
        if !matches!(request, Request::StaticBaselinePlan { .. } | Request::StaticBaselineApply { .. })
            && !super::update_control::request_allowed(request)
        {
            self.engine.clear_static_baseline_plan();
        }
        if matches!(request, Request::StaticBaselineApply { .. }) && self.mutation_busy() {
            self.engine.clear_static_baseline_plan();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_baseline_requires_all_readiness_facts_and_raw_quiet_placement() {
        use crate::model::{
            Assignment,
            scoped_assignment::{DisplayKey, ScopedTarget},
        };
        let good = PlanFacts {
            enabled: true,
            native: true,
            awake_single: true,
            clean_idle: true,
            quiet: true,
            lease_free: true,
        };
        assert!(plan_allowed(good));
        for facts in [
            PlanFacts { enabled: false, ..good },
            PlanFacts { native: false, ..good },
            PlanFacts { awake_single: false, ..good },
            PlanFacts { clean_idle: false, ..good },
            PlanFacts { quiet: false, ..good },
            PlanFacts { lease_free: false, ..good },
        ] {
            assert!(!plan_allowed(facts));
        }
        let mut library = Library::default();
        assert!(quiet_placement(&library));
        library.placement.default.playlist = Some(Uuid::new_v4());
        assert!(!quiet_placement(&library));
        library.placement.default.playlist = None;
        library
            .placement
            .spaces
            .insert("fixture".into(), crate::model::Assignment { item: Some(Uuid::new_v4()), ..Default::default() });
        assert!(!quiet_placement(&library));
        library.placement.spaces.clear();
        library.placement.shortcut_lock_back = Some(crate::model::LockAssignment { item: Uuid::new_v4(), time: 0.0 });
        library.placement.lock = library.placement.shortcut_lock_back;
        assert!(quiet_placement(&library));
        library.placement.shortcut_back = Some(Uuid::new_v4());
        assert!(!quiet_placement(&library));
        library.placement.shortcut_back = None;
        // Safe fallback history and local Lock preview are not active desktop assignments.
        library.placement.safe_default = Some(Uuid::new_v4());
        assert!(quiet_placement(&library));
        let target = ScopedTarget::Display(DisplayKey::parse(&Uuid::from_u128(1).to_string()).unwrap());
        let desired = Uuid::new_v4();
        library
            .placement
            .display_targets
            .set_assignment(&target, Assignment { item: Some(desired), ..Default::default() })
            .unwrap();
        library.placement.display_targets.remember_public(&target, desired, true);
        assert!(!quiet_placement(&library));
        library.placement.display_targets.inherit(&target);
        assert!(quiet_placement(&library), "typed safe history alone is not a desktop assignment");
        library
            .placement
            .display_targets
            .set_assignment(&target, Assignment { playlist: Some(Uuid::new_v4()), ..Default::default() })
            .unwrap();
        assert!(!quiet_placement(&library), "explicitly empty typed playlist is a desired binding");
    }
}

#[cfg(test)]
#[path = "static_baseline_stress.rs"]
mod static_baseline_stress;

#[cfg(test)]
#[path = "static_lock_local_stress.rs"]
mod static_lock_local_stress;
