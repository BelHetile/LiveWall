//! Where live wallpapers can be: one place for every desktop of every display. Next to it the permission to change
//! the system picture, which needs more proof than a window.
use std::collections::BTreeMap;
use std::rc::Rc;

use objc2::MainThreadMarker;

use super::desktop::{Mode, Target};
use super::scoped_live::LiveScope;
use crate::app::display_inventory::SharedDisplayInventory;
use crate::model::scoped_assignment::{DisplayKey, VerifiedSpaceKey};
use crate::platform::multi_display::{Capture, DisplayObservation, Geometry, SpaceObservation, TopologyRevision};
use crate::platform::spaces::{ALL_SPACES, SurfaceKey};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum LiveTargetState {
    #[default]
    Empty,
    UnsupportedMaterial,
    Waiting,
    Attached,
    Unavailable,
    Protected,
}

/// What the desktop in front of one display shows. No name of an item, a sealed library gives this away too.
#[derive(Clone, Debug)]
pub(crate) struct LiveTargetStatus {
    pub scope: LiveScope,
    pub state: LiveTargetState,
}

/// One desktop of one display, or a whole display while nothing is known about its desktops.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    pub key: SurfaceKey,
    pub geometry: Geometry,
    /// The system puts a window on one desktop by this number. Without it the window is on all of them.
    pub space_number: Option<u64>,
    /// On the screen now.
    pub active: bool,
    pub scope: LiveScope,
}

#[derive(Default)]
pub(super) struct MultiLive {
    shared: Rc<SharedDisplayInventory>,
    latest: Option<Capture>,
    places: BTreeMap<SurfaceKey, Place>,
    /// The desktop in front of each display. Behind a full-screen app it is the one the user comes back to.
    fronts: BTreeMap<DisplayKey, SurfaceKey>,
}

impl MultiLive {
    pub fn new(shared: Rc<SharedDisplayInventory>) -> Self {
        Self { shared, ..Self::default() }
    }

    /// Takes over the last reading of the displays. `pins` tells whether a window can be put on one desktop.
    pub fn refresh(&mut self, pins: bool) {
        self.latest = self.shared.current();
        let old = std::mem::take(&mut self.places);
        let before = std::mem::take(&mut self.fronts);
        for display in self.latest.iter().flat_map(|capture| &capture.displays) {
            let last = before.get(&display.physical_uuid);
            let found = places_on(display, pins, &old, last);
            let front = found
                .iter()
                .find(|place| place.active)
                .or_else(|| found.iter().find(|place| last == Some(&place.key)))
                .or_else(|| found.first());
            if let Some(front) = front {
                self.fronts.insert(display.physical_uuid.clone(), front.key.clone());
            }
            self.places.extend(found.into_iter().map(|place| (place.key.clone(), place)));
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new(Rc::clone(&self.shared));
    }

    pub fn revision(&self) -> Option<TopologyRevision> {
        self.latest.as_ref().map(|capture| capture.revision)
    }

    pub fn places(&self) -> impl Iterator<Item = &Place> {
        self.places.values()
    }

    pub fn place(&self, key: &SurfaceKey) -> Option<&Place> {
        self.places.get(key)
    }

    /// The desktop in front of every display.
    pub fn fronts(&self) -> impl Iterator<Item = &Place> {
        self.fronts.values().filter_map(|key| self.places.get(key))
    }

    pub fn primary(&self) -> Option<&Place> {
        self.fronts().find(|place| place.scope.primary)
    }

    pub fn native_gate(&self) -> Option<NativeGate> {
        let gate = NativeGate { shared: Rc::clone(&self.shared), expected: self.latest.clone()? };
        gate.display().is_some().then_some(gate)
    }

    /// The displays as they are at this moment.
    pub fn look(&self, mtm: MainThreadMarker) -> Option<Capture> {
        self.shared.capture_current(mtm).filter(|capture| capture.epoch.is_some())
    }
}

/// The places of one display in the order of its desktops.
fn places_on(
    display: &DisplayObservation,
    pins: bool,
    old: &BTreeMap<SurfaceKey, Place>,
    front: Option<&SurfaceKey>,
) -> Vec<Place> {
    let (name, geometry, primary) = (&display.physical_uuid, display.geometry, display.primary);
    let everywhere = |scope| Place {
        key: SurfaceKey::new(name.clone(), ALL_SPACES),
        geometry,
        space_number: None,
        active: true,
        scope,
    };
    let desktops: Vec<_> = display.desktops().collect();
    if desktops.is_empty() {
        // The system does not tell the desktops of this display now, so they are taken as they were.
        let mut kept: Vec<_> = old.values().filter(|place| place.key.display == *name).cloned().collect();
        if kept.is_empty() {
            kept.push(everywhere(LiveScope::display(name, primary)));
        }
        for place in &mut kept {
            place.geometry = geometry;
            place.scope.primary = primary;
        }
        return kept;
    }
    if !pins {
        // A single window for all desktops shows the wallpaper of the one in front.
        let scope = desktops
            .iter()
            .find(|space| display.shows(space))
            .and_then(|space| LiveScope::desktop(name, &space.raw_uuid, primary))
            .or_else(|| {
                let mut scope = old.get(front?)?.scope.clone();
                scope.primary = primary;
                Some(scope)
            })
            .unwrap_or_else(|| LiveScope::display(name, primary));
        return vec![everywhere(scope)];
    }
    desktops
        .into_iter()
        .filter_map(|space| {
            Some(Place {
                key: SurfaceKey::new(name.clone(), space.raw_uuid.clone()),
                geometry,
                space_number: Some(space.space_number),
                active: display.shows(space),
                scope: LiveScope::desktop(name, &space.raw_uuid, primary)?,
            })
        })
        .collect()
}

/// Whether the system can be told which desktop is meant. The first one has an empty name, and only that one may.
fn addressed(display: &DisplayObservation, space: &SpaceObservation) -> bool {
    VerifiedSpaceKey::parse(&space.raw_uuid).is_some()
        || (space.raw_uuid.is_empty() && display.desktops().filter(|one| one.raw_uuid.is_empty()).count() == 1)
}

/// Permission to change the system picture on the desktops of the primary display. The user sits at it, and everything
/// about it is known. Before every change the system is asked once more whether that still holds. The other displays
/// keep the pictures of the user: one that is disconnected could not get them back.
#[derive(Clone)]
pub(super) struct NativeGate {
    shared: Rc<SharedDisplayInventory>,
    expected: Capture,
}

impl NativeGate {
    fn display(&self) -> Option<&DisplayObservation> {
        self.expected.epoch?;
        self.expected.primary().filter(|display| display.desktops().next().is_some())
    }

