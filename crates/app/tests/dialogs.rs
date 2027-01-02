//! Dialogs are as large as what they ask for, and no key deletes anything. Views need the main thread, which ordinary
//! tests do not get.

use livewall::ui::{
    add_cancel, add_removal, fill, keeps_its_button, playlist_editor_room, repaint, waits_after_removal,
};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSAlert, NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSColor};
use objc2_core_graphics::CGColor;
use objc2_quartz_core::CALayer;

fn main() {
    let mtm = MainThreadMarker::new().expect("main thread");
    livewall::check_detached_view(mtm);
    livewall::check_forgetting(mtm);
    livewall::check_first_picture(mtm);
    nothing_is_deleted_by_return(mtm);
    layers_follow_light_and_dark(mtm);
    let room = playlist_editor_room(mtm);
    assert!(room.width >= 520.0 && room.height >= 360.0, "the settings of a playlist are not visible: {room:?}");
    assert!(!waits_after_removal(mtm), "no shortcut works until the next start");
    assert!(keeps_its_button(mtm), "the button of a tile is not where its picture is");
    println!("dialogs: ok");
}

fn layers_follow_light_and_dark(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let layer = CALayer::new();
    let wear = |name| app.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    let first = || unsafe { *CGColor::components(layer.backgroundColor().as_deref()) };
    wear(unsafe { NSAppearanceNameAqua });
    fill(mtm, &layer, &NSColor::labelColor());
    assert!(first() < 0.5, "black on light");
    wear(unsafe { NSAppearanceNameDarkAqua });
    assert!(first() < 0.5, "a layer does not change by itself");
    repaint(mtm);
    assert!(first() > 0.5, "white on dark");
    app.setAppearance(None);
}

fn nothing_is_deleted_by_return(mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    add_removal(&alert, "Delete");
    add_cancel(&alert);
    alert.layout();
    let keys: Vec<_> = alert.buttons().iter().map(|button| button.keyEquivalent().to_string()).collect();
    assert_eq!(keys, ["", "\u{1b}"]);
}
