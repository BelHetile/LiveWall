//! Pure bounded logical destination and assignment candidate admission.
//! No native query, filesystem access, renderer mutation or durable commit.
use proto::{DirectAssignmentTarget, DirectAssignmentTicket};
use serde::Serialize;

use crate::model::scoped_assignment::{DisplayKey, ScopedTarget, VerifiedSpaceKey};
use crate::model::{Assignment, ItemId, ItemKind, Library};
use crate::platform::multi_display_planner as planner;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) struct ScopedDestination {
    pub ticket: DirectAssignmentTicket,
    pub display_number: Option<usize>,
    pub space_number: Option<usize>,
    pub primary: bool,
    pub active: bool,
    pub has_override: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LogicalTarget {
    GlobalDefault,
    Typed(ScopedTarget),
    ReplaceAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DirectError {
    Changed,
    Unavailable,
    Capacity,
    Confirmation,
}

fn bound(assignment: &Assignment) -> bool {
    assignment.item.is_some() || assignment.playlist.is_some()
}

fn protected(library: &Library, assignment: &Assignment) -> bool {
    assignment.item.is_some_and(|id| library.is_private_id(id))
        || assignment.playlist.is_some_and(|id| library.playlist_private(id))
}

fn visible_bound(library: &Library, assignment: Option<&Assignment>, unlocked: bool) -> bool {
    assignment.is_some_and(|value| bound(value) && (unlocked || !protected(library, value)))
}

pub(super) fn logical_target(target: &DirectAssignmentTarget) -> Option<LogicalTarget> {
    let display = |raw: &str| DisplayKey::parse(raw).filter(|key| key.as_str() == raw);
    let space = |raw: &str| VerifiedSpaceKey::parse(raw).filter(|key| key.as_str() == raw);
    Some(match target {
        DirectAssignmentTarget::GlobalDefault => LogicalTarget::GlobalDefault,
        DirectAssignmentTarget::Display { display: raw } => LogicalTarget::Typed(ScopedTarget::Display(display(raw)?)),
        DirectAssignmentTarget::DisplaySpace { display: raw, space: raw_space } => {
            LogicalTarget::Typed(ScopedTarget::Space { display: display(raw)?, space: space(raw_space)? })
        }
        DirectAssignmentTarget::ReplaceAll => LogicalTarget::ReplaceAll,
    })
}

/// The observation string is process-bound by App to the exact accepted
/// Capture revision. The planner independently admits only real canonical
/// physical/Space identities; ordinals are labels and never authority.
pub(super) fn destinations(
    library: &Library,
    observations: &[planner::DisplayObservation],
    observation: Option<&str>,
    assignment_revision: &str,
    unlocked: bool,
) -> Vec<ScopedDestination> {
    let row = |target, observation: Option<&str>, display_number, space_number, primary, active, has_override| {
        ScopedDestination {
            ticket: DirectAssignmentTicket {
                target,
                observation: observation.map(str::to_owned),
                assignment_revision: assignment_revision.to_owned(),
            },
            display_number,
            space_number,
            primary,
            active,
            has_override,
        }
    };
    let mut result = vec![row(
        DirectAssignmentTarget::GlobalDefault,
        None,
        None,
        None,
        false,
        false,
        visible_bound(library, Some(&library.placement.default), unlocked),
    )];
    if let Some(token) = observation.filter(|token| proto::direct_digest(token))
        && let Ok(plan) = planner::plan(observations)
        && plan.refusals.is_empty()
    {
        let mut displays: Vec<_> = observations.iter().collect();
        displays.sort_by_key(|display| !display.primary);
        for (display_index, observed) in displays.into_iter().enumerate() {
            let Some(display) = planner::DisplayKey::parse(&observed.physical_uuid) else { continue };
            let Some(topology) = observed.topology.as_ref() else { continue };
            let mut spaces = Vec::new();
            for raw in &topology.spaces {
                let Some(space) = raw.raw_uuid.as_deref().and_then(planner::VerifiedSpaceKey::parse) else { continue };
                let key =
                    planner::SurfaceKey { display: display.clone(), space: planner::SpaceKey::Verified(space.clone()) };
                let Some(spec) = plan.surfaces.get(&key) else { continue };
                spaces.push((space, spec.active));
            }
            // Runtime-default-only displays cannot create durable typed rows.
            if spaces.is_empty() {
                continue;
            }
            let display_target = DirectAssignmentTarget::Display { display: display.as_str().to_owned() };
            let Some(LogicalTarget::Typed(model_target)) = logical_target(&display_target) else { continue };
            let ordinal = display_index + 1;
            result.push(row(
                display_target,
                Some(token),
                Some(ordinal),
                None,
                observed.primary,
                spaces.iter().any(|(_, active)| *active),
                visible_bound(library, library.placement.display_targets.assignment(&model_target), unlocked),
            ));
            for (space_index, (space, active)) in spaces.into_iter().enumerate() {
                let target = DirectAssignmentTarget::DisplaySpace {
                    display: display.as_str().to_owned(),
                    space: space.as_str().to_owned(),
                };
                let Some(LogicalTarget::Typed(model_target)) = logical_target(&target) else { continue };
                result.push(row(
                    target,
                    Some(token),
                    Some(ordinal),
                    Some(space_index + 1),
                    observed.primary,
                    active,
                    visible_bound(library, library.placement.display_targets.assignment(&model_target), unlocked),
                ));
            }
        }
    }
    // Replace All includes dormant saved scopes, requires separate consent,
    // and does not expose a count or existence of inaccessible bindings.
    result.push(row(DirectAssignmentTarget::ReplaceAll, None, None, None, false, false, false));
    result
}

pub(super) fn admit_ticket(
    ticket: &DirectAssignmentTicket,
    current: &[ScopedDestination],
) -> Result<LogicalTarget, DirectError> {
    if !ticket.valid_shape() || !current.iter().any(|row| row.ticket == *ticket) {
        return Err(DirectError::Changed);
    }
    logical_target(&ticket.target).ok_or(DirectError::Changed)
}

pub(super) fn eligible_item(library: &Library, id: ItemId) -> bool {
    library.items.iter().find(|item| item.id == id).is_some_and(|item| {
        matches!(item.kind, ItemKind::Image | ItemKind::Gif) && item.is_playable() && !library.is_private(item)
    })
}

/// The caller checks exact source revision separately. No partial candidate
/// is committed on capacity, privacy, missing source or stale consent.
pub(super) fn candidate(
    library: &Library,
    target: &LogicalTarget,
    item: Option<ItemId>,
    unlocked: bool,
    replace_all_confirmed: bool,
) -> Result<Library, DirectError> {
    if replace_all_confirmed != matches!(target, LogicalTarget::ReplaceAll) {
        return Err(DirectError::Confirmation);
    }
    if item.is_some_and(|id| !eligible_item(library, id)) {
        return Err(DirectError::Unavailable);
    }
    let affected_protected = match target {
        LogicalTarget::GlobalDefault => protected(library, &library.placement.default),
        LogicalTarget::Typed(target) => {
            library.placement.display_targets.assignment(target).is_some_and(|value| protected(library, value))
        }
        LogicalTarget::ReplaceAll => {
            protected(library, &library.placement.default)
                || library
                    .placement
                    .spaces
                    .values()
                    .chain(library.placement.display_targets.assignments())
                    .any(|value| protected(library, value))
        }
    };
    if !unlocked && affected_protected {
        return Err(DirectError::Unavailable);
    }
    let mut next = library.clone();
    match (target, item) {
        (LogicalTarget::GlobalDefault | LogicalTarget::ReplaceAll, Some(id)) => {
            next.placement.default.item = Some(id);
            next.placement.default.playlist = None;
            next.placement.shortcut_back = None;
            next.remember(None, Some(id));
            if matches!(target, LogicalTarget::ReplaceAll) {
                for assignment in next.placement.spaces.values_mut() {
                    assignment.item = None;
                    assignment.playlist = None;
                }
                next.placement.display_targets.clear_bindings();
            }
        }
        (LogicalTarget::Typed(target), Some(id)) => {
            let mut assignment = next.placement.display_targets.assignment(target).cloned().unwrap_or_default();
            assignment.item = Some(id);
            assignment.playlist = None;
            next.placement.display_targets.set_assignment(target, assignment).map_err(|_| DirectError::Capacity)?;
            next.placement.display_targets.remember_public(target, id, true);
        }
        (LogicalTarget::Typed(target), None) => next.placement.display_targets.inherit(target),
        _ => return Err(DirectError::Unavailable),
    }
    Ok(next)
}

#[cfg(test)]
#[path = "direct_assignment_stress.rs"]
mod direct_assignment_stress;
