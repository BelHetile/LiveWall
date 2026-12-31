//! The desktop pictures from the first change to the end, on a macOS made for the tests.
use std::rc::Rc;
use std::sync::Arc;

use super::*;
use crate::app::display_inventory::SharedDisplayInventory;
use crate::control::ControlLock;
use crate::engine::multi_live::MultiLive;
use crate::engine::source::Source;
use crate::paths::Visibility;
use crate::platform::desktop::fake;
use crate::platform::multi_display::DisplayObservation;
use crate::platform::multi_display::tests::{screen, topology, uuid};

struct Fixture {
    _folder: tempfile::TempDir,
    paths: Paths,
    store: artifacts::Store,
    desktop: Desktop,
    shared: Rc<SharedDisplayInventory>,
    live: MultiLive,
    mtm: MainThreadMarker,
}

impl Fixture {
    fn new(displays: &[DisplayObservation], shown: &[(u32, &str, Option<&str>)]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let requested = Paths::at(folder.path().join("control"));
        let control = Arc::new(ControlLock::acquire(requested.control_dir()).unwrap());
        let startup = control.bootstrap(&requested).unwrap();
        let store = artifacts::Store::new(control, &startup.paths, startup.owner);
        let shared = Rc::new(SharedDisplayInventory::default());
        let live = MultiLive::new(Rc::clone(&shared));
        // No picture reaches the real desktop, and no window is made.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let desktop = Self::desktop(fake::start(shown), &startup.paths, &store);
        let mut fixture = Self { _folder: folder, paths: startup.paths, store, desktop, shared, live, mtm };
        fixture.connect(displays);
        fixture
    }

    fn desktop(api: ffi::DesktopApi, paths: &Paths, store: &artifacts::Store) -> Desktop {
        let owned = vec![paths.wallpapers_dir().clone(), paths.stills_dir().clone()];
        Desktop::with_api(api, Mode::PerSpace, owned, Vec::new(), Some(store.clone()), false)
    }

    fn connect(&mut self, displays: &[DisplayObservation]) {
        self.shared.show(displays);
        self.live.refresh(true);
        self.desktop.set_native_gate(self.live.native_gate());
    }

    /// A picture of the library that can be set as it is.
    fn still(&self) -> String {
        let id = Uuid::new_v4();
        let path = self.paths.wallpapers_dir().join(format!("{id}.png"));
        std::fs::write(&path, b"a picture").unwrap();
        let item: Item = serde_json::from_value(
            serde_json::json!({"id":id,"kind":"image","path":path,"title":"","added_at":"1970-01-01T00:00:00Z"}),
        )
        .unwrap();
        let source = Source::capture(&self.paths, &item, Visibility::Public).unwrap();
        self.store.record(&item, &source, Visibility::Public, &source.path, None, true).unwrap();
        item.path
    }

    fn show(&mut self, pictures: &[(u64, &str)], force: bool) {
        let stills = pictures.iter().map(|(desktop, path)| (uuid(*desktop), (*path).to_owned())).collect();
        self.desktop.update(self.mtm, &self.desktop.native_targets(), &stills, force);
    }

    fn settle(&mut self) {
        let start = Instant::now();
        while !self.desktop.pending.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(20), "the pictures do not arrive");
            std::thread::sleep(Duration::from_millis(10));
            self.desktop.verify_tick(self.mtm);
        }
    }

    fn quit(&mut self) {
        let (live, mtm) = (&self.live, self.mtm);
        self.desktop.restore(mtm, || live.look(mtm));
    }

    fn written(&self) -> usize {
        self.store.load_swap::<SwapState>().unwrap().map_or(0, |state| state.surfaces.len())
    }

    fn held(&self) -> usize {
        self.store.held().unwrap().len()
    }
}

fn shown(desktop: u64) -> String {
    let display = u32::try_from(desktop / 10).unwrap();
    fake::shown(display, &uuid(desktop)).unwrap_or_default()
}

/// Two desktops of display 1. The user has a picture of his own on each.
fn alone() -> Fixture {
    let (first, second) = (uuid(11), uuid(12));
    Fixture::new(&[screen(1, 1, true, &[11, 12])], &[(1, &first, Some("/a.jpg")), (1, &second, Some("/b.jpg"))])
}