    /// Where the library keeps the wallpaper of a desktop.
    pub fn scope(&self, target: &Target) -> Option<LiveScope> {
        LiveScope::desktop(self.identity(target.display_id)?, &target.space, true)
    }

    pub fn target(&self, target: &Target, mode: Mode) -> bool {
        self.display().is_some_and(|display| {
            target.display_id == display.display_number
                && display.desktops().any(|space| {
                    space.raw_uuid == target.space
                        && addressed(display, space)
                        && (mode == Mode::PerSpace || display.shows(space))
                })
        })
    }

    pub fn identity(&self, id: u32) -> Option<&DisplayKey> {
        self.display().filter(|display| display.display_number == id).map(|display| &display.physical_uuid)
    }

    pub fn physical_matches(&self, id: u32, raw_uuid: &str) -> bool {
        self.identity(id).is_some_and(|physical| DisplayKey::parse(raw_uuid).as_ref() == Some(physical))
    }

    /// The desktops whose picture can be set.
    pub fn targets(&self, mode: Mode) -> Vec<Target> {
        #[cfg(test)]
        TARGET_LISTS.set(TARGET_LISTS.get() + 1);
        let Some(display) = self.display() else { return Vec::new() };
        display
            .desktops()
            .filter(|space| addressed(display, space) && (mode == Mode::PerSpace || display.shows(space)))
            .map(|space| Target { display_id: display.display_number, space: space.raw_uuid.clone() })
            .collect()
    }

    /// The desktops of the other displays.
    pub fn others(&self, mode: Mode) -> impl Iterator<Item = Target> {
        let others = self.expected.displays.iter().filter(|display| !display.primary);
        others.flat_map(move |display| {
            let desktops = display.desktops().filter(move |space| mode == Mode::PerSpace || display.shows(space));
            desktops.map(|space| Target { display_id: display.display_number, space: space.raw_uuid.clone() })
        })
    }

    /// Whether no desktop is left out of `targets`.
    pub fn reaches_every_desktop(&self) -> bool {
        self.display().is_some_and(|display| display.desktops().all(|space| addressed(display, space)))
    }

    pub fn fresh(&self, mtm: MainThreadMarker) -> bool {
        self.shared.capture_current(mtm).as_ref() == Some(&self.expected)
    }
}

#[cfg(test)]
thread_local! {
    static TARGET_LISTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "multi_live_tests.rs"]
mod tests;
