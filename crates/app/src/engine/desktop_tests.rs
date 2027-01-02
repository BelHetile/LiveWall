//! The desktop pictures from the first change to the end, on a macOS made for the tests.
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use uuid::Uuid;

use super::*;
use crate::app::display_inventory::SharedDisplayInventory;
use crate::control::ControlLock;
use crate::engine::multi_live::MultiLive;
use crate::engine::source::Source;
use crate::model::Item;
use crate::paths::{Paths, Visibility};
use crate::platform::desktop::fake;
use crate::platform::multi_display::DisplayObservation;
use crate::platform::multi_display::tests::{screen, topology, uuid};
use crate::platform::spaces::tests::Sharing;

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
        let (live, mtm) = (&self.live, self.mtm);
        self.desktop.restore_others(mtm, || live.look(mtm));
    }

    /// A picture of the library that can be set as it is.
    fn still(&self) -> String {
        self.still_for(Visibility::Public)
    }

    fn still_for(&self, visibility: Visibility) -> String {
        self.picture(visibility).path
    }

    fn picture(&self, visibility: Visibility) -> Item {
        let id = Uuid::new_v4();
        let path = self.paths.owned_media_dir(visibility).unwrap().join(format!("{id}.png"));
        std::fs::write(&path, b"a picture").unwrap();
        let item: Item = serde_json::from_value(
            serde_json::json!({"id":id,"kind":"image","path":path,"title":"","added_at":"1970-01-01T00:00:00Z"}),
        )
        .unwrap();
        let source = Source::capture(&self.paths, &item, visibility).unwrap();
        self.store.record(&item, visibility, &source.path, None, true).unwrap();
        item
    }

    /// What the app does after a change of the desktops and once they have settled.
    fn sweep(&self) {
        self.store.sweep(&self.desktop.stills_in_use().map(str::to_owned).collect()).unwrap();
    }

    /// What the app does when the desktops should show these pictures.
    fn show(&mut self, pictures: &[(u64, &str)], force: bool) {
        self.desktop.begin_pass();
        let targets = self.desktop.native_targets();
        let mut stills = BTreeMap::new();
        for target in &targets {
            let wanted = pictures.iter().find(|(desktop, _)| uuid(*desktop) == target.space);
            if let Some((_, path)) = wanted
                && !self.desktop.keeps_picture(self.mtm, target)
            {
                stills.insert(target.space.clone(), (*path).to_owned());
            }
        }
        self.desktop.update(self.mtm, &targets, &stills, force);
    }

    /// Every desktop of the primary display gets this picture.
    fn cover(&mut self, path: &str) {
        let targets = self.desktop.native_targets();
        let stills = targets.iter().map(|target| (target.space.clone(), path.to_owned())).collect();
        self.desktop.update(self.mtm, &targets, &stills, false);
        self.settle();
    }

    fn settle(&mut self) {
        let start = Instant::now();
        while !self.desktop.settled() {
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

fn target(desktop: u64) -> Target {
    let display = desktop / 10;
    Target { space: uuid(desktop), display_id: u32::try_from(display).unwrap(), display_uuid: uuid(display) }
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
    test.cover(&one);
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
fn the_pictures_come_back_even_when_nobody_can_read_the_ledger() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    std::fs::write(test.paths.control_dir().join("artifacts.json"), b"{bad").unwrap();
    assert!(test.store.held().is_err());
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), "/b.jpg".into()));
}

#[test]
fn quitting_waits_for_a_picture_that_is_on_its_way() {
    let mut test = alone();
    let one = test.still();
    fake::hold(true);
    test.show(&[(11, &one), (12, &one)], false);
    assert_eq!(shown(11), "/a.jpg", "not there yet");
    let (live, mtm, looks) = (&test.live, test.mtm, Cell::new(0));
    test.desktop.restore(mtm, || {
        looks.set(looks.get() + 1);
        fake::hold(looks.get() < 2);
        live.look(mtm)
    });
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
fn normal_playlist_change_remembers_the_picture_chosen_after_the_last_handoff() {
    let mut test = alone();
    let (one, two) = (test.still(), test.still());
    fake::hold(true);
    test.show(&[(11, &one)], false);
    fake::deliver_now();
    test.desktop.verify_tick(test.mtm);
    fake::choose(1, &uuid(11), Some("/new-choice.jpg"));
    test.show(&[(11, &two)], false);
    fake::deliver_now();
    test.desktop.verify_tick(test.mtm);
    assert_eq!(shown(11), two);
    fake::hold(false);
    test.quit();
    assert_eq!(shown(11), "/new-choice.jpg");
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_picture_chosen_while_a_desktop_had_no_wallpaper_is_the_one_to_give_back() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    test.desktop.revert(test.mtm, &[target(12)]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!((shown(11), shown(12)), (one.clone(), "/b.jpg".into()));
    fake::choose(1, &uuid(12), Some("/new.jpg"));
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    assert_eq!(shown(12), one);
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), "/new.jpg".into()));
}

