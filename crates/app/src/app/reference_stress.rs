//! Independent bounded reference completion/availability stress. No App,
//! renderer, actual source file or timer is opened: exercise the exact pure
//! production permit, current-source and observation/coalescing helpers.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use uuid::Uuid;

use super::{ObservationChange, ReferenceKey, ReferenceWork};
use crate::model::{
    Availability, FileTime, Folder, Item, ItemId, Library, MediaStorage, SourceFingerprint, SourceIdentity,
};

const DEFAULT_SEED: u32 = 0x7d26_a913;
const STEPS: usize = 1024;
const CAPACITY: usize = 16;
const VAULT: Uuid = Uuid::from_u128(1);

struct Rng(u32);

impl Rng {
    fn choose(&mut self, len: usize) -> usize {
        assert!(len > 0);
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        usize::try_from(self.0).unwrap() % len
    }
}

fn seed() -> u32 {
    let seed = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(seed, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("reference completion property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

fn item_id(index: usize) -> ItemId {
    Uuid::from_u128(u128::try_from(index + 100).unwrap())
}

fn fingerprint(index: usize, generation: usize) -> SourceFingerprint {
    SourceFingerprint {
        identity: SourceIdentity {
            volume: None,
            device: 19,
            inode: u64::try_from(index + generation * 10_000 + 1).unwrap(),
            birth: None,
        },
        size: u64::try_from(400 + index % 129).unwrap(),
        modified: FileTime { seconds: i64::try_from(generation + 1).unwrap(), nanoseconds: 123 },
    }
}

fn item(index: usize, generation: usize) -> Item {
    let id = item_id(index);
    let mut row: Item = serde_json::from_value(json!({
        "id":id, "kind":"image","path":format!("/fixture/ref-{index}-{generation}.png"),
        "title":format!("Fixture {index}"),"added_at":"1970-01-01T00:00:00Z"
    }))
    .unwrap();
    // Deliberately include forged external references in a sealed folder;
    // those bytes/metadata must never be treated as a current public source.
    if index < 24 || !index.is_multiple_of(5) {
        row.storage = MediaStorage::ExternalReference { fingerprint: fingerprint(index, generation) };
    }
    if index >= 24 && index.is_multiple_of(11) {
        row.folder = Some(VAULT);
    }
    row.availability = if index.is_multiple_of(3) { Availability::Unknown } else { Availability::Available };
    row
}

fn library(count: usize) -> Library {
    Library {
        items: (0..count).map(|index| item(index, 0)).collect(),
        folders: vec![Folder { id: VAULT, name: "Synthetic vault".into(), icon: None, locked: true, hidden: true }],
        ..Library::default()
    }
}

#[derive(Default)]
struct Oracle {
    pending: BTreeMap<ItemId, ReferenceKey>,
    cooldown: BTreeSet<ItemId>,
    invalidated: BTreeSet<ItemId>,
    changed: BTreeSet<ItemId>,
    queued: bool,
    completed: Vec<ReferenceKey>,
    serial: usize,
}

impl Oracle {
    fn key(&mut self, row: &Item, seed: u32, count: usize) -> Option<ReferenceKey> {
        let mut key = ReferenceKey::capture(row)?;
        self.serial += 1;
        // Real source snapshot from capture; injected unique deterministic
        // attempt identity independent of production random UUID generation.
        key.attempt = Uuid::from_u128(
            (u128::from(seed) << 64) | (u128::try_from(count).unwrap() << 32) | u128::try_from(self.serial).unwrap(),
        );
        Some(key)
    }

    fn assert_state(&self, work: &ReferenceWork, count: usize, step: usize) {
        let pending: BTreeMap<_, _> = work.pending.borrow().iter().map(|(id, attempt)| (*id, *attempt)).collect();
        let wanted: BTreeMap<_, _> = self.pending.iter().map(|(id, key)| (*id, key.attempt)).collect();
        assert_eq!(pending, wanted, "permit identity at {count}/{step}");
        assert!(pending.len() <= CAPACITY);
        assert_eq!(work.checked.borrow().keys().copied().collect::<BTreeSet<_>>(), self.cooldown);
        assert_eq!(work.invalidated.iter().copied().collect::<BTreeSet<_>>(), self.invalidated);
        assert_eq!(work.reconcile.iter().copied().collect::<BTreeSet<_>>(), self.changed);
        assert_eq!(work.reconcile_queued, self.queued);
    }

    // Independently derive exact current public source from the fixture's
    // raw model properties, not the production key matcher or visibility
    // helper. The only locked folder in this fixture is VAULT.
    fn current(key: &ReferenceKey, library: &Library) -> bool {
        library.items.iter().any(|row| row.id == key.id && row.path == key.path && row.folder != Some(VAULT)
            && matches!(&row.storage, MediaStorage::ExternalReference{ fingerprint } if *fingerprint == key.fingerprint))
    }

    fn admit(&mut self, work: &ReferenceWork, key: ReferenceKey) -> bool {
        let accepted = self.pending.len() < CAPACITY && !self.pending.contains_key(&key.id);
        assert_eq!(work.admit_check(&key), accepted);
        if accepted {
            self.pending.insert(key.id, key);
        }
        accepted
    }

    fn settle(&mut self, work: &ReferenceWork, key: &ReferenceKey, current: bool) -> bool {
        let owns = self.pending.get(&key.id).is_some_and(|pending| pending.attempt == key.attempt);
        assert_eq!(work.owns_check(key), owns);
        let before = work.checked.borrow().clone();
        assert_eq!(work.settle_check(key, current), owns);
        if owns {
            let removed = self.pending.remove(&key.id).unwrap();
            self.completed.push(removed);
            if current {
                self.cooldown.insert(key.id);
            } else {
                self.cooldown.remove(&key.id);
            }
        } else {
            // Exact prior timestamp as well as key set is unchanged on a
            // duplicate/stale attempt: no new cooldown or premature permit.
            assert_eq!(*work.checked.borrow(), before);
        }
        owns
    }

    fn observe(&mut self, work: &mut ReferenceWork, id: ItemId, before: Availability, desired: Availability) {
        let expected = if before == desired {
            ObservationChange::Unchanged
        } else {
            if desired == Availability::Available {
                self.invalidated.remove(&id);
            } else {
                self.invalidated.insert(id);
            }
            self.changed.insert(id);
            let previous = std::mem::replace(&mut self.queued, true);
            if previous { ObservationChange::Coalesced } else { ObservationChange::Schedule }
        };
        assert_eq!(work.observe_availability(id, before, desired), expected);
    }

    fn drain(&mut self, work: &mut ReferenceWork) {
        let changed = work.take_reconcile().into_iter().collect::<BTreeSet<_>>();
        assert_eq!(changed, std::mem::take(&mut self.changed));
        self.queued = false;
    }

    fn prune(&mut self, work: &mut ReferenceWork, library: &Library) {
        work.prune(library);
        let all: BTreeSet<_> = library.items.iter().map(|row| row.id).collect();
        let ext: BTreeSet<_> = library
            .items
            .iter()
            .filter(|row| matches!(&row.storage, MediaStorage::ExternalReference { .. }))
            .map(|row| row.id)
            .collect();
        self.cooldown.retain(|id| ext.contains(id));
        self.invalidated.retain(|id| all.contains(id));
        self.changed.retain(|id| all.contains(id));
        // Pending attempts remain owned/count against capacity until their
        // real completion, even if the row has been deleted/relinked.
    }

    fn assert_source(key: &ReferenceKey, library: &Library) {
        assert_eq!(
            key.current(library).is_some(),
            Self::current(key, library),
            "stale/removed/managed/private source was misclassified"
        );
    }
}

fn establish_capacity(work: &mut ReferenceWork, oracle: &mut Oracle, library: &mut Library, seed: u32, count: usize) {
    // All first 24 fixture rows are public refs, so coverage is independent
    // of random operation distribution.
    for index in 0..CAPACITY {
        let key = oracle.key(&library.items[index], seed, count).unwrap();
        assert!(oracle.admit(work, key));
    }
    let rejected = oracle.key(&library.items[CAPACITY], seed, count).unwrap();
    assert!(!oracle.admit(work, rejected));
    let old = oracle.pending[&library.items[0].id].clone();
    assert!(oracle.settle(work, &old, true));
    let retry = oracle.key(&library.items[0], seed, count).unwrap();
    assert!(oracle.admit(work, retry.clone()));
    assert!(!oracle.settle(work, &old, true), "old same-UUID token must not consume the retry");
    assert!(work.owns_check(&retry));
    library.items[0].folder = Some(VAULT);
    Oracle::assert_source(&retry, library);
    assert!(!Oracle::current(&retry, library), "sealed reference is not public");
    assert!(oracle.settle(work, &retry, false));
    assert!(!work.checked.borrow().contains_key(&retry.id));
    library.items[0].folder = None;
    // Prove unchanged never queues another global reconcile; actual changed
    // state schedules once and later changes coalesce before draining.
    let other = library.items[1].id;
    oracle.observe(work, old.id, Availability::Available, Availability::Available);
    assert!(!work.reconcile_queued);
    oracle.observe(work, old.id, Availability::Unknown, Availability::Available);
    oracle.observe(work, other, Availability::Available, Availability::Unavailable);
    library.items[0].availability = Availability::Available;
    library.items[1].availability = Availability::Unavailable;
    oracle.observe(work, other, Availability::Unavailable, Availability::Unavailable);
    oracle.drain(work);
}

fn choose_key(oracle: &Oracle, rng: &mut Rng) -> Option<ReferenceKey> {
    (!oracle.pending.is_empty()).then(|| oracle.pending.values().nth(rng.choose(oracle.pending.len())).unwrap().clone())
}

fn finish_real(work: &mut ReferenceWork, oracle: &mut Oracle, library: &mut Library, rng: &mut Rng) {
    let Some(key) = choose_key(oracle, rng) else { return };
    Oracle::assert_source(&key, library);
    let current = Oracle::current(&key, library);
    assert!(oracle.settle(work, &key, current));
    if current {
        let row = library.items.iter_mut().find(|row| row.id == key.id).unwrap();
        let old = row.availability;
        let new = match rng.choose(4) {
            0 | 1 => old,
            2 => Availability::Available,
            _ => Availability::Unavailable,
        };
        oracle.observe(work, key.id, old, new);
        row.availability = new;
    }
}

fn change_source(
    library: &mut Library,
    oracle: &mut Oracle,
    work: &mut ReferenceWork,
    index: usize,
    generation: usize,
    choice: usize,
) {
    let id = item_id(index);
    let existing = library.items.iter().position(|row| row.id == id);
    match (choice, existing) {
        (0, Some(position)) => {
            // Temporarily poison model with a forged sealed external row;
            // pending observations must be rejected even if source matches.
            let row = &mut library.items[position];
            row.folder = if row.folder == Some(VAULT) { None } else { Some(VAULT) };
        }
        (1, Some(position)) => {
            // Same stable UUID, changed path and exact fingerprint.
            let row = &mut library.items[position];
            row.path = format!("/fixture/relinked-{index}-{generation}.png");
            row.storage = MediaStorage::ExternalReference { fingerprint: fingerprint(index, generation) };
            row.availability = Availability::Unknown;
        }
        (2, Some(position)) => {
            library.items[position].storage = MediaStorage::Managed;
        }
        (_, Some(position)) => {
            library.items.remove(position);
        }
        (_, None) => {
            // A reintroduced model row with former UUID is a distinct source
            // generation, never a resurrection of an old accepted key.
            library.items.push(item(index, generation));
        }
    }
    oracle.prune(work, library);
}

fn exercise(count: usize, seed: u32, rng: &mut Rng) {
    let mut library = library(count);
    let mut work = ReferenceWork::default();
    let mut oracle = Oracle::default();
    establish_capacity(&mut work, &mut oracle, &mut library, seed, count);
    for step in 0..STEPS {
        let index = rng.choose(count);
        match step % 12 {
            0..=3 => {
                if let Some(row) = library.items.iter().find(|row| row.id == item_id(index))
                    && let Some(key) = oracle.key(row, seed, count)
                {
                    Oracle::assert_source(&key, &library);
                    if Oracle::current(&key, &library) {
                        oracle.admit(&work, key);
                    }
                }
            }
            4 | 5 => finish_real(&mut work, &mut oracle, &mut library, rng),
            6 => {
                if !oracle.completed.is_empty() {
                    let old = oracle.completed[rng.choose(oracle.completed.len())].clone();
                    assert!(!oracle.settle(&work, &old, true));
                }
            }
            7 | 8 => change_source(&mut library, &mut oracle, &mut work, index, step + 1, rng.choose(4)),
            9 => oracle.drain(&mut work),
            10 => {
                if let Some(row) = library.items.iter().find(|row| row.id == item_id(index)) {
                    oracle.observe(&mut work, row.id, row.availability, row.availability);
                }
            }
            _ => {
                // Force fresh observations for pending exact source paths;
                // stale generations still own their old permit until settle.
                for key in oracle.pending.values() {
                    Oracle::assert_source(key, &library);
                }
            }
        }
        oracle.assert_state(&work, count, step);
        for key in oracle.pending.values() {
            Oracle::assert_source(key, &library);
        }
    }
    while !oracle.pending.is_empty() {
        finish_real(&mut work, &mut oracle, &mut library, rng);
    }
    oracle.drain(&mut work);
    oracle.assert_state(&work, count, STEPS);
    assert!(oracle.completed.len() > CAPACITY);
}

#[test]
fn seeded_reference_permit_completion_relink_privacy_and_unchanged_reconcile_stress() {
    let seed = seed();
    let mut rng = Rng(seed);
    for count in [128, 512, 1000] {
        exercise(count, seed, &mut rng);
    }
}
