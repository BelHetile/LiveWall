use super::*;
use crate::model::Library;
use crate::platform::multi_display::tests::{desktop, screen, topology, uuid};
use crate::platform::multi_display::{SpaceObservation, TopologyObservation};
use crate::platform::spaces::SpaceKind;

/// The names and numbers of all places, those on the screen first of all with a star.
fn seen(live: &MultiLive) -> Vec<String> {
    live.places()
        .map(|place| {
            let star = if place.active { "*" } else { "" };
            let number = place.space_number.map_or("all".to_owned(), |number| number.to_string());
            format!("{star}{}:{number}", place.key.display.as_str().trim_start_matches("00000000-0000-4000-8000-0000"))
        })
        .collect()
}

fn fronts(live: &MultiLive) -> Vec<Option<&str>> {
    live.fronts().map(|place| place.scope.raw_space()).collect()
}

fn live(displays: &[DisplayObservation]) -> (Rc<SharedDisplayInventory>, MultiLive) {
    let shared = Rc::new(SharedDisplayInventory::default());
    shared.show(displays);
    let mut live = MultiLive::new(Rc::clone(&shared));
    live.refresh(true);
    (shared, live)
}

/// A desktop of the display whose identity is `uuid(1)`.
fn target(display_id: u32, space: impl Into<String>) -> Target {
    Target { display_id, space: space.into(), display_uuid: uuid(1) }
}

fn app(number: u64) -> SpaceObservation {
    SpaceObservation { raw_uuid: uuid(number), space_number: number, kind: SpaceKind::Fullscreen }
}

#[test]
fn every_desktop_of_every_display_has_a_place() {
    let displays = [screen(1, 10, true, &[11, 12]), screen(2, 20, false, &[21])];
    let (_, live) = live(&displays);
    assert_eq!(seen(&live), ["*00000001:11", "00000001:12", "*00000002:21"]);
    assert_eq!(fronts(&live), [Some(uuid(11).as_str()), Some(uuid(21).as_str())]);
    assert_eq!(live.primary().unwrap().geometry, displays[0].geometry);
    assert!(live.revision().is_some());
}

#[test]
fn a_switch_of_the_desktop_changes_only_what_is_on_the_screen() {
    let mut displays = [screen(1, 10, true, &[11, 12])];
    let (shared, mut live) = live(&displays);
    let before: Vec<_> = live.places().map(|place| place.key.clone()).collect();
    topology(&mut displays[0]).current = 12;
    shared.show(&displays);
    live.refresh(true);
    assert_eq!(seen(&live), ["00000001:11", "*00000001:12"]);
    assert_eq!(live.places().map(|place| place.key.clone()).collect::<Vec<_>>(), before);
}

#[test]
fn behind_a_full_screen_app_the_last_desktop_stays_the_front_one() {
    let mut displays = [screen(1, 10, true, &[11, 12, 13])];
    topology(&mut displays[0]).current = 12;
    let (shared, mut live) = live(&displays);
    let full = topology(&mut displays[0]);
    full.spaces.push(app(99));
    full.current = 99;
    shared.show(&displays);
    live.refresh(true);
    assert_eq!(seen(&live), ["00000001:11", "00000001:12", "00000001:13"]);
    assert_eq!(fronts(&live), [Some(uuid(12).as_str())]);
    // The app was in front already when LiveWall started.
    let mut fresh = MultiLive::new(shared);
    fresh.refresh(true);
    assert_eq!(fronts(&fresh), [Some(uuid(11).as_str())]);
}

#[test]
fn a_display_that_stops_telling_its_desktops_keeps_them() {
    let mut displays = [screen(1, 10, true, &[11, 12]), screen(2, 20, false, &[21])];
    let (shared, mut live) = live(&displays);
    let known = seen(&live);
    displays[0].topology = None;
    displays[0].geometry.width = 1280.0;
    displays[0].primary = false;
    displays[1].primary = true;
    shared.show(&displays);
    live.refresh(true);
    assert_eq!(seen(&live), known);
    let place = live.places().next().unwrap();
    assert!(!place.scope.primary && place.geometry == displays[0].geometry, "the rest is known");
    // Nothing was known before.
    let mut fresh = MultiLive::new(shared);
    fresh.refresh(true);
    assert_eq!(seen(&fresh), ["*00000001:all", "*00000002:21"]);
    assert_eq!(fronts(&fresh)[0], None);
}