#[test]
fn a_new_desktop_with_a_copy_of_ours_gets_the_picture_the_other_one_had() {
    let mut test = alone();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &two)], false);
    test.settle();
    // LiveWall has not heard of these two yet.
    fake::choose(1, &uuid(13), Some(&two));
    fake::choose(1, &uuid(14), Some("/own.jpg"));
    test.shared.show(&[screen(1, 1, true, &[11, 12, 13, 14])]);
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), "/b.jpg".into()));
    assert_eq!((shown(13), shown(14)), ("/b.jpg".into(), "/own.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_new_desktop_with_a_copy_of_ours_is_like_any_other() {
    let mut test = alone();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &two)], false);
    test.settle();
    fake::choose(1, &uuid(13), Some(&one));
    fake::choose(1, &uuid(14), Some(&two));
    test.connect(&[screen(1, 1, true, &[11, 12, 13, 14])]);
    // One gets a wallpaper, the other one does not.
    test.show(&[(11, &one), (12, &two), (13, &two)], false);
    test.desktop.revert(test.mtm, &[target(14)]);
    test.settle();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!((shown(13), shown(14)), (two, "/b.jpg".into()));
    let sent = fake::lose(0);
    test.desktop.revert(test.mtm, &[target(14)]);
    assert_eq!(fake::lose(0), sent, "once is enough");
    test.quit();
    assert_eq!((shown(13), shown(14)), ("/a.jpg".into(), "/b.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn an_old_picture_of_ours_nobody_wrote_down_is_replaced() {
    let mut test = alone();
    let old = test.paths.stills_dir().join("old.png").to_string_lossy().into_owned();
    let one = test.still();
    fake::choose(1, &uuid(11), Some(&old));
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (one.clone(), one.clone()));
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/b.jpg".into(), "/b.jpg".into()));
    // Not one picture of the user is known.
    fake::choose(1, &uuid(11), Some(&old));
    fake::choose(1, &uuid(12), Some(&old));
    test.show(&[(11, &one)], false);
    test.settle();
    assert_eq!(shown(11), one);
    test.quit();
    assert_eq!((shown(11), shown(12)), (MAC_PICTURE.into(), MAC_PICTURE.into()));
    assert_eq!((test.written(), test.held()), (0, 0));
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

/// The first of two desktops has a moving wallpaper of macOS.
fn moving() -> Fixture {
    let (first, second) = (uuid(11), uuid(12));
    let pictures = [(1, first.as_str(), Some(fake::NAMELESS)), (1, second.as_str(), Some("/b.jpg"))];
    Fixture::new(&[screen(1, 1, true, &[11, 12])], &pictures)
}

#[test]
fn a_wallpaper_that_could_not_come_back_is_left_alone() {
    let mut test = moving();
    let (one, two) = (test.still(), test.still());
    for (still, force) in [(&one, false), (&two, false), (&two, true)] {
        test.show(&[(11, still), (12, still)], force);
        test.settle();
        assert_eq!((shown(11), &shown(12)), (fake::NAMELESS.into(), still));
        assert!(test.desktop.leaves_alone());
    }
    let report = test.desktop.report(test.mtm, &test.desktop.native_targets(), true);
    let reasons: Vec<_> = report.surfaces.iter().map(|surface| surface.blocked_reason).collect();
    assert_eq!(reasons, [Some(SurfaceBlockReason::NamelessPicture), None]);
    test.show(&[(12, &two)], false);
    assert!(!test.desktop.leaves_alone(), "the first desktop has no wallpaper any more");
    test.quit();
    assert_eq!((shown(11), shown(12)), (fake::NAMELESS.into(), "/b.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_wallpaper_the_user_gives_up_makes_room_and_the_picture_of_every_mac_comes_at_the_end() {
    let mut test = moving();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    test.desktop.replace_nameless();
    test.show(&[(11, &one), (12, &one)], false);
    test.show(&[(11, &one), (12, &one)], false);
    assert!(!test.desktop.leaves_alone(), "the picture is on its way");
    test.settle();
    assert_eq!((shown(11), shown(12)), (one.clone(), one));
    test.show(&[(11, &two), (12, &two)], true);
    test.settle();
    assert_eq!((shown(11), test.written(), test.desktop.leaves_alone()), (two, 2, false));
    test.quit();
    assert_eq!((shown(11), shown(12)), (MAC_PICTURE.into(), "/b.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_wallpaper_is_given_up_until_the_new_picture_is_drawn() {
    let mut test = moving();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &one)], false);
    test.desktop.replace_nameless();
    assert!(!test.desktop.keeps_picture(test.mtm, &target(11)), "nothing is drawn for a desktop that keeps its own");
    test.show(&[(12, &one)], false);
    test.settle();
    assert_eq!((shown(11), test.desktop.leaves_alone()), (fake::NAMELESS.into(), false), "it is not there yet");
    test.show(&[(11, &two), (12, &one)], false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (two.clone(), one.clone()));
    // Only the one of that time was given up.
    fake::choose(1, &uuid(11), Some(fake::NAMELESS));
    test.show(&[(11, &one), (12, &two)], false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (fake::NAMELESS.into(), two));
    assert!(test.desktop.leaves_alone());
}

#[test]
fn the_picture_of_a_new_mac_with_macos_15_is_like_any_other() {
    let (first, second) = (uuid(11), uuid(12));
    let pictures = [&first, &second].map(|desktop| (1, desktop.as_str(), Some(MAC_PICTURE)));
    let mut test = Fixture::new(&[screen(1, 1, true, &[11, 12])], &pictures);
    fake::sequoia();
    let (item, other) = (test.picture(Visibility::Public), test.still());
    test.show(&[(11, &item.path), (12, &other)], false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (item.path.clone(), other.clone()));
    assert!(!test.desktop.leaves_alone());
    // It is back as soon as macOS says so, and nothing holds the removed wallpaper any more.
    test.store.dismiss(&[item.id], &[(&item, Visibility::Public)]).unwrap();
    test.desktop.revert(test.mtm, &[target(11)]);
    test.settle();
    test.sweep();
    assert_eq!((shown(11), shown(12)), (MAC_PICTURE.into(), other.clone()));
    assert!(!Path::new(&item.path).exists());
    test.quit();
    assert_eq!((shown(11), shown(12)), (MAC_PICTURE.into(), MAC_PICTURE.into()));
    assert_eq!((test.written(), test.held()), (0, 0));
    // The next start finds it like the first one.
    test.show(&[(11, &other)], false);
    test.settle();
    assert_eq!(shown(11), other);
}

#[test]
fn a_given_up_wallpaper_makes_room_also_when_its_desktop_loses_the_new_one_at_once() {
    let mut test = moving();
    let one = test.still();
    fake::hold(true);
    test.show(&[(11, &one), (12, &one)], false);
    test.desktop.replace_nameless();
    test.show(&[(11, &one), (12, &one)], false);
    test.desktop.revert(test.mtm, &[target(11)]);
    fake::hold(false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (MAC_PICTURE.into(), one));
    test.quit();
    assert_eq!((shown(11), shown(12)), (MAC_PICTURE.into(), "/b.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_moving_wallpaper_chosen_since_stays() {
    let mut test = alone();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    fake::choose(1, &uuid(11), Some(fake::NAMELESS));
    test.show(&[(11, &two), (12, &two)], false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (fake::NAMELESS.into(), two.clone()));
    assert!(test.desktop.leaves_alone());
    // The user gives it up after all. The picture from before is known.
    test.desktop.replace_nameless();
    test.show(&[(11, &two), (12, &two)], false);
    test.settle();
    assert_eq!(shown(11), two);
    fake::choose(1, &uuid(11), Some(fake::NAMELESS));
    test.quit();
    assert_eq!((shown(11), shown(12)), (fake::NAMELESS.into(), "/b.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_moving_wallpaper_chosen_while_ours_was_drawn_stays_too() {
    let mut test = alone();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    fake::choose(1, &uuid(11), Some(fake::NAMELESS));
    let drawn = BTreeMap::from([(uuid(11), two.clone()), (uuid(12), two.clone())]);
    test.desktop.update(test.mtm, &test.desktop.native_targets(), &drawn, false);
    test.settle();
    assert_eq!((shown(11), shown(12)), (fake::NAMELESS.into(), two));
    assert!(test.desktop.leaves_alone());
}

#[test]
fn a_picture_chosen_since_also_stays_when_the_desktop_loses_its_wallpaper() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    fake::choose(1, &uuid(11), Some("/new.jpg"));
    fake::choose(1, &uuid(12), Some(fake::NAMELESS));
    let sent = fake::lose(0);
    test.desktop.revert(test.mtm, &[target(11), target(12)]);
    assert_eq!((shown(11), shown(12)), ("/new.jpg".into(), fake::NAMELESS.into()));
    test.quit();
    assert_eq!((shown(11), shown(12)), ("/new.jpg".into(), fake::NAMELESS.into()));
    assert_eq!((fake::lose(0), test.written(), test.held()), (sent, 0, 0));
}

#[test]
fn an_original_that_gets_lost_is_sent_again() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    let sent = fake::lose(1);
    test.desktop.revert(test.mtm, &[target(11)]);
    assert!(!test.desktop.settled());
    test.desktop.revert(test.mtm, &[target(11)]);
    assert_eq!(fake::lose(1), sent + 1, "one at a time");
    test.settle();
    assert_eq!((shown(11), shown(12), test.held()), ("/a.jpg".into(), one.clone(), 1));
    // Nobody is asked for ever, and the next change of the desktops tries again.
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    let sent = fake::lose(usize::MAX);
    test.desktop.revert(test.mtm, &[target(11)]);
    test.settle();
    assert_eq!((fake::lose(0) - sent, shown(11)), (usize::from(TRIES), one.clone()));
    test.desktop.revert(test.mtm, &[target(11)]);
    test.settle();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), one));
}

#[test]
fn a_wallpaper_taken_back_while_it_is_on_its_way_does_not_stay() {
    let mut test = alone();
    let one = test.still();
    fake::hold(true);
    test.show(&[(11, &one)], false);
    fake::lose(1);
    test.desktop.revert(test.mtm, &[target(11)]);
    test.desktop.verify_tick(test.mtm);
    assert!(!test.desktop.settled(), "the desktop only looks as if it was over");
    fake::hold(false);
    test.settle();
    assert_eq!(shown(11), "/a.jpg");
}

#[test]
fn a_wallpaper_removed_from_the_library_leaves_the_desktop_and_then_the_disk() {
    let mut test = alone();
    let (item, other) = (test.picture(Visibility::Public), test.still());
    test.show(&[(11, &item.path), (12, &other)], false);
    test.settle();
    test.store.dismiss(&[item.id], &[(&item, Visibility::Public)]).unwrap();
    test.sweep();
    assert!(Path::new(&item.path).exists(), "macOS shows the file itself");
    test.desktop.revert(test.mtm, &[target(11)]);
    test.settle();
    test.sweep();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), other.clone()));
    assert!(!Path::new(&item.path).exists() && Path::new(&other).exists());
    test.quit();
    assert_eq!((shown(11), shown(12), test.written(), test.held()), ("/a.jpg".into(), "/b.jpg".into(), 0, 0));
}