#[test]
fn pictures_are_set_and_come_back_at_the_end() {
    let mut test = alone();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (one.clone(), one));
    test.show(&[(11, &two), (12, &two)], false);
    test.settle();
    assert_eq!((test.written(), test.held()), (2, 2));
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), "/b.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0), "nothing of LiveWall is left in use");
}

#[test]
fn the_first_desktop_has_an_empty_name_and_is_treated_like_the_others() {
    let mut display = screen(1, 1, true, &[11, 12]);
    topology(&mut display).spaces[0].raw_uuid.clear();
    let second = uuid(12);
    let mut test = Fixture::new(&[display], &[(1, "", Some("/a.jpg")), (1, &second, Some("/b.jpg"))]);
    let one = test.still();
    let stills = BTreeMap::from([(String::new(), one.clone()), (second, one.clone())]);
    test.desktop.update(test.mtm, &test.desktop.native_targets(), &stills, false);
    test.settle();
    assert_eq!((fake::shown(1, "").unwrap(), shown(12)), (one.clone(), one));
    assert_eq!((test.written(), test.held()), (2, 2));
    assert!(test.desktop.identity_warning(&test.desktop.native_targets()).is_none());
    test.quit();
    assert_eq!((fake::shown(1, "").unwrap(), shown(12)), ("/a.jpg".into(), "/b.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_lost_change_is_repeated() {
    let mut test = alone();
    let one = test.still();
    fake::lose(1);
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (one.clone(), one));
    fake::lose(3);
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), "/b.jpg".into()));
    assert_eq!(test.written(), 0);
}

#[test]
fn a_picture_macos_never_takes_is_given_up_and_tried_again_later() {
    let mut test = alone();
    let one = test.still();
    let before = fake::lose(usize::MAX);
    test.show(&[(11, &one)], false);
    test.settle();
    assert_eq!(fake::lose(0) - before, usize::from(TRIES));
    assert_eq!(shown(11), "/a.jpg");
    test.show(&[(11, &one)], false);
    test.settle();
    assert_eq!(shown(11), one);
}

#[test]
fn quitting_waits_for_a_picture_that_is_on_its_way() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    assert_eq!(shown(11), "/a.jpg", "not there yet");
    test.quit();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), "/b.jpg".into()));
}

#[test]
fn a_picture_the_user_has_chosen_since_stays() {
    let mut test = alone();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    fake::choose(1, &uuid(11), Some("/new.jpg"));
    let sent = fake::lose(0);
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/new.jpg".into(), "/b.jpg".into()));
    assert_eq!(fake::lose(0), sent + 1, "only the other one was set");
    // The same when LiveWall goes on and sets its own again.
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    fake::choose(1, &uuid(12), Some("/newer.jpg"));
    test.show(&[(11, &two), (12, &two)], true);
    test.settle();
    assert_eq!(shown(12), two);
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/new.jpg".into(), "/newer.jpg".into()));
}

#[test]
fn a_picture_without_a_file_comes_back_too() {
    let (first, second) = (uuid(11), uuid(12));
    let mut test = Fixture::new(&[screen(1, 1, true, &[11, 12])], &[(1, &first, None), (1, &second, Some("/b.jpg"))]);
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    test.quit();
    assert_eq!((shown(11), shown(12)), (String::new(), "/b.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn other_displays_and_removed_desktops_do_not_keep_a_picture_from_coming_back() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    assert!(!test.desktop.owes_originals(true));
    // The system picture is not set with a second display, and the user has his own back at once.
    let mut both = [screen(1, 1, true, &[11, 12]), screen(2, 2, false, &[21])];
    topology(&mut both[0]).spaces.pop();
    test.connect(&both);
    assert!(test.desktop.native_suspended() && test.desktop.owes_originals(false));
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), one), "nobody sees a desktop that is gone");
    assert_eq!((test.written(), test.held()), (0, 0));
    assert!(!test.desktop.owes_originals(false), "one attempt is enough");
}

