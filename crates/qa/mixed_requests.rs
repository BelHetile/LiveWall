//! Model-level command sequences against the same manifest operations used at dispatch.
//! Synthetic records only; no native UI, legacy user profile or media files.
use super::{Assignment, ItemId, Library, PlaylistEdit, Uuid, id, item, target};
use std::collections::{BTreeMap, BTreeSet};

type Cursor = (Option<ItemId>, Option<Uuid>);

struct Expected {
    // All current item IDs; true means in the only folder.
    items: BTreeMap<ItemId, bool>,
    locked: bool,
    playlist: Option<Uuid>,
    members: Vec<ItemId>,
    rows: [Cursor; 2],
}

impl Expected {
    fn check(&self, lib: &Library, folder: Uuid, seed: u32, step: usize) {
        let checkpoint = || format!("seed={seed} step={step}");
        let all: BTreeSet<_> = lib.items.iter().map(|it| it.id).collect();
        assert_eq!(all, self.items.keys().copied().collect(), "{}", checkpoint());
        assert_eq!(lib.folders.len(), 1);
        assert!(lib.has_folder(folder));
        assert_eq!(lib.folders[0].locked, self.locked);
        for it in &lib.items {
            let in_folder = self.items[&it.id];
            assert_eq!(it.folder, in_folder.then_some(folder), "{}", checkpoint());
            assert_eq!(lib.is_private(it), in_folder && self.locked);
        }
        assert_eq!(lib.playlists.len(), usize::from(self.playlist.is_some()));
        if let Some(list) = self.playlist {
            let actual = lib.playlist(list).unwrap();
            assert_eq!(actual.items, self.members, "{}", checkpoint());
            assert!(actual.items.iter().all(|i| all.contains(i)));
            assert_eq!(lib.playlist_private(list), self.members.iter().any(|i| self.items[i] && self.locked));
            let public: Vec<_> = self.members.iter().copied().filter(|i| !self.locked || !self.items[i]).collect();
            assert_eq!(lib.playlist_eligible(list, false), public, "{}", checkpoint());
            assert_eq!(lib.playlist_eligible(list, true), self.members);
        }
        for (i, row) in self.rows.iter().enumerate() {
            let target = target(90, 91 + u128::try_from(i).unwrap());
            let actual = lib.placement.display_targets.assignment(&target).cloned().unwrap_or_default();
            assert_eq!((actual.item, actual.playlist), *row, "{}", checkpoint());
            assert!(actual.item.is_none_or(|id| all.contains(&id)));
            assert!(actual.playlist.is_none_or(|id| Some(id) == self.playlist));
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn mixed_requests_restart_after_every_step_match_independent_references() {
    let seed = std::env::var("LIVEWALL_QA_SEED").map_or(0x7118_543c, |s| s.parse::<u32>().unwrap());
    assert_ne!(seed, 0);
    eprintln!("LIVEWALL_QA_SEED={seed}");
    let mut word = seed;
    let mut random = |bound: u32| {
        word ^= word << 13;
        word ^= word >> 17;
        word ^= word << 5;
        word % bound
    };
    let mut lib = Library { items: (1..=16).map(item).collect(), ..Default::default() };
    let mut folder = lib.create_folder("Group".into());
    let mut expected = Expected {
        items: (1..=16).map(|i| (id(i), false)).collect(),
        locked: false,
        playlist: None,
        members: Vec::new(),
        rows: [(None, None); 2],
    };
    for step in 0..768 {
        let a = u128::from(random(16) + 1);
        let picked = id(a);
        let slot = usize::try_from(random(2)).unwrap();
        let scoped = target(90, 91 + u128::try_from(slot).unwrap());
        let present = expected.items.contains_key(&picked);
        match random(10) {
            0 if present => {
                let into = random(2) == 1;
                assert_eq!(lib.move_items(&[picked, picked], into.then_some(folder)), 1);
                expected.items.insert(picked, into);
            }
            1 => {
                expected.locked = !expected.locked;
                assert!(lib.set_folder_flags(folder, Some(expected.locked), None));
            }
            2 if present => {
                let value = Assignment { item: Some(picked), ..Default::default() };
                lib.placement.display_targets.set_assignment(&scoped, value).unwrap();
                expected.rows[slot] = (Some(picked), None);
            }
            3 if expected.playlist.is_none() => {
                let members: Vec<_> = expected.items.keys().copied().filter(|_| random(2) == 0).collect();
                let list = lib
                    .create_playlist(PlaylistEdit {
                        name: Some("Sequence".into()),
                        items: Some(members.clone()),
                        ..Default::default()
                    })
                    .unwrap();
                expected.playlist = Some(list);
                expected.members = members;
            }
            4 => {
                if let Some(list) = expected.playlist {
                    lib.delete_playlist(list, None).unwrap();
                    expected.playlist = None;
                    expected.members.clear();
                    for row in &mut expected.rows {
                        row.1 = None;
                    }
                }
            }
            5 => {
                if let Some(list) = expected.playlist {
                    let members: Vec<_> = expected.items.keys().copied().filter(|_| random(3) == 0).collect();
                    lib.edit_playlist(list, None, PlaylistEdit { items: Some(members.clone()), ..Default::default() })
                        .unwrap();
                    for row in &mut expected.rows {
                        if row.1 == Some(list) {
                            row.0 = row.0.filter(|i| members.contains(i));
                        }
                    }
                    expected.members = members;
                }
            }
            6 => {
                if let Some(list) = expected.playlist {
                    let cursor = expected.members.first().copied();
                    let value = Assignment { item: cursor, playlist: Some(list), ..Default::default() };
                    lib.placement.display_targets.set_assignment(&scoped, value).unwrap();
                    expected.rows[slot] = (cursor, Some(list));
                }
            }
            7 if present => {
                lib.remove_items_from_manifest(&[picked, picked]);
                expected.items.remove(&picked);
                expected.members.retain(|i| *i != picked);
                for row in &mut expected.rows {
                    row.0 = row.0.filter(|i| *i != picked);
                }
            }
            7 => {
                lib.items.push(item(a));
                expected.items.insert(picked, false);
            }
            8 => {
                assert!(lib.delete_folder(folder).is_some());
                folder = lib.create_folder("New group".into());
                expected.locked = false;
                for grouped in expected.items.values_mut() {
                    *grouped = false;
                }
            }
            _ => {}
        }
        let bytes = serde_json::to_vec(&lib).unwrap();
        let restored: Library = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(lib, restored, "restart seed={seed} step={step}");
        expected.check(&restored, folder, seed, step);
        lib = restored;
    }
}
