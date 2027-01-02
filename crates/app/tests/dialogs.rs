//! Dialogs are as large as what they ask for, and no key deletes anything. Views need the main thread, which ordinary
//! tests do not get.

use livewall::ui::{add_cancel, add_removal, playlist_editor_room};
use objc2::MainThreadMarker;
use objc2_app_kit::NSAlert;

fn main() {
    let mtm = MainThreadMarker::new().expect("main thread");
    livewall::check_detached_view(mtm);
    nothing_is_deleted_by_return(mtm);
    let room = playlist_editor_room(mtm);
    assert!(room.width >= 520.0 && room.height >= 360.0, "the settings of a playlist are not visible: {room:?}");
    println!("dialogs: ok");
}

fn nothing_is_deleted_by_return(mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    add_removal(&alert, "Delete");
    add_cancel(&alert);
    alert.layout();
    let keys: Vec<_> = alert.buttons().iter().map(|button| button.keyEquivalent().to_string()).collect();
    assert_eq!(keys, ["", "\u{1b}"]);
}