#[test]
fn a_display_that_is_away_gets_its_picture_when_it_is_back() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    test.connect(&[screen(2, 2, true, &[21])]);
    test.quit();
    assert_eq!((shown(11), test.written(), test.held()), (one, 2, 2));
    // The next run, the display has another number now.
    test.desktop.recover();
    assert!(test.desktop.owes_originals(true));
    fake::choose(3, &uuid(11), fake::shown(1, &uuid(11)).as_deref());
    fake::choose(3, &uuid(12), Some("/own.jpg"));
    test.connect(&[screen(1, 3, true, &[11, 12])]);
    test.quit();
    assert_eq!(fake::shown(3, &uuid(11)).as_deref(), Some("/a.jpg"));
    assert_eq!(fake::shown(3, &uuid(12)).as_deref(), Some("/own.jpg"));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn what_a_crash_of_the_last_version_left_is_put_right() {
    let mut test = alone();
    let old = test.paths.stills_dir().join("old.png").to_string_lossy().into_owned();
    let config = |path: &str| ffi::encode(&ffi::still_config(path)).unwrap();
    let original = |space: &str, path: &str| {
        serde_json::json!({"space":space,"display_id":1,"config":config(path),"url":path,"taken_at":"2026-01-01T00:00:00Z"})
    };
    let (first, second) = (String::new(), uuid(12));
    test.store
        .save_swap(&serde_json::json!({"v":1,"mode":"per-space","surfaces":{
            first.as_str(): original(&first, "/a.jpg"), second.as_str(): original(&second, "/b.jpg")
        }}))
        .unwrap();
    fake::choose(1, "", Some(&old));
    fake::choose(1, &second, Some(&old));
    let mut display = screen(1, 1, true, &[11, 12]);
    topology(&mut display).spaces[0].raw_uuid.clear();
    test.connect(&[display]);
    test.desktop.recover();
    assert!(test.desktop.owes_originals(true));
    test.quit();
    assert_eq!(fake::shown(1, "").as_deref(), Some("/a.jpg"), "the first desktop has no name");
    assert_eq!(shown(12), "/b.jpg");
    assert_eq!(test.written(), 0);
}

#[test]
fn all_pictures_on_the_desktops_are_known_or_none() {
    let mut displays = [screen(1, 1, true, &[11, 12]), screen(2, 2, false, &[21])];
    topology(&mut displays[0]).spaces[0].raw_uuid.clear();
    let (second, other) = (uuid(12), uuid(21));
    let mut test = Fixture::new(&displays, &[(1, "", Some("/a.jpg")), (1, &second, None), (2, &other, Some("/c.jpg"))]);
    let now = test.live.look(test.mtm).unwrap();
    let seen = test.desktop.pictures(&now).unwrap();
    assert_eq!(seen, HashSet::from(["/a.jpg".to_owned(), "/c.jpg".to_owned()]));
    displays[1].topology = None;
    test.connect(&displays);
    assert!(test.desktop.pictures(&test.live.look(test.mtm).unwrap()).is_none());
    topology(&mut displays[0]).spaces.pop();
    test.connect(&displays[..1]);
    assert!(test.desktop.pictures(&test.live.look(test.mtm).unwrap()).is_some());
    let mut unknown = [screen(1, 1, true, &[13])];
    topology(&mut unknown[0]).current = 13;
    test.connect(&unknown);
    assert!(test.desktop.pictures(&test.live.look(test.mtm).unwrap()).is_none(), "one desktop does not tell");
}

#[test]
fn a_removed_desktop_does_not_hold_a_wallpaper() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    let mut display = screen(1, 1, true, &[11, 12]);
    topology(&mut display).spaces.pop();
    test.connect(&[display]);
    test.desktop.release_removed(&test.live.look(test.mtm).unwrap());
    assert_eq!(test.held(), 1);
}

#[test]
fn every_step_back_to_an_original() {
    let ago = |parts: u32| Some(RESTORE_RESEND * parts / 2);
    for (ours, landing, sent, expected) in [
        (None, false, None, Step::Wait),
        (Some(true), false, None, Step::Send),
        (Some(true), true, None, Step::Send),
        (Some(true), false, ago(1), Step::Wait),
        (Some(true), false, ago(2), Step::Send),
        (Some(false), true, None, Step::Wait),
        (Some(false), true, ago(1), Step::Done),
        (Some(false), false, None, Step::Done),
    ] {
        assert_eq!(restore_step(ours, landing, sent), expected, "{ours:?} {landing} {sent:?}");
    }
}