#[test]
fn a_desktop_the_system_cannot_name_gets_no_place_but_the_first_one_does() {
    let mut displays = [screen(1, 10, true, &[11])];
    let spaces = &mut topology(&mut displays[0]).spaces;
    spaces.insert(0, SpaceObservation { raw_uuid: String::new(), ..desktop(1) });
    spaces.push(SpaceObservation { raw_uuid: "Main".into(), ..desktop(13) });
    let (_, live) = live(&displays);
    assert_eq!(seen(&live), ["00000001:1", "*00000001:11"]);
}

#[test]
fn without_pins_one_window_follows_the_desktop_in_front() {
    let mut displays = [screen(1, 10, true, &[11, 12])];
    let shared = Rc::new(SharedDisplayInventory::default());
    let mut live = MultiLive::new(Rc::clone(&shared));
    for current in [11, 12] {
        topology(&mut displays[0]).current = current;
        shared.show(&displays);
        live.refresh(false);
        assert_eq!(seen(&live), ["*00000001:all"]);
        assert_eq!(fronts(&live), [Some(uuid(current).as_str())]);
    }
    topology(&mut displays[0]).spaces.push(app(99));
    topology(&mut displays[0]).current = 99;
    shared.show(&displays);
    live.refresh(false);
    assert_eq!(fronts(&live), [Some(uuid(12).as_str())], "the app has no wallpaper");
}

#[test]
fn nothing_is_shown_while_the_app_does_not_look_at_the_displays() {
    let (shared, mut live) = live(&[screen(1, 10, true, &[11])]);
    shared.hide();
    live.refresh(true);
    assert!(live.places().next().is_none() && live.primary().is_none() && live.revision().is_none());
    assert!(live.native_gate().is_none());
}

#[test]
fn the_system_picture_is_set_on_every_desktop_of_the_primary_display() {
    let mut display = screen(1, 10, true, &[11, 12]);
    let gate = |displays: &[DisplayObservation]| live(displays).1.native_gate();
    let spaces =
        |gate: &NativeGate, mode| gate.targets(mode).into_iter().map(|target| target.space).collect::<Vec<_>>();
    let both = gate(std::slice::from_ref(&display)).unwrap();
    assert_eq!(spaces(&both, Mode::PerSpace), [uuid(11), uuid(12)]);
    assert_eq!(spaces(&both, Mode::Screen), [uuid(11)], "only the one in front");
    assert!(both.reaches_every_desktop());
    assert!(both.target(&target(10, uuid(12)), Mode::PerSpace));
    assert!(!both.target(&target(11, uuid(12)), Mode::PerSpace));
    assert!(!both.target(&target(10, ""), Mode::PerSpace));
    assert!(both.physical_matches(10, &uuid(1).to_ascii_uppercase()));
    assert!(!both.physical_matches(10, &uuid(2)) && !both.physical_matches(11, &uuid(1)));
    topology(&mut display).spaces[0].raw_uuid.clear();
    let first = gate(std::slice::from_ref(&display)).unwrap();
    assert_eq!(spaces(&first, Mode::PerSpace), [String::new(), uuid(12)], "the first one has an empty name");
    assert!(first.target(&target(10, ""), Mode::PerSpace));
    assert!(first.reaches_every_desktop());
    topology(&mut display).spaces[1].raw_uuid.clear();
    let unclear = gate(std::slice::from_ref(&display)).unwrap();
    assert!(unclear.targets(Mode::PerSpace).is_empty() && !unclear.reaches_every_desktop(), "which one is the first");
    topology(&mut display).spaces[1].raw_uuid = uuid(12);
    let mut other = screen(2, 20, false, &[21, 22]);
    let with_other = gate(&[display.clone(), other.clone()]).unwrap();
    assert_eq!(spaces(&with_other, Mode::PerSpace), [String::new(), uuid(12)]);
    let others = |gate: &NativeGate, mode| gate.others(mode).map(|target| target.space).collect::<Vec<_>>();
    assert_eq!(others(&with_other, Mode::PerSpace), [uuid(21), uuid(22)]);
    assert_eq!(others(&with_other, Mode::Screen), [uuid(21)], "only the one in front");
    let there = Target { display_uuid: uuid(2), ..target(20, uuid(21)) };
    assert!(!with_other.target(&there, Mode::PerSpace) && with_other.scope(&there).is_none());
    assert!(with_other.scope(&target(10, uuid(12))).unwrap().primary);
    (display.primary, other.primary) = (false, true);
    assert_eq!(spaces(&gate(&[display.clone(), other]).unwrap(), Mode::PerSpace), [uuid(21), uuid(22)]);
    display.primary = true;
    display.topology = Some(TopologyObservation { current: 99, spaces: vec![app(99)] });
    assert!(gate(std::slice::from_ref(&display)).is_none(), "no desktop at all");
    display.topology = None;
    assert!(gate(&[display]).is_none());
}

