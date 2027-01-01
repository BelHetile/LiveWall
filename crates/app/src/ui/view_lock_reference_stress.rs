//! Pure projected local preview reference demand. This does not claim a native
//! page visibility test; the actual UI caller gates on seen/Desks/recovery.
use super::{Item, Library, Lock, Settings, Target};
use crate::model::{Availability, FileTime, ItemKind, SourceFingerprint, SourceIdentity};
use proto::{FillMode, HotkeyScope};
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

fn fixture(value: u128, reference: bool, availability: Availability) -> Item {
    Item {
        id: Uuid::from_u128(value),
        title: "Synthetic fixture".into(),
        path: PathBuf::from("/fixture/never-opened.png"),
        kind: ItemKind::Image,
        folder: None,
        image: None,
        added: jiff::Timestamp::UNIX_EPOCH,
        settings: Settings { volume: 0.0, muted: true, speed: 1.0, mode: FillMode::Fill, x: 0.0, y: 0.0, zoom: 1.0 },
        modes: BTreeMap::new(),
        changed: false,
        playable: availability == Availability::Available,
        reference,
        availability,
        media_revision: None,
        source_fingerprint: reference.then_some(SourceFingerprint {
            identity: SourceIdentity { volume: None, device: 1, inode: 2, birth: None },
            size: 16,
            modified: FileTime { seconds: 1, nanoseconds: 0 },
        }),
        optimizable: false,
        progress: None,
        width: 320,
        height: 180,
        fps: 0.0,
        codec: None,
        duration: 0.0,
        bytes: 16,
        modified: None,
        hotkey: None,
        hotkey_scope: HotkeyScope::Desktop,
        hotkey_problem: None,
        sound: false,
        properties: BTreeMap::new(),
        problem: None,
    }
}

#[test]
fn only_explicit_projected_local_reference_can_be_requested_by_visible_desks() {
    let mut library = Library::recovery_projection();
    let reference = Uuid::from_u128(1);
    library.items = vec![fixture(1, true, Availability::Unknown), fixture(2, false, Availability::Available)];
    library.assignments.push((Target::All, 0));
    // Follow mode already has the desktop's own source demand. It must not
    // manufacture another local-Lock reference from the current desktop.
    assert!(library.local_lock_reference_id().is_none());
    library.lock_explicit = true;
    // Sealed/invalid local assignment has no visible projected item; never
    // fall back to the public desktop item just because it is available.
    assert!(library.local_lock_reference_id().is_none());
    library.lock = Some(Lock { time: 2.0, image: None });
    library.assignments.push((Target::Lock, 999));
    assert!(library.local_lock_reference_id().is_none());
    let _ = library.assignments.pop();
    library.assignments.push((Target::Lock, 1));
    assert!(library.local_lock_reference_id().is_none(), "managed source needs no reference poll");
    let _ = library.assignments.pop();
    library.assignments.push((Target::Lock, 0));
    for availability in [Availability::Unknown, Availability::Unavailable, Availability::Available] {
        library.items[0].availability = availability;
        assert_eq!(
            library.local_lock_reference_id(),
            Some(reference),
            "visible explicit reference may be validated/recovered"
        );
    }
    library.assignments.retain(|(target, _)| *target != Target::Lock);
    assert!(library.local_lock_reference_id().is_none(), "relocked/removed projection never exposes desired ID");
}
