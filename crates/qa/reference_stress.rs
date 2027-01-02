//! Bounded seeded reference fingerprint/availability/persistence regression.
//! Actual filesystem ownership is tested separately by native path/IPC fixtures.
use crate::model::{
    Assignment, Availability, FileTime, ItemId, ItemKind, MediaStorage, PlaylistEdit, ReferenceChange,
    SourceFingerprint, SourceIdentity,
};
use crate::{fixture_library, store};
use uuid::Uuid;

const DEFAULT_SEED: u32 = 0x49b8_62d1;
const STEPS: usize = 256;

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
    println!("reference property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

#[derive(Clone, Copy)]
struct Oracle {
    id: ItemId,
    supported: bool,
    private: bool,
    intrinsic_playable: bool,
    fingerprint: Option<SourceFingerprint>,
    availability: Availability,
}

impl Oracle {
    fn candidate(self, unlocked: bool) -> bool {
        self.intrinsic_playable
            && (!self.private || unlocked)
            && if self.fingerprint.is_some() {
                self.supported && self.availability == Availability::Available
            } else {
                self.availability != Availability::Unavailable
            }
    }
}

fn fingerprint(index: usize) -> SourceFingerprint {
    SourceFingerprint {
        identity: SourceIdentity {
            volume: None,
            device: 42,
            inode: u64::try_from(index + 1).unwrap(),
            birth: Some(FileTime { seconds: 100, nanoseconds: 1 }),
        },
        size: 400,
        modified: FileTime { seconds: 200, nanoseconds: 3 },
    }
}

fn modified(mut value: SourceFingerprint) -> SourceFingerprint {
    value.size += 1;
    value.modified.nanoseconds += 1;
    value
}

fn replaced(mut value: SourceFingerprint, rng: &mut Rng) -> SourceFingerprint {
    // A changed device, inode or birth time must not be silently adopted.
    match rng.choose(3) {
        0 => value.identity.inode += 10,
        1 => value.identity.device += 1,
        _ => {
            let previous = value.identity.birth.map_or(value.modified.seconds, |birth| birth.seconds);
            value.identity.birth = Some(FileTime { seconds: previous + 1, nanoseconds: 0 });
        }
    }
    value
}

fn observe(reference: &mut Oracle, step: usize, rng: &mut Rng) {
    if let Some(known) = reference.fingerprint {
        match step % 8 {
            0 => {
                assert_eq!(known.classify(None), ReferenceChange::Missing);
                reference.availability = Availability::Unavailable;
            }
            1 => {
                assert_eq!(known.classify(Some(&known)), ReferenceChange::Unchanged);
                reference.availability = Availability::Available;
            }
            2 => {
                let changed = modified(known);
                assert_eq!(known.classify(Some(&changed)), ReferenceChange::Modified);
                // Simulate an explicit successful re-probe of the same identity.
                reference.fingerprint = Some(changed);
                reference.availability = Availability::Available;
            }
            3 => {
                let changed = replaced(known, rng);
                assert_eq!(known.classify(Some(&changed)), ReferenceChange::Replaced);
                // No implicit relink; the accepted fingerprint remains known.
                reference.availability = Availability::Unavailable;
            }
            4 => {
                let changed = replaced(known, rng);
                assert_eq!(known.classify(Some(&changed)), ReferenceChange::Replaced);
                // Simulate explicit authorized relink; native tests exercise
                // validation and real source integrity separately.
                reference.fingerprint = Some(changed);
                reference.availability = Availability::Available;
            }
            5 => reference.intrinsic_playable = !reference.intrinsic_playable,
            _ => {
                reference.availability =
                    [Availability::Unknown, Availability::Available, Availability::Unavailable][rng.choose(3)];
            }
        }
    } else if step % 8 == 5 {
        reference.intrinsic_playable = !reference.intrinsic_playable;
    } else {
        reference.availability =
            [Availability::Unknown, Availability::Available, Availability::Unavailable][rng.choose(3)];
    }
}

fn assert_eligible(
    library: &crate::model::Library,
    list: Uuid,
    order: &[ItemId],
    oracle: &[Oracle],
    seed: u32,
    step: usize,
) {
    for unlocked in [false, true] {
        let expected: Vec<_> = order
            .iter()
            .copied()
            .filter(|id| oracle.iter().find(|reference| reference.id == *id).unwrap().candidate(unlocked))
            .collect();
        assert_eq!(library.playlist_eligible(list, unlocked), expected, "seed={seed} step={step} unlocked={unlocked}");
    }
    let raw = library.playlist(list).unwrap();
    assert_eq!(&raw.items, order, "availability may not prune members");
    assert_eq!(library.placement.default.item, Some(order[0]), "raw cursor must survive temporary unavailability");
    for reference in oracle {
        let item = library.items.iter().find(|item| item.id == reference.id).unwrap();
        assert_eq!(item.playable, reference.intrinsic_playable);
        assert_eq!(item.availability, reference.availability);
        assert_eq!(item.source_fingerprint(), reference.fingerprint.as_ref());
        assert_eq!(item.is_playable(), reference.candidate(true));
    }
}

#[test]
fn seeded_mixed_reference_availability_persistence_and_playlist_eligibility() {
    let seed = seed();
    let mut rng = Rng(seed);
    let ids: Vec<_> = (1..=24_u128).map(Uuid::from_u128).collect();
    let (mut library, _) = fixture_library(&ids);
    let vault = library.create_folder("Synthetic locked folder".into());
    library.folders[0].locked = true;
    let mut oracle = Vec::new();
    for (index, item) in library.items.iter_mut().enumerate() {
        let kind = [ItemKind::Image, ItemKind::Video, ItemKind::Gif, ItemKind::Scene, ItemKind::Web][index % 5];
        let reference = (index % 2 == 0).then(|| fingerprint(index));
        let private = index % 7 == 0;
        item.kind = kind;
        item.storage =
            reference.map_or(MediaStorage::Managed, |fingerprint| MediaStorage::ExternalReference { fingerprint });
        item.availability = Availability::Unknown;
        item.folder = private.then_some(vault);
        // Include malformed old unsupported references, intrinsic probe
        // failures, and inaccessible members; none may become playable merely
        // because a matching source identity was observed.
        let intrinsic = index % 6 != 0;
        item.playable = intrinsic;
        oracle.push(Oracle {
            id: item.id,
            supported: matches!(kind, ItemKind::Image | ItemKind::Video | ItemKind::Gif),
            private,
            intrinsic_playable: intrinsic,
            fingerprint: reference,
            availability: Availability::Unknown,
        });
    }
    let order: Vec<_> = ids.iter().rev().copied().collect();
    let list = library
        .create_playlist(PlaylistEdit {
            name: Some("Seeded mixed reference fixture".into()),
            items: Some(order.clone()),
            ..PlaylistEdit::default()
        })
        .unwrap();
    library.placement.default = Assignment { item: Some(order[0]), playlist: Some(list), ..Assignment::default() };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reference-library.json");

    for step in 0..STEPS {
        let at = rng.choose(oracle.len());
        let oracle_item = &mut oracle[at];
        observe(oracle_item, step, &mut rng);
        let item = library.items.iter_mut().find(|item| item.id == oracle_item.id).unwrap();
        item.availability = oracle_item.availability;
        item.playable = oracle_item.intrinsic_playable;
        item.storage = oracle_item
            .fingerprint
            .map_or(MediaStorage::Managed, |fingerprint| MediaStorage::ExternalReference { fingerprint });
        assert_eligible(&library, list, &order, &oracle, seed, step);
        if step % 8 == 7 {
            let durable = serde_json::to_value(&library).unwrap();
            assert!(durable["items"].as_array().unwrap().iter().all(|item| item.get("availability").is_none()));
            store::save(&path, &library).unwrap();
            let (loaded, warning) = store::load::<crate::model::Library>(&path);
            assert!(warning.is_none());
            assert_eq!(serde_json::to_value(&loaded).unwrap(), durable, "seed={seed} step={step}");
            for reference in &mut oracle {
                reference.availability = Availability::Unknown;
            }
            library = loaded;
            assert_eligible(&library, list, &order, &oracle, seed, step);
        }
    }
}
