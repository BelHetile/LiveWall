//! Independent static baseline App policy oracle. Synthetic persisted model
//! fields and readiness facts only; no App, renderer, native source or setter.
use serde_json::json;
use uuid::Uuid;

use crate::model::{
    Assignment, Availability, FileTime, Folder, Item, ItemKind, Library, LockAssignment, MediaStorage,
    SourceFingerprint, SourceIdentity,
};

use super::{PlanFacts, plan_allowed, quiet_placement, target_allowed};

fn fixture_item() -> Item {
    serde_json::from_value(json!({
        "id":Uuid::from_u128(17), "kind":"image", "title":"Synthetic still",
        "path":"/fixture/managed/17.png", "added_at":"1970-01-01T00:00:00Z"
    }))
    .unwrap()
}

fn external_storage() -> MediaStorage {
    MediaStorage::ExternalReference {
        fingerprint: SourceFingerprint {
            identity: SourceIdentity {
                volume: None,
                device: 1,
                inode: 2,
                birth: Some(FileTime { seconds: 3, nanoseconds: 4 }),
            },
            size: 5,
            modified: FileTime { seconds: 6, nanoseconds: 7 },
        },
    }
}

#[derive(Clone, Copy)]
enum FolderKind {
    Unfiled,
    Public,
    HiddenPublic,
    Locked,
    LockedHidden,
}

impl FolderKind {
    fn locked(self) -> bool {
        matches!(self, Self::Locked | Self::LockedHidden)
    }
    fn folder(self) -> Option<Folder> {
        if matches!(self, Self::Unfiled) {
            return None;
        }
        Some(Folder {
            id: Uuid::from_u128(18),
            name: "Synthetic folder".into(),
            icon: None,
            locked: self.locked(),
            hidden: matches!(self, Self::HiddenPublic | Self::LockedHidden),
        })
    }
}

#[test]
fn static_baseline_target_admission_matrix_excludes_every_private_reference_and_nonstill() {
    for kind in [ItemKind::Image, ItemKind::Video, ItemKind::Gif, ItemKind::Scene, ItemKind::Web] {
        for (availability, available) in
            [(Availability::Unknown, true), (Availability::Available, true), (Availability::Unavailable, false)]
        {
            for external in [false, true] {
                for playable in [false, true] {
                    for folder_kind in [
                        FolderKind::Unfiled,
                        FolderKind::Public,
                        FolderKind::HiddenPublic,
                        FolderKind::Locked,
                        FolderKind::LockedHidden,
                    ] {
                        let mut item = fixture_item();
                        item.kind = kind;
                        item.availability = availability;
                        item.playable = playable;
                        if external {
                            item.storage = external_storage();
                        }
                        let mut library = Library::default();
                        if let Some(folder) = folder_kind.folder() {
                            item.folder = Some(folder.id);
                            library.folders.push(folder);
                        }
                        let id = item.id;
                        library.items.push(item);
                        let expected =
                            kind == ItemKind::Image && !external && playable && available && !folder_kind.locked();
                        assert_eq!(target_allowed(&library, id), expected);
                        assert!(!target_allowed(&library, Uuid::nil()));
                        assert!(!target_allowed(&library, Uuid::from_u128(19)));
                    }
                }
            }
        }
    }
}

fn with_placement(active: u8, passive: u8) -> Library {
    let mut library = Library::default();
    let item = Uuid::from_u128(17);
    let playlist = Uuid::from_u128(18);
    let lock = LockAssignment { item, time: 0.0 };
    let placement = &mut library.placement;
    if active & 1 != 0 {
        placement.default.item = Some(item);
    }
    if active & 2 != 0 {
        placement.default.playlist = Some(playlist);
    }
    if active & 4 != 0 {
        placement.spaces.entry("fixture-active-item".into()).or_default().item = Some(item);
    }
    if active & 8 != 0 {
        placement.spaces.entry("fixture-active-playlist".into()).or_default().playlist = Some(playlist);
    }
    if active & 16 != 0 {
        placement.lock = Some(lock);
    }
    if active & 32 != 0 {
        placement.shortcut_back = Some(item);
    }
    if active & 64 != 0 {
        placement.shortcut_lock_back = Some(lock);
    }
    if passive & 1 != 0 {
        placement.safe_default = Some(item);
    }
    if passive & 2 != 0 {
        placement.safe.insert("fixture-history".into(), item);
    }
    if passive & 4 != 0 {
        placement.default.geometry_override = Some(proto::Geometry::default());
        placement.spaces.insert(
            "fixture-unbound".into(),
            Assignment { geometry_override: Some(proto::Geometry::default()), ..Assignment::default() },
        );
        placement.spaces.insert("fixture-empty".into(), Assignment::default());
    }
    library
}

#[test]
fn quiet_placement_uses_raw_assignments_not_resolved_or_safe_history() {
    // Include stale synthetic IDs intentionally. A persisted desktop assignment
    // disqualifies the lane even if missing/unresolved. Local Lock intent and
    // historical local shortcut data do not establish native takeover.
    for active in 0..128 {
        for passive in 0..8 {
            let library = with_placement(active, passive);
            let desktop_active = active & (1 | 2 | 4 | 8 | 32);
            assert_eq!(quiet_placement(&library), desktop_active == 0, "active={active:#09b} passive={passive:#05b}");
        }
    }
    let mut unassigned = Library::default();
    unassigned.items.push(fixture_item());
    assert!(quiet_placement(&unassigned));
}

#[test]
fn static_baseline_requires_every_readiness_fact_for_every_combination() {
    for bits in 0_u8..64 {
        let facts = PlanFacts {
            enabled: bits & 1 != 0,
            native: bits & 2 != 0,
            awake_single: bits & 4 != 0,
            clean_idle: bits & 8 != 0,
            quiet: bits & 16 != 0,
            lease_free: bits & 32 != 0,
        };
        assert_eq!(plan_allowed(facts), bits == 63, "prerequisite mask={bits:#08b}");
    }
    assert!(!plan_allowed(PlanFacts::default()));
}
