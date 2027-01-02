//! What macOS says about the displays, their desktops and the session of the user. Only reads.
use std::collections::BTreeSet;
use std::ptr::NonNull;

use objc2::MainThreadMarker;
use objc2_core_foundation::{CFRetained, CFUUID};
use serde::Deserialize;
use uuid::Uuid;

use super::display_snapshot;
use super::spaces::{SpaceKind, shared};
use crate::model::scoped_assignment::DisplayKey;

#[link(name = "ColorSync", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> Option<NonNull<CFUUID>>;
}

/// The name a display keeps for ever. One that has just been disconnected has none.
pub(crate) fn display_uuid(number: u32) -> Option<String> {
    let uuid = unsafe { CFRetained::from_raw(CGDisplayCreateUUIDFromDisplayID(number)?) };
    CFUUID::new_string(None, Some(&uuid)).map(|uuid| uuid.to_string())
}

/// The frame of a display in the coordinates of windows.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub(crate) struct Geometry {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

impl Geometry {
    /// Width and height in pixels, or nothing for a frame no window can have.
    pub fn pixels(self) -> Option<(u32, u32)> {
        if ![self.x, self.y, self.width, self.height, self.scale].into_iter().all(f64::is_finite) || self.scale <= 0.0 {
            return None;
        }
        let side = |points: f64| {
            let pixels = (points * self.scale).ceil();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a whole number in range")]
            (1.0..=f64::from(u32::MAX)).contains(&pixels).then_some(pixels as u32)
        };
        Some((side(self.width)?, side(self.height)?))
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DisplayObservation {
    pub physical_uuid: DisplayKey,
    pub display_number: u32,
    pub primary: bool,
    pub geometry: Geometry,
    /// Missing while the system does not tell the desktops of the display.
    pub topology: Option<TopologyObservation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TopologyObservation {
    /// The number of the desktop on the screen now.
    pub current: u64,
    /// In the order of Mission Control.
    pub spaces: Vec<SpaceObservation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpaceObservation {
    /// As the system spells it. The first desktop of a display has an empty name.
    pub raw_uuid: String,
    /// Good until the next login only.
    pub space_number: u64,
    pub kind: SpaceKind,
}

impl DisplayObservation {
    /// The desktops that can have a wallpaper. None at all means that the system did not tell them.
    pub fn desktops(&self) -> impl Iterator<Item = &SpaceObservation> {
        self.topology.iter().flat_map(|topology| &topology.spaces).filter(|space| space.kind == SpaceKind::User)
    }

    pub fn shows(&self, space: &SpaceObservation) -> bool {
        self.topology.as_ref().is_some_and(|topology| topology.current == space.space_number)
    }
}

/// Grows with every change of the displays or their desktops. A choice made in a menu that was opened before the
/// change is not carried out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct TopologyRevision(u64);

/// Grows whenever the session of the user may be another one. The system picture is set only while it stays the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ObservationEpoch(u64);

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Capture {
    /// One of them is the primary display.
    pub displays: Vec<DisplayObservation>,
    pub revision: TopologyRevision,
    /// Known only while the user sits at an unlocked screen. The system picture needs it, live windows do not.
    pub epoch: Option<ObservationEpoch>,
}

impl Capture {
    pub fn primary(&self) -> Option<&DisplayObservation> {
        self.displays.iter().find(|display| display.primary)
    }

    /// Whether the system told the desktops of every display.
    pub fn complete(&self) -> bool {
        self.displays.iter().all(|display| display.desktops().next().is_some())
    }

    pub fn connected(&self, display: &DisplayKey) -> bool {
        self.displays.iter().any(|one| one.physical_uuid == *display)
    }

    /// Looks for a desktop that was written down earlier. The first one of a display has no name, so it is found by the
    /// display, and 2.3.0 wrote down only the number of that. Any other one can have moved to another display, unless all
    /// displays show the same desktops: then it has a picture on every one of them.
    pub fn whereabouts(&self, space: &str, display: Option<&DisplayKey>, number: u32) -> Whereabouts {
        let holds = |one: &&DisplayObservation| one.desktops().any(|desktop| desktop.raw_uuid == space);
        let home = self.displays.iter().find(|one| match display {
            Some(key) => one.physical_uuid == *key,
            None => one.display_number == number,
        });
        let moved = || self.displays.iter().filter(|_| !space.is_empty() && !shared()).find(holds);
        match (home.filter(holds).or_else(moved), home) {
            (Some(holder), _) => Whereabouts::Here(holder.display_number),
            (None, Some(home)) if home.desktops().next().is_some() => Whereabouts::Removed,
            _ => Whereabouts::Unknown,
        }
    }
}

/// Where a desktop is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Whereabouts {
    /// On the display with this number.
    Here(u32),
    Removed,
    /// The display is not connected, or it does not tell its desktops now.
    Unknown,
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
    fn valid(&self) -> bool {
        Uuid::parse_str(&self.boot).is_ok_and(|boot| !boot.is_nil())
            && self.gui.login != 0
            && self.gui.login != u32::MAX
            && self.gui.user != 0
            && self.gui.console.present == self.gui.console.value.is_some()
            && self.windowserver.pid != 0
            && self.windowserver.pid <= i32::MAX.unsigned_abs()
            && self.windowserver.start_seconds > 0
            && self.windowserver.start_microseconds < 1_000_000
            && self.connection != 0
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reading {
    authority: Option<NativeAuthority>,
    displays: Vec<DisplayObservation>,
}

/// Whether this copy of the app can prove at all whose session it is.
pub(crate) fn proves_sessions() -> bool {
    display_snapshot::allowed()
}

/// Every display has a frame and an identity of its own, and exactly one of them is the primary one.
fn make_sense(displays: &[DisplayObservation]) -> bool {
    let mut numbers = BTreeSet::new();
    let mut names = BTreeSet::new();
    displays.iter().filter(|display| display.primary).count() == 1
        && displays.iter().all(|display| {
            display.geometry.pixels().is_some()
                && display.display_number != 0
                && numbers.insert(display.display_number)
                && names.insert(&display.physical_uuid)
        })
}

#[derive(Default)]
pub(crate) struct Observer {
    authority: Option<NativeAuthority>,
    displays: Vec<DisplayObservation>,
    epoch: u64,
    revision: u64,
    lost: bool,
}

impl Observer {
    /// Nothing comes back while the displays are changing. What was read before still holds then.
    pub fn capture(&mut self, mtm: MainThreadMarker) -> Option<Capture> {
        self.accept(display_snapshot::read_multi_display::<Reading>(mtm)?)
    }

    /// After a lock or sleep the session has to prove itself again.
    pub fn lose_session(&mut self) {
        self.lost = true;
    }

    fn accept(&mut self, reading: Reading) -> Option<Capture> {
        let mut displays = reading.displays;
        if !make_sense(&displays) {
            return None;
        }
        displays.sort_by(|a, b| a.physical_uuid.cmp(&b.physical_uuid));
        if self.revision == 0 || self.displays != displays {
            self.revision += 1;
            self.displays.clone_from(&displays);
        }
        let authority = reading.authority.filter(NativeAuthority::valid);
        if authority.is_none() {
            self.lost = true;
        } else if std::mem::take(&mut self.lost) || self.authority != authority {
            self.epoch += 1;
            self.authority.clone_from(&authority);
        }
        Some(Capture {
            displays,
            revision: TopologyRevision(self.revision),
            epoch: authority.map(|_| ObservationEpoch(self.epoch)),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{Value, json};

    pub(crate) fn uuid(n: u64) -> String {
        format!("00000000-0000-4000-8000-{n:012x}")
    }

    pub(crate) fn desktop(n: u64) -> SpaceObservation {
        SpaceObservation { raw_uuid: uuid(n), space_number: n, kind: SpaceKind::User }
    }

    /// The first of the desktops is the current one.
    pub(crate) fn screen(physical: u64, number: u32, primary: bool, spaces: &[u64]) -> DisplayObservation {
        DisplayObservation {
            physical_uuid: DisplayKey::parse(&uuid(physical)).unwrap(),
            display_number: number,
            primary,
            geometry: Geometry {
                x: if primary { 0.0 } else { -1920.0 },
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
                scale: if primary { 2.0 } else { 1.0 },
            },
            topology: Some(TopologyObservation {
                current: spaces[0],
                spaces: spaces.iter().copied().map(desktop).collect(),
            }),
        }
    }

    pub(crate) fn topology(display: &mut DisplayObservation) -> &mut TopologyObservation {
        display.topology.as_mut().unwrap()
    }

    /// A reading of exactly these displays with a proven session.
    pub(crate) fn capture(observer: &mut Observer, displays: &[DisplayObservation]) -> Option<Capture> {
        observer
            .accept(Reading { authority: serde_json::from_value(authority(100)).unwrap(), displays: displays.into() })
    }

    /// The same while macOS does not say that the user sits at an unlocked screen.
    pub(crate) fn unproven(observer: &mut Observer, displays: &[DisplayObservation]) -> Option<Capture> {
        observer.accept(Reading { authority: None, displays: displays.into() })
    }

    fn authority(server_start: u64) -> Value {
        json!({
            "boot": uuid(1000),
            "gui": {"login": 1, "user": 501, "console": {"present": false}},
            "windowserver": {"pid": 42, "start_seconds": server_start, "start_microseconds": 1},
            "connection": 5
        })
    }

    fn display(n: u64, number: u32, primary: bool, space: u64) -> Value {
        json!({
            "physical_uuid": uuid(n), "display_number": number, "primary": primary,
            "geometry": {"x": 0, "y": -40.5, "width": 1920, "height": 1080, "scale": 2},
            "topology": {
                "current": space,
                "spaces": [
                    {"raw_uuid": "", "space_number": 1, "kind": "user"},
                    {"raw_uuid": uuid(space).to_uppercase(), "space_number": space, "kind": "user"},
                    {"raw_uuid": uuid(space + 1), "space_number": space + 1, "kind": "fullscreen"}
                ]
            }
        })
    }

    fn read(observer: &mut Observer, authority: &Value, displays: &[Value]) -> Option<Capture> {
        observer.accept(serde_json::from_value(json!({"authority": authority, "displays": displays})).unwrap())
    }

    #[test]
    fn a_display_that_is_gone_has_no_name() {
        assert_eq!(display_uuid(0x7fff_1234), None);
    }

    #[test]
    fn what_the_system_side_writes_is_understood() {
        let mut observer = Observer::default();
        let a = display(100, 1, true, 11);
        let b = display(200, 2, false, 21);
        let first = read(&mut observer, &authority(100), &[b.clone(), a.clone()]).unwrap();
        assert!(first.epoch.is_some() && first.complete());
        let primary = first.primary().unwrap();
        assert_eq!(primary.physical_uuid.as_str(), uuid(100));
        let desktops: Vec<_> = primary.desktops().collect();
        assert_eq!(desktops.len(), 2, "a full-screen app is not a desktop");
        assert_eq!(desktops[0].raw_uuid, "");
        assert_eq!(desktops[1].raw_uuid, uuid(11).to_uppercase(), "the spelling is kept");
        assert!(!primary.shows(desktops[0]) && primary.shows(desktops[1]));
        assert_eq!(read(&mut observer, &authority(100), &[a, b]).unwrap(), first, "the order says nothing");
    }

    #[test]
    fn only_a_change_of_displays_or_desktops_makes_a_new_revision() {
        let mut observer = Observer::default();
        let mut a = display(100, 1, true, 11);
        let first = read(&mut observer, &authority(100), std::slice::from_ref(&a)).unwrap();
        observer.lose_session();
        let returned = read(&mut observer, &authority(100), std::slice::from_ref(&a)).unwrap();
        assert_eq!(returned.revision, first.revision);
        assert_ne!(returned.epoch, first.epoch, "after a lock it may be another session");
        let locked = read(&mut observer, &Value::Null, std::slice::from_ref(&a)).unwrap();
        assert_eq!(locked.revision, first.revision);
        assert!(locked.epoch.is_none());
        a["topology"]["current"] = json!(1);
        let switched = read(&mut observer, &authority(100), std::slice::from_ref(&a)).unwrap();
        assert!(switched.revision > first.revision);
        assert!(switched.epoch > returned.epoch);
        a["geometry"]["scale"] = json!(1);
        let resized = read(&mut observer, &authority(100), std::slice::from_ref(&a)).unwrap();
        assert!(resized.revision > switched.revision);
        assert_eq!(resized.epoch, switched.epoch);
    }

    #[test]
    fn a_desktop_is_found_again() {
        let mut observer = Observer::default();
        let mut displays = [screen(100, 1, true, &[11, 12]), screen(200, 2, false, &[21])];
        topology(&mut displays[0]).spaces[0].raw_uuid.clear();
        let (home, other, away) = (uuid(100), uuid(200), uuid(300));
        let find = |capture: &Capture, space: &str, display: &str, number| {
            capture.whereabouts(space, DisplayKey::parse(display).as_ref(), number)
        };
        let now = capture(&mut observer, &displays).unwrap();
        assert_eq!(find(&now, &uuid(12), &home, 1), Whereabouts::Here(1));
        assert_eq!(find(&now, &uuid(21), &other, 7), Whereabouts::Here(2), "the display got another number");
        assert_eq!(find(&now, &uuid(21), &home, 1), Whereabouts::Here(2), "the user moved the desktop");
        assert_eq!(find(&now, "", &home, 1), Whereabouts::Here(1));
        assert_eq!(find(&now, "", &other, 2), Whereabouts::Removed, "its first desktop has a name");
        assert_eq!(find(&now, &uuid(13), &home, 1), Whereabouts::Removed);
        for space in ["", uuid(31).as_str()] {
            assert_eq!(find(&now, space, &away, 1), Whereabouts::Unknown, "not connected");
        }
        // As 2.3.0 wrote it down.
        assert_eq!(find(&now, "", "", 1), Whereabouts::Here(1));
        assert_eq!(find(&now, &uuid(21), "", 9), Whereabouts::Here(2));
        assert_eq!(find(&now, "", "", 9), Whereabouts::Unknown);
        displays[0].topology = None;
        let half = capture(&mut observer, &displays).unwrap();
        assert_eq!(find(&half, &uuid(12), &home, 1), Whereabouts::Unknown);
    }

    #[test]
    fn another_window_server_is_another_session() {
        let mut observer = Observer::default();
        let a = display(100, 1, true, 11);
        let first = read(&mut observer, &authority(100), std::slice::from_ref(&a)).unwrap();
        let next = read(&mut observer, &authority(101), std::slice::from_ref(&a)).unwrap();
        assert_eq!(next.revision, first.revision);
        assert!(next.epoch > first.epoch);
        let mut nobody = authority(101);
        nobody["gui"]["user"] = json!(0);
        assert!(read(&mut observer, &nobody, &[a]).unwrap().epoch.is_none());
    }

    #[test]
    fn displays_that_cannot_be_told_apart_are_not_taken() {
        let mut observer = Observer::default();
        let good = [screen(100, 1, true, &[11]), screen(200, 2, false, &[21])];
        let first = capture(&mut observer, &good).unwrap();
        let mut bad: Vec<Vec<DisplayObservation>> = vec![Vec::new()];
        for change in [
            (|displays| displays[1].display_number = 1) as fn(&mut Vec<DisplayObservation>),
            |displays| displays[1].display_number = 0,
            |displays| displays[1].physical_uuid = displays[0].physical_uuid.clone(),
            |displays| displays[1].primary = true,
            |displays| displays[0].primary = false,
            |displays| displays[1].geometry.width = 0.0,
        ] {
            let mut displays = good.to_vec();
            change(&mut displays);
            bad.push(displays);
        }
        for displays in bad {
            assert!(capture(&mut observer, &displays).is_none(), "{displays:?}");
        }
        assert_eq!(capture(&mut observer, &good).unwrap(), first, "nothing was lost meanwhile");
    }

    #[test]
    fn a_display_without_its_desktops_is_still_a_display() {
        let mut observer = Observer::default();
        let mut b = display(200, 2, false, 21);
        b["topology"] = Value::Null;
        let seen = read(&mut observer, &authority(100), &[display(100, 1, true, 11), b]).unwrap();
        assert_eq!(seen.displays.len(), 2);
        assert!(!seen.complete());
    }

    #[test]
    fn many_displays_and_desktops_are_no_reason_to_see_nothing() {
        let displays: Vec<_> = (0..8u32)
            .map(|index| {
                let first = 1000 + 100 * u64::from(index);
                let mut display =
                    screen(100 + u64::from(index), index + 1, index == 0, &(first..first + 40).collect::<Vec<_>>());
                display.geometry = Geometry { x: 0.0, y: 0.0, width: 7680.0, height: 4320.0, scale: 2.0 };
                display
            })
            .collect();
        let seen = capture(&mut Observer::default(), &displays).unwrap();
        assert!(seen.complete());
        assert_eq!(seen.displays.iter().map(|display| display.desktops().count()).sum::<usize>(), 320);
    }

    #[test]
    fn a_window_needs_a_frame_of_a_finite_size() {
        let good = Geometry { x: -10.0, y: 5.0, width: 1512.0, height: 982.0, scale: 2.0 };
        assert_eq!(good.pixels(), Some((3024, 1964)));
        assert_eq!(Geometry { width: 0.25, scale: 1.0, ..good }.pixels(), Some((1, 982)));
        for bad in [
            Geometry { x: f64::NAN, ..good },
            Geometry { width: 0.0, ..good },
            Geometry { height: -1.0, ..good },
            Geometry { height: f64::INFINITY, ..good },
            Geometry { scale: 0.0, ..good },
            Geometry { scale: -2.0, ..good },
        ] {
            assert!(bad.pixels().is_none());
        }
    }
}
