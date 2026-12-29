//! Checked direct logical assignment adapter. No native desktop setter.
use std::cell::Cell;
use std::io;

use proto::{DirectAssignmentTicket, ErrorCode, Response};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::direct_assignment_model::{self as model, DirectError};
use super::{App, ok, parse_item};
use crate::engine::source::Source;
use crate::model::{ItemId, ItemKind};
use crate::paths::Visibility;
use crate::platform::multi_display::Capture;

pub(crate) use super::direct_assignment_model::ScopedDestination;

/// Conservative revision rotates on all library save/mutation boundaries,
/// including failures. A new process has a different nonce and revision.
pub(super) struct DirectAssignmentState {
    nonce: Uuid,
    revision: Cell<Uuid>,
}

impl Default for DirectAssignmentState {
    fn default() -> Self {
        Self { nonce: Uuid::new_v4(), revision: Cell::new(Uuid::new_v4()) }
    }
}

impl DirectAssignmentState {
    pub(super) fn invalidate(&self) {
        self.revision.set(Uuid::new_v4());
    }

    fn revision(&self) -> String {
        self.revision.get().to_string()
    }

    fn token(&self, domain: &[u8], facts: &impl serde::Serialize) -> Option<String> {
        let bytes = serde_json::to_vec(facts).ok()?;
        let mut hasher = Sha256::new();
        hasher.update(self.nonce.as_bytes());
        hasher.update(domain);
        hasher.update(bytes);
        Some(format!("{:x}", hasher.finalize()))
    }

    fn observation(&self, capture: &Capture) -> Option<String> {
        if capture.refusal.is_some() {
            return None;
        }
        capture.epoch?;
        self.token(b"observation-v1", &capture.revision?)
    }
}

const CHANGED: &str = "Display or assignment changed. Open the selection and try again.";
const UNAVAILABLE: &str = "The direct assignment is unavailable. Choose a public image or GIF and try again.";

fn failure(error: DirectError) -> Response {
    let (code, message) = match error {
        DirectError::Changed => (ErrorCode::Invalid, CHANGED),
        DirectError::Unavailable => (ErrorCode::Invalid, UNAVAILABLE),
        DirectError::Capacity => (ErrorCode::Busy, "Saved display assignment capacity reached."),
        DirectError::Confirmation => (ErrorCode::Invalid, "Replace All requires explicit confirmation."),
    };
    Response::err(code, message)
}

fn may_pause_typed_gif(gif: bool, static_gif: bool, attached: bool) -> bool {
    gif && !static_gif && attached
}

impl App {
    fn direct_assignment_guard(&self) -> Option<Response> {
        self.staging_forbidden().or_else(|| self.media_mutation_guard()).or_else(|| {
            (self.stopped || self.persistence_status().library_dirty)
                .then(|| Response::err(ErrorCode::Busy, super::persistence::UNSAVED))
        })
    }

    fn destinations_at(&self, capture: Option<&Capture>) -> Vec<ScopedDestination> {
        let observation = capture.and_then(|capture| self.direct_assignment.observation(capture));
        model::destinations(
            &self.library,
            capture.map_or(&[], |capture| capture.displays.as_slice()),
            observation.as_deref(),
            &self.direct_assignment.revision(),
            self.unlocked,
        )
    }

    /// Cached projection only; no native query or per-tile source stat.
    pub(crate) fn direct_assignment_destinations(&self) -> Vec<ScopedDestination> {
        if self.is_staging() || self.stopped || self.mutation_busy() || self.persistence_status().library_dirty {
            return Vec::new();
        }
        self.destinations_at(self.display_inventory().as_ref())
    }

    fn direct_source(&self, id: ItemId) -> Option<(Source, String)> {
        if !model::eligible_item(&self.library, id) {
            return None;
        }
        let item = self.library.items.iter().find(|item| item.id == id)?;
        if item.is_external() {
            // Explicit capture checks outside/protected-root policy before a
            // renderer opens an external source, not a cheap availability bit.
            let observed = crate::import::validate_reference(&self.paths, item).ok()?;
            if Some(&observed.fingerprint) != item.source_fingerprint() {
                return None;
            }
        }
        let source = Source::capture(&self.paths, item, Visibility::Public)?;
        let token = self.direct_assignment.token(
            b"source-v1",
            &(
                self.direct_assignment.revision.get(),
                id,
                item.media_revision,
                item.kind,
                source.path_str()?,
                source.external,
                source.fingerprint,
            ),
        )?;
        Some((source, token))
    }

    /// Capture one exact guarded source on explicit menu/gesture opening.
    /// Never expose a raw path, inode or private item through the ticket.
    pub(crate) fn direct_source_ticket(&self, id: ItemId) -> Option<String> {
        if self.direct_assignment_guard().is_some() {
            return None;
        }
        self.direct_source(id).map(|(_, token)| token)
    }

    pub(super) fn direct_assignment_targets_wire(&self, item: Option<&str>) -> Response {
        if let Some(error) = self.direct_assignment_guard() {
            return error;
        }
        let id = match item.map(parse_item).transpose() {
            Ok(id) => id,
            Err(error) => return error,
        };
        let source_revision = id.and_then(|id| self.direct_source_ticket(id));
        ok(&serde_json::json!({"destinations":self.direct_assignment_destinations(),"source-revision":source_revision}))
    }

    /// The public playback projection is aggregate-redacted even if only
    /// a secondary origin or a retained older surface is protected.
    pub(crate) fn primary_playback_protected(&self) -> bool {
        self.playback_redacted()
    }

    pub(crate) fn primary_direct_assignment(&self) -> bool {
        !self.primary_playback_protected()
            && self.engine.primary_live_scope().is_some_and(|scope| scope.uses_typed_binding(&self.library))
    }