#[test]
fn a_locked_session_does_not_set_the_system_picture_and_keeps_the_windows() {
    use crate::app::display_inventory::InventoryAction;
    let (shared, mut live) = live(&[screen(1, 10, true, &[11])]);
    let known = seen(&live);
    let mtm = unsafe { MainThreadMarker::new_unchecked() };
    assert!(shared.refresh(InventoryAction::Keep, true, mtm));
    live.refresh(true);
    assert_eq!(seen(&live), known);
    assert!(live.native_gate().is_none());
}

#[test]
fn thousands_of_switches_never_lose_a_place() {
    let mut displays = [screen(1, 10, true, &[11, 12, 13]), screen(2, 20, false, &[21, 22])];
    let (shared, mut live) = live(&displays);
    let library = Library::default();
    let mut bits = 0x9E37_79B9_7F4A_7C15_u64;
    let mut last = [11, 21];
    for step in 0..4000 {
        bits ^= bits << 13;
        bits ^= bits >> 7;
        bits ^= bits << 17;
        let index = usize::from(bits & 1 != 0);
        let first = if index == 0 { 11 } else { 21 };
        let desktops = if index == 0 { 3 } else { 2 };
        let current = first + (bits >> 8) % (desktops + 1);
        let full = current == first + desktops;
        displays[index].geometry.x = f64::from(u32::try_from(bits >> 40 & 0xFFF).unwrap());
        displays[index].topology = (bits >> 16 & 7 != 0).then(|| TopologyObservation {
            current: if full { 99 } else { current },
            spaces: (first..first + desktops).map(desktop).chain(full.then(|| app(99))).collect(),
        });
        if displays[index].topology.is_some() && !full {
            last[index] = current;
        }
        shared.show(&displays);
        live.refresh(true);
        assert_eq!(live.places().count(), 5, "step {step}");
        let expected: Vec<_> = last.iter().map(|number| uuid(*number)).collect();
        assert_eq!(fronts(&live), expected.iter().map(|raw| Some(raw.as_str())).collect::<Vec<_>>(), "step {step}");
        for place in live.places() {
            let display = displays.iter().find(|display| display.physical_uuid == place.key.display).unwrap();
            assert_eq!(place.geometry, display.geometry);
            assert!(!place.scope.uses_typed_binding(&library));
        }
    }
}

#[test]
fn checking_one_target_never_rebuilds_the_list_of_a_hundred_desktops() {
    let ids: Vec<_> = (1..=100).collect();
    let mut display = screen(1, 1, true, &ids);
    topology(&mut display).spaces[0].raw_uuid.clear();
    let (_, live) = live(&[display]);
    let gate = live.native_gate().unwrap();
    for mode in [Mode::PerSpace, Mode::Screen] {
        let expected = gate.targets(mode);
        let before = TARGET_LISTS.get();
        let names = ids.iter().copied().map(uuid).chain([String::new(), "*".into(), "unrecognized".into()]);
        for space in names {
            for number in [1, 2] {
                let target = target(number, space.as_str());
                assert_eq!(gate.target(&target, mode), expected.contains(&target));
            }
        }
        assert_eq!(TARGET_LISTS.get(), before, "a membership check does not allocate the whole list");
    }
}