/// Next to the two desktops of display 1 there is one on display 2.
fn both(primary: u64) -> [DisplayObservation; 2] {
    [screen(1, 1, primary == 1, &[11, 12]), screen(2, 2, primary == 2, &[21])]
}

#[test]
fn with_another_display_the_pictures_of_the_primary_one_stay() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    // macOS gives the new display a copy of what the primary one shows.
    fake::choose(2, &uuid(21), Some(&one));
    let sent = fake::lose(0);
    test.connect(&both(1));
    assert_eq!((shown(11), shown(12), shown(21)), (one.clone(), one.clone(), "/a.jpg".into()));
    test.connect(&both(1));
    test.show(&[(11, &one), (12, &one)], true);
    assert_eq!(fake::lose(0), sent + 1, "only the copy was replaced");
    assert_eq!((test.written(), test.held()), (2, 2));
    fake::choose(2, &uuid(21), Some("/c.jpg"));
    test.quit();
    assert_eq!((shown(11), shown(12), shown(21)), ("/a.jpg".into(), "/b.jpg".into(), "/c.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn when_another_display_becomes_the_primary_one_the_old_one_gets_its_pictures_back() {
    let mut test = alone();
    let one = test.still();
    fake::choose(2, &uuid(21), Some("/c.jpg"));
    test.connect(&both(1));
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    test.connect(&both(2));
    assert_eq!((shown(11), shown(12), shown(21)), ("/a.jpg".into(), "/b.jpg".into(), "/c.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
    test.show(&[(21, &one)], false);
    test.settle();
    assert_eq!((shown(11), shown(21)), ("/a.jpg".into(), one));
    test.quit();
    assert_eq!((shown(21), test.written(), test.held()), ("/c.jpg".into(), 0, 0));
}

#[test]
fn a_desktop_that_comes_from_a_display_that_is_gone_starts_anew() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    fake::choose(2, &uuid(12), Some(&one));
    fake::choose(2, &uuid(21), Some("/c.jpg"));
    test.connect(&[screen(2, 2, true, &[21, 12])]);
    let moved = || fake::shown(2, &uuid(12)).unwrap();
    assert_eq!((moved(), shown(21)), ("/b.jpg".into(), "/c.jpg".into()));
    test.show(&[(21, &one), (12, &one)], false);
    test.settle();
    assert_eq!((moved(), shown(21)), (one.clone(), one));
    test.quit();
    assert_eq!((moved(), shown(21)), ("/b.jpg".into(), "/c.jpg".into()));
    assert_eq!((test.written(), test.held()), (1, 1), "the first desktop is on the display that is away");
}

#[test]
fn the_first_desktop_gets_its_picture_back_after_the_lid_was_closed_for_a_while() {
    let mut lid = screen(1, 1, true, &[11, 12]);
    topology(&mut lid).spaces[0].raw_uuid.clear();
    let mut closed = screen(2, 2, true, &[21, 11, 12]);
    topology(&mut closed).spaces[1].raw_uuid.clear();
    let other = screen(2, 2, false, &[21]);
    let (second, third) = (uuid(12), uuid(21));
    let pictures = [(1, "", Some("/a.jpg")), (1, &*second, Some("/b.jpg")), (2, &*third, Some("/c.jpg"))];
    let mut test = Fixture::new(&[lid.clone(), other.clone()], &pictures);
    let (one, two) = (test.still(), test.still());
    test.cover(&one);
    // The desktops of the closed display move to the other one, where macOS shows something else on the first of them.
    fake::choose(2, "", Some("/d.jpg"));
    fake::choose(2, &second, Some(&one));
    test.connect(&[closed]);
    test.cover(&two);
    let there = ["", &second, &third].map(|space| fake::shown(2, space).unwrap());
    assert_eq!(there, [&two, &two, &two].map(Clone::clone));
    assert_eq!(fake::shown(1, ""), Some(one));
    test.connect(&[lid, other]);
    test.cover(&two);
    assert_eq!((fake::shown(1, ""), shown(12), shown(21)), (Some(two.clone()), two, "/c.jpg".into()));
    test.quit();
    assert_eq!((fake::shown(1, ""), shown(12), shown(21)), (Some("/a.jpg".into()), "/b.jpg".into(), "/c.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

/// What the two desktops that displays share show on one of them.
fn there(display: u32) -> [String; 2] {
    [11, 12].map(|desktop| fake::shown(display, &uuid(desktop)).unwrap())
}

#[test]
fn displays_that_share_their_desktops_keep_their_own_pictures() {
    let _shared = Sharing::begin();
    let (first, second) = (uuid(11), uuid(12));
    let pictures = [(1, &first, "/a.jpg"), (1, &second, "/b.jpg"), (2, &first, "/c.jpg"), (2, &second, "/d.jpg")];
    let pictures = pictures.map(|(display, space, picture)| (display, space.as_str(), Some(picture)));
    let [lid, other, closed] =
        [(1, true), (2, false), (2, true)].map(|(one, primary)| screen(one.into(), one, primary, &[11, 12]));
    let mut test = Fixture::new(&[lid.clone(), other.clone()], &pictures);
    let (one, two) = (test.still(), test.still());
    test.cover(&one);
    assert_eq!((there(1), there(2)), ([one.clone(), one.clone()], ["/c.jpg", "/d.jpg"].map(String::from)));
    test.connect(&[closed]);
    test.cover(&two);
    assert_eq!((there(1), there(2)), ([one.clone(), one], [two.clone(), two.clone()]));
    test.connect(&[lid, other]);
    test.cover(&two);
    assert_eq!((there(1), there(2)), ([two.clone(), two], ["/c.jpg", "/d.jpg"].map(String::from)));
    test.quit();
    assert_eq!((there(1), there(2)), (["/a.jpg", "/b.jpg"].map(String::from), ["/c.jpg", "/d.jpg"].map(String::from)));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_new_display_that_shares_the_desktops_keeps_no_picture_of_ours() {
    let _shared = Sharing::begin();
    let mut test = alone();
    let (one, two) = (test.still(), test.still());
    test.show(&[(11, &one), (12, &two)], false);
    test.settle();
    fake::choose(2, &uuid(11), Some(&one));
    fake::choose(2, &uuid(12), Some(&two));
    let both = [screen(1, 1, true, &[11, 12]), screen(2, 2, false, &[11, 12])];
    test.connect(&both);
    assert_eq!((there(1), there(2)), ([one, two.clone()], ["/a.jpg", "/b.jpg"].map(String::from)));
    // One more desktop, and macOS copies again. This time LiveWall hears of it at the end only.
    fake::choose(2, &uuid(12), Some(&two));
    test.quit();
    assert_eq!((there(1), there(2)), (["/a.jpg", "/b.jpg"].map(String::from), ["/a.jpg", "/b.jpg"].map(String::from)));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn a_display_that_does_not_take_its_picture_back_is_not_asked_again_and_again() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    fake::choose(2, &uuid(21), Some(&one));
    let before = fake::lose(usize::MAX);
    test.connect(&both(1));
    let sent = fake::lose(usize::MAX);
    assert!(sent > before);
    test.connect(&both(1));
    assert_eq!(fake::lose(0), sent, "every change of the desktop would wait for it");
    test.quit();
    assert_eq!((shown(11), shown(12), shown(21)), ("/a.jpg".into(), "/b.jpg".into(), "/a.jpg".into()));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn nobody_waits_for_a_desktop_that_was_removed() {
    let mut test = alone();
    let one = test.still();
    test.show(&[(11, &one), (12, &one)], false);
    test.settle();
    let sent = fake::lose(0);
    test.connect(&[screen(1, 1, true, &[11])]);
    assert_eq!((shown(11), shown(12)), (one.clone(), one), "nobody sees a desktop that is gone");
    assert_eq!((fake::lose(0), test.written(), test.held()), (sent, 1, 1));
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
    fake::choose(3, &uuid(11), fake::shown(1, &uuid(11)).as_deref());
    fake::choose(3, &uuid(12), Some("/own.jpg"));
    test.connect(&[screen(1, 3, true, &[11, 12])]);
    assert_eq!(fake::shown(3, &uuid(11)).as_deref(), Some("/a.jpg"));
    assert_eq!(fake::shown(3, &uuid(12)).as_deref(), Some("/own.jpg"));
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn what_a_crash_of_the_last_version_left_is_put_right() {
    let mut test = alone();
    let old = test.paths.stills_dir().join("old.png").to_string_lossy().into_owned();
    let config = |path: &str| ffi::encode(&ffi::still_config(path)).unwrap();
    let original = |space: &str, path: &str| serde_json::json!({"space":space,"display_id":1,"config":config(path),"url":path,"taken_at":"2026-01-01T00:00:00Z"});
    let (first, second) = (String::new(), uuid(12));
    test.store
        .save_swap(&serde_json::json!({"v":1,"mode":"per-space","surfaces":{
            first.as_str(): original(&first, "/a.jpg"), second.as_str(): original(&second, "/b.jpg")
        }}))
        .unwrap();
    for space in [first.as_str(), second.as_str(), uuid(13).as_str()] {
        fake::choose(1, space, Some(&old));
    }
    let mut display = screen(1, 1, true, &[11, 12, 13]);
    topology(&mut display).spaces[0].raw_uuid.clear();
    test.desktop.recover();
    test.connect(&[display]);
    assert_eq!(fake::shown(1, "").as_deref(), Some("/a.jpg"), "the first desktop has no name");
    assert_eq!((shown(12), shown(13)), ("/b.jpg".into(), "/a.jpg".into()), "the third one was never written down");
    assert_eq!(test.written(), 0);
}

#[test]
fn what_the_last_version_left_on_desktops_the_displays_shared_is_put_right() {
    let mut test = alone();
    let old = test.paths.stills_dir().join("old.png").to_string_lossy().into_owned();
    // It knew only the desktop in front and gave it no name.
    test.store
        .save_swap(&serde_json::json!({"v":1,"mode":"screen","surfaces":{
            "*": {"space":"*","display_id":7,"config":null,"url":"/a.jpg","taken_at":"2026-01-01T00:00:00Z"}
        }}))
        .unwrap();
    for desktop in [11, 12] {
        fake::choose(1, &uuid(desktop), Some(&old));
    }
    fake::choose(1, &uuid(13), Some("/own.jpg"));
    test.desktop.recover();
    test.connect(&[screen(1, 1, true, &[11, 12, 13])]);
    assert_eq!((shown(11), shown(12), shown(13)), ("/a.jpg".into(), "/a.jpg".into(), "/own.jpg".into()));
    assert_eq!(test.written(), 0);
    // From now on every desktop has a picture of its own.
    let one = test.still();
    test.show(&[(12, &one)], false);
    test.settle();
    assert_eq!((shown(11), shown(12), shown(13)), ("/a.jpg".into(), one, "/own.jpg".into()));
    test.quit();
    assert_eq!((shown(12), test.written(), test.held()), ("/a.jpg".into(), 0, 0));
}

#[test]
fn a_wallpaper_the_last_version_knew_nothing_about_gives_way_to_the_picture_of_every_mac() {
    let mut test = alone();
    let old = test.paths.stills_dir().join("old.png").to_string_lossy().into_owned();
    let nothing = ffi::encode(&objc2_core_foundation::CFDictionary::from_slices(&[], &[])).unwrap();
    let space = uuid(11);
    test.store
        .save_swap(&serde_json::json!({"v":1,"mode":"per-space","surfaces":{
            space.as_str(): {"space":space,"display_id":1,"config":nothing,"url":null,"taken_at":"2026-01-01T00:00:00Z"}
        }}))
        .unwrap();
    fake::choose(1, &space, Some(&old));
    test.desktop.recover();
    test.connect(&[screen(1, 1, true, &[11, 12])]);
    assert_eq!((shown(11), shown(12)), (MAC_PICTURE.into(), "/b.jpg".into()));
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
    test.shared.show(&[screen(1, 1, true, &[11])]);
    test.desktop.release_removed(&test.live.look(test.mtm).unwrap());
    assert_eq!(test.held(), 1);
}

#[test]
fn a_display_that_is_away_does_not_hold_a_wallpaper_either() {
    let mut test = alone();
    let (item, other) = (test.picture(Visibility::Public), test.still());
    test.show(&[(11, &item.path), (12, &other)], false);
    test.settle();
    let leave = |test: &Fixture| test.desktop.release_away(&test.live.look(test.mtm).unwrap(), &[item.id]);
    leave(&test);
    assert!(test.store.prepare_privacy(&[item.id], None).is_err(), "the display is here");
    test.connect(&[screen(2, 2, true, &[21])]);
    leave(&test);
    assert_eq!(test.held(), 1, "the other wallpaper stays where it is");
    test.store.dismiss(&[item.id], &[(&item, Visibility::Public)]).unwrap();
    test.sweep();
    assert!(!Path::new(&item.path).exists());
    // The display comes back with the name of a file that is gone.
    test.connect(&[screen(1, 1, true, &[11, 12])]);
    test.desktop.revert(test.mtm, &[target(11)]);
    test.settle();
    assert_eq!((shown(11), shown(12)), ("/a.jpg".into(), other));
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

#[test]
fn unchanged_desktops_issue_no_setters_or_writes_and_reads_scale_with_the_count() {
    for count in [0_u64, 1, 100] {
        let ids: Vec<_> = (1..=count.max(1)).map(|n| 100 + n).collect();
        let spaces: Vec<_> = ids.iter().copied().map(uuid).collect();
        let shown: Vec<_> = spaces.iter().map(|space| (1, space.as_str(), Some("/original.jpg"))).collect();
        let mut test = Fixture::new(&[screen(1, 1, true, &ids)], &shown);
        fake::immediate();
        let still = test.still();
        let assigned: Vec<_> =
            ids.iter().take(usize::try_from(count).unwrap()).map(|id| (*id, still.as_str())).collect();
        let n = assigned.len();
        let (reads, sets) = fake::calls();
        let writes = artifacts::write_count();
        test.show(&assigned, false);
        test.desktop.verify_tick(test.mtm);
        assert_eq!(fake::calls().1 - sets, n);
        assert!(fake::calls().0 - reads <= 6 * n + 2);
        // Original manifest (once), one lease intent and one confirmation for each changed desktop.
        assert_eq!(artifacts::write_count() - writes, 2 * n + usize::from(n != 0));
        let (reads, sets) = fake::calls();
        let writes = artifacts::write_count();
        test.show(&assigned, false);
        assert_eq!(fake::calls().1, sets);
        assert_eq!(artifacts::write_count(), writes);
        assert!(fake::calls().0 - reads <= 2 * n + 1);
    }
}

#[test]
fn generated_desktop_changes_preserve_the_users_last_picture_through_quit_and_restart() {
    let seed: u32 = std::env::var("LIVEWALL_QA_SEED").map_or(0x9be4_2131, |s| s.parse().unwrap());
    assert_ne!(seed, 0);
    println!("Desktop replay: LIVEWALL_QA_SEED={seed}");
    let mut random = seed;
    let mut test = alone();
    fake::immediate();
    let (a, b) = (test.still(), test.still());
    let mut originals = ["/a.jpg".to_owned(), "/b.jpg".to_owned()];
    let private = test.still_for(Visibility::Private);
    for step in 0..96 {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        let index = usize::from(random & 1 != 0);
        let id = 11 + index as u64;
        match (random >> 8) % 10 {
            0 | 1 => {
                let path = if random & 8 == 0 { &a } else { &b };
                test.show(&[(id, path)], false);
                test.desktop.verify_tick(test.mtm);
            }
            2 => {
                originals[index] = format!("/chosen-{step}.jpg");
                fake::choose(1, &uuid(id), Some(&originals[index]));
            }
            3 => test.desktop.revert(test.mtm, &[target(id)]),
            4 => {
                test.quit();
                assert_eq!([shown(11), shown(12)], originals, "seed={seed} step={step}");
                assert_eq!((test.written(), test.held()), (0, 0), "seed={seed} step={step}");
            }
            5 => {
                // Restart the controller with the same on-disk ledger and the same fake OS.
                test.desktop = Fixture::desktop(test.desktop.api, &test.paths, &test.store);
                test.desktop.recover();
                test.connect(&[screen(1, 1, true, &[11, 12])]);
                assert_eq!([shown(11), shown(12)], originals, "seed={seed} step={step}");
            }
            6 => {
                test.connect(&both(2));
                assert_eq!([shown(11), shown(12)], originals, "seed={seed} step={step}");
                test.connect(&[screen(1, 1, true, &[11, 12])]);
            }
            7 => {
                let prior = shown(id);
                test.show(&[(id, &private)], false);
                assert_eq!(shown(id), prior, "private handoff, seed={seed} step={step}");
            }
            8 => {
                fake::lose(1);
                test.show(&[(id, &b)], false);
                fake::lose(0);
                test.desktop = Fixture::desktop(test.desktop.api, &test.paths, &test.store);
                test.desktop.recover();
                test.connect(&[screen(1, 1, true, &[11, 12])]);
                assert_eq!([shown(11), shown(12)], originals, "lost handoff, seed={seed} step={step}");
            }
            _ => {
                // Stall a delivery and explicitly advance the fake rather than waiting on a timer.
                fake::hold(true);
                test.show(&[(id, &a)], false);
                fake::deliver_now();
                fake::hold(false);
                test.desktop.verify_tick(test.mtm);
            }
        }
        assert!(shown(11) != private && shown(12) != private, "seed={seed} step={step}");
    }
    test.quit();
    assert_eq!([shown(11), shown(12)], originals, "seed={seed}");
    assert_eq!((test.written(), test.held()), (0, 0));
}

#[test]
fn removing_a_pending_wallpaper_keeps_the_picture_just_chosen_in_system_settings() {
    for late_delivery in [false, true] {
        let mut test = alone();
        fake::immediate();
        fake::hold(true);
        if !late_delivery {
            fake::lose(1);
        }
        let picture = test.still();
        test.show(&[(11, &picture)], false);
        fake::choose(1, &uuid(11), Some("/new-choice.jpg"));
        test.desktop.revert(test.mtm, &[target(11)]);
        fake::deliver_now();
        fake::hold(false);
        test.settle();
        test.quit();
        assert_eq!(shown(11), "/new-choice.jpg");
        assert_eq!((test.written(), test.held()), (0, 0));
    }
}

#[test]
fn a_late_retry_yields_to_a_users_choice_and_preserves_it_if_the_old_request_still_lands() {
    for late_delivery in [false, true] {
        let mut test = alone();
        fake::immediate();
        fake::hold(true);
        if !late_delivery {
            fake::lose(1);
        }
        let picture = test.still();
        test.show(&[(11, &picture)], false);
        fake::choose(1, &uuid(11), Some("/chosen-while-pending.jpg"));
        let sends = fake::calls().1;
        test.desktop.pending.get_mut(&uuid(11)).unwrap().sent = Instant::now().checked_sub(RESEND).unwrap();
        test.desktop.verify_tick(test.mtm);
        assert_eq!(fake::calls().1, sends, "do not retry over the user's choice");
        assert!(!test.desktop.settled(), "the previous setter might still land during Quit");
        assert_eq!(shown(11), "/chosen-while-pending.jpg");
        fake::deliver_now();
        fake::hold(false);
        test.quit();
        assert_eq!(shown(11), "/chosen-while-pending.jpg");
        assert_eq!((test.written(), test.held()), (0, 0));
    }
}

#[test]
fn restart_at_each_native_handoff_boundary_sees_a_precrash_setter_that_lands_after_the_first_read() {
    for completed in 0..=5 {
        let mut test = alone();
        fake::immediate();
        fake::hold(true);
        let still = test.still();
        let target = target(11);
        if completed >= 1 {
            assert!(test.desktop.capture(test.mtm, std::slice::from_ref(&target)));
        }
        if completed >= 2 {
            assert!(test.desktop.begin_lease(&target, Some(still.clone()), Some(still.clone())));
        }
        if completed >= 3 {
            assert!(test.desktop.api.set(1, &ffi::still_config(&still), &target.space));
        }
        if completed >= 4 {
            fake::deliver_now();
        }
        if completed >= 5 {
            test.desktop.observe_leases(test.mtm);
        }

        test.desktop = Fixture::desktop(test.desktop.api, &test.paths, &test.store);
        test.desktop.recover();
        test.desktop.set_native_gate(test.live.native_gate());
        let looks = Cell::new(0);
        let (live, mtm) = (&test.live, test.mtm);
        test.desktop.restore(mtm, || {
            looks.set(looks.get() + 1);
            if looks.get() == 2 {
                fake::deliver_now();
                fake::hold(false);
            }
            live.look(mtm)
        });
        fake::deliver_now();
        assert_eq!(shown(11), "/a.jpg", "completed steps={completed}");
        assert_eq!((test.written(), test.held()), (0, 0), "completed steps={completed}");
    }
}