    /// Global Pause/Resume is independent of playlist stepping. New typed
    /// controls require a qualified actually attached animated GIF. A valid
    /// paused GIF retains its attached ready layer even after cache release;
    /// a paused bit alone never grants a Resume for an absent/failed node.
    /// No source stat, native observation or inferred fallback target.
    pub(crate) fn primary_typed_pause_allowed(&self) -> bool {
        if self.mutation_busy() || !self.primary_direct_assignment() {
            return false;
        }
        let Some(id) = self.primary_visible_item() else { return false };
        let gif = self.library.items.iter().any(|item| item.id == id && item.kind == ItemKind::Gif);
        may_pause_typed_gif(gif, self.engine.is_static_gif(id), self.engine.primary_live_attached(id))
    }

    /// Actual user preference, distinct from automatic power/rule pausing.
    pub(crate) fn paused_by_user(&self) -> bool {
        self.paused
    }

    pub(crate) fn apply_scoped_checked(
        &mut self,
        id: Option<ItemId>,
        ticket: &DirectAssignmentTicket,
        source_revision: Option<&str>,
        replace_all_confirmed: bool,
    ) -> Response {
        if let Some(error) = self.direct_assignment_guard() {
            return error;
        }
        if !ticket.valid_shape() {
            return failure(DirectError::Changed);
        }
        // Match the exact previously displayed process token before sampling
        // current authority; never rebind to a different display/Space.
        let before = self.display_inventory();
        let target = match model::admit_ticket(ticket, &self.destinations_at(before.as_ref())) {
            Ok(target) => target,
            Err(error) => return failure(error),
        };
        let next = match model::candidate(&self.library, &target, id, self.unlocked, replace_all_confirmed) {
            Ok(next) => next,
            Err(error) => return failure(error),
        };
        let source = match (id, source_revision) {
            (Some(id), Some(expected)) if proto::direct_digest(expected) => {
                let Some((source, _)) = self.direct_source(id).filter(|(_, token)| token.as_str() == expected) else {
                    return failure(DirectError::Changed);
                };
                Some(source)
            }
            (None, None) => None,
            _ => return failure(DirectError::Changed),
        };
        // Reobserve after candidate construction and source capture, as close
        // to the durable logical mutation as possible. No ordinal rebind.
        let capture = if ticket.observation.is_some() {
            let after = self.display_inventory.capture_current(self.mtm);
            if before != after || after.is_none() {
                self.engine.invalidate_live_authority();
                self.refresh_power();
                self.publish_status();
                self.publish_live_projection();
                return failure(DirectError::Changed);
            }
            after
        } else {
            None
        };
        if ticket.assignment_revision != self.direct_assignment.revision() {
            return failure(DirectError::Changed);
        }
        // Historic system state is retained; no native setter is enabled by
        // applying or clearing a typed binding, including Replace All.
        self.engine.clear_static_baseline_plan();
        self.engine.suspend_native_for_typed_mutation();
        let inventory = &self.display_inventory;
        match self.commit_candidate_checked(&next, || {
            if capture.as_ref().is_some_and(|expected| !inventory.matches_current(expected))
                || source.as_ref().is_some_and(|source| !source.current())
            {
                return Err(io::Error::other(CHANGED));
            }
            Ok(())
        }) {
            Ok(()) => self.library = next,
            Err(error) => {
                // The old logical manifest remains current on a known
                // pre-rename refusal. Retain its live surfaces only if the
                // same typed observation is still valid. Never restore the
                // old consent or re-enable a suspended native setter here.
                if capture.as_ref().is_some_and(|expected| !self.display_inventory.matches_current(expected)) {
                    self.engine.invalidate_live_authority();
                    self.refresh_power();
                    self.publish_status();
                    self.publish_live_projection();
                }
                self.sync_menu();
                let message = if error.replaced || self.persistence.recovery_required() {
                    super::persistence::RECOVERY_REQUIRED
                } else {
                    "Cannot save the updated library."
                };
                return Response::err(ErrorCode::Internal, message);
            }
        }
        let playback = self.playback();
        self.engine.reapply_typed(&self.library, &playback);
        self.restart_rotation_after_direct_assignment(&ticket.target);
        self.refresh_active_references();
        self.refresh_power();
        self.publish_status();
        self.publish_live_projection();
        self.sync_menu();
        crate::ui::changed();
        // Saved logical intent, never a claim of attachment or native effect.
        ok(&serde_json::json!({"assigned":true,"native-system-wallpaper":false,"target": &ticket.target}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_pause_policy_requires_animated_gif_and_actual_attachment() {
        for bits in 0_u8..8 {
            let gif = bits & 1 != 0;
            let still = bits & 2 != 0;
            let attached = bits & 4 != 0;
            assert_eq!(may_pause_typed_gif(gif, still, attached), bits == 5);
        }
    }

    #[test]
    fn direct_tokens_are_process_bound_and_assignment_revision_never_reuses_old_state() {
        let first = DirectAssignmentState::default();
        let second = DirectAssignmentState::default();
        let revision = first.revision();
        let before = first.token(b"source-v1", &(first.revision.get(), 7_u64)).unwrap();
        assert_eq!(first.token(b"source-v1", &(first.revision.get(), 7_u64)), Some(before.clone()));
        assert_ne!(first.token(b"observation-v1", &(first.revision.get(), 7_u64)), Some(before.clone()));
        assert_ne!(second.token(b"source-v1", &(first.revision.get(), 7_u64)), Some(before.clone()));
        first.invalidate();
        assert_ne!(revision, first.revision());
        assert_ne!(first.token(b"source-v1", &(first.revision.get(), 7_u64)), Some(before));
    }
}
