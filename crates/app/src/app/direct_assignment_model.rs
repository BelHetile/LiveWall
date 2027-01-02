//! Where a wallpaper can be put and what the library looks like afterwards. Changes nothing itself.
use proto::{ApplyTarget, DirectAssignmentTarget, DirectAssignmentTicket};
use serde::Serialize;

use crate::model::scoped_assignment::{DisplayKey, ScopedTarget, VerifiedSpaceKey};
use crate::model::{Assignment, ItemId, ItemKind, Library};
use crate::platform::multi_display::DisplayObservation;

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

/// Everything a wallpaper can be chosen for: all desktops, every display and every desktop of it, the primary display
/// first. The observation stands for the reading the numbers come from.
pub(super) fn destinations(
    library: &Library,
    displays: &[DisplayObservation],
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
    if let Some(token) = observation.filter(|token| proto::direct_digest(token)) {
        let saved = |target: &ScopedTarget| {
            visible_bound(library, library.placement.display_targets.assignment(target), unlocked)
        };
        let mut displays: Vec<_> = displays.iter().collect();
        displays.sort_by_key(|display| !display.primary);
        for (display, number) in displays.into_iter().zip(1..) {
            let key = &display.physical_uuid;
            result.push(row(
                DirectAssignmentTarget::Display { display: key.as_str().to_owned() },
                Some(token),
                Some(number),
                None,
                display.primary,
                true,
                saved(&ScopedTarget::Display(key.clone())),
            ));
            for (desktop, desktop_number) in display.desktops().zip(1..) {
                // The first desktop has no name to save a wallpaper under. It shows the one of its display.
                let Some(space) = VerifiedSpaceKey::parse(&desktop.raw_uuid) else { continue };
                result.push(row(
                    DirectAssignmentTarget::DisplaySpace {
                        display: key.as_str().to_owned(),
                        space: space.as_str().to_owned(),
                    },
                    Some(token),
                    Some(number),
                    Some(desktop_number),
                    display.primary,
                    display.shows(desktop),
                    saved(&ScopedTarget::Space { display: key.clone(), space }),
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
    library.items.iter().any(|item| item.id == id && item.is_playable() && !library.is_private(item))
}

/// A single display that is not the primary one shows only images and GIFs.
fn fits(library: &Library, target: &LogicalTarget, id: ItemId) -> bool {
    !matches!(target, LogicalTarget::Typed(_))
        || library.items.iter().any(|item| item.id == id && matches!(item.kind, ItemKind::Image | ItemKind::Gif))
}

/// What the primary display was given for itself while another display was the primary one counts more than a wallpaper
/// chosen for the same place now, so it has to go then.
pub(super) fn replace_own(library: &mut Library, primary: &DisplayKey, target: &ApplyTarget, everywhere: bool) {
    let own = &mut library.placement.display_targets;
    let display = primary.clone();
    match target {
        _ if everywhere => own.inherit_all(primary),
        ApplyTarget::Default => own.inherit(&ScopedTarget::Display(display)),
        ApplyTarget::Space { space } => {
            if let Some(space) = VerifiedSpaceKey::parse(space) {
                own.inherit(&ScopedTarget::Space { display, space });
            }
        }
    }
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
    if item.is_some_and(|id| !eligible_item(library, id) || !fits(library, target, id)) {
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
            next.placement.shortcut_back_playlist = None;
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
