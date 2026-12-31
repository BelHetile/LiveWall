//! Seeded pure native desktop plan checks. Never construct Desktop, load the
//! platform API, invoke setters, read real wallpapers, or alter a user Space.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::{
    Mode, Original, Target, apply_targets, capture_targets, is_owned, rekey_recorded, restore_list, root_paths,
    surface_key, under_roots,
};

const DEFAULT_SEED: u32 = 0x7d13_04cb;
const STEPS: usize = 256;
const SPACES: [&str; 9] = ["*", "", "desk-1", "desk-2", "1:2", "2:*", "space/3", "space|4", "雪"];
const DISPLAYS: [u32; 8] = [1, 2, 7, 10, 101, 110, u32::MAX - 1, u32::MAX];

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
    println!("desktop plan property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

// Independent tuple identity, deliberately never use the product's encoded
// key when deriving the expected capture, apply, or restore sets.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Identity {
    display: Option<u32>,
    space: String,
}

fn identity(mode: Mode, display: u32, space: &str) -> Identity {
    Identity { display: (mode == Mode::Screen).then_some(display), space: space.to_owned() }
}

fn target_identity(mode: Mode, target: &Target) -> Identity {
    identity(mode, target.display_id, &target.space)
}

fn original_identity(mode: Mode, original: &Original) -> Identity {
    identity(mode, original.display_id, &original.space)
}

// Independent policy: an empty native identity is never a setter/capture
// target. Screen fallback * can represent its own physical display but
// PerSpace * is not a real Space and cannot be authorized.
fn supported(mode: Mode, target: &Target) -> bool {
    !target.space.is_empty() && (mode == Mode::Screen || target.space != "*")
}

fn targets(mode: Mode, rng: &mut Rng, step: usize) -> Vec<Target> {
    let count = rng.choose(16) + 1;
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    if step.is_multiple_of(8) && mode == Mode::Screen {
        // The fallback may expose the same '*' from multiple displays; these
        // are independent surfaces, never a shared record or applied still.
        for display_id in DISPLAYS.iter().copied().take(2) {
            let target = Target { display_id, space: "*".into() };
            seen.insert(target_identity(mode, &target));
            out.push(target);
        }
    }
    if step.is_multiple_of(8) {
        let empty = Target { display_id: DISPLAYS[2], space: String::new() };
        assert!(seen.insert(target_identity(mode, &empty)));
        out.push(empty);
        if mode == Mode::PerSpace {
            let wildcard = Target { display_id: DISPLAYS[3], space: "*".into() };
            assert!(seen.insert(target_identity(mode, &wildcard)));
            out.push(wildcard);
        }
    }
    for _ in 0..48 {
        if out.len() >= count {
            break;
        }
        let target =
            Target { display_id: DISPLAYS[rng.choose(DISPLAYS.len())], space: SPACES[rng.choose(SPACES.len())].into() };
        if seen.insert(target_identity(mode, &target)) {
            out.push(target);
        }
    }
    assert!(!out.is_empty());
    out
}

#[derive(Clone)]
struct Captured {
    original: Original,
    owned: bool,
}

fn make_original(target: &Target, serial: usize) -> Captured {
    // All strings are synthetic and never opened. Include near-prefix paths
    // that are not in the protected component, as well as a config-only row.
    let (url, owned) = match serial % 5 {
        0 => (Some(format!("/fixture/home/foreign-{serial}.png")), false),
        1 => (Some(format!("/fixture/Control/private/Stills/old-{serial}.png")), true),
        2 => (Some(format!("/fixture/Moved/private/Wallpapers/secret-{serial}.png")), true),
        3 => (Some(format!("/fixture/Moved/private/Wallpapers-other/keep-{serial}.png")), false),
        _ => (None, false),
    };
    Captured {
        original: Original {
            space: target.space.clone(),
            display_id: target.display_id,
            display_uuid: Some(format!("fixture-display-{}", target.display_id)),
            config: Some(format!("synthetic-config-{serial}")),
            url,
            taken_at: jiff::Timestamp::UNIX_EPOCH,
        },
        owned,
    }
}

fn assert_recorded(
    mode: Mode,
    recorded: &BTreeMap<String, Original>,
    expected: &BTreeMap<Identity, Captured>,
    seed: u32,
    step: usize,
) {
    assert_eq!(recorded.len(), expected.len(), "record count seed={seed} step={step} mode={mode:?}");
    let by_tuple: BTreeMap<_, _> =
        recorded.values().map(|original| (original_identity(mode, original), original)).collect();
    let want: BTreeMap<_, _> = expected.iter().map(|(key, value)| (key.clone(), &value.original)).collect();
    assert_eq!(by_tuple, want, "originals changed seed={seed} step={step} mode={mode:?}");
}

fn assert_restore(
    mode: Mode,
    recorded: &BTreeMap<String, Original>,
    expected: &BTreeMap<Identity, Captured>,
    roots: &[PathBuf],
    seed: u32,
    step: usize,
) {
    let actual = restore_list(recorded, roots);
    let actual_by_tuple: BTreeMap<_, _> =
        actual.values().map(|original| (original_identity(mode, original), original)).collect();
    let want: BTreeMap<_, _> =
        expected.iter().filter(|(_, row)| !row.owned).map(|(key, row)| (key.clone(), &row.original)).collect();
    assert_eq!(actual.len(), want.len(), "restore count seed={seed} step={step} mode={mode:?}");
    assert_eq!(actual_by_tuple, want, "wrong restore tuple seed={seed} step={step} mode={mode:?}");
    for row in expected.values() {
        assert_eq!(is_owned(&row.original, roots), row.owned, "root ownership seed={seed} step={step}");
    }
}

fn exercise(mode: Mode, seed: u32, rng: &mut Rng) {
    let roots =
        vec![PathBuf::from("/fixture/Control/private/Stills"), PathBuf::from("/fixture/Moved/private/Wallpapers")];
    let mut captured = BTreeMap::new();
    let mut recorded = BTreeMap::new();
    let mut expected_applied = BTreeMap::<Identity, String>::new();
    let mut applied = BTreeMap::new();
    let mut serial = 0;
    for step in 0..STEPS {
        let visible = targets(mode, rng, step);
        let want_capture: Vec<_> = visible
            .iter()
            .filter(|target| supported(mode, target) && !captured.contains_key(&target_identity(mode, target)))
            .cloned()
            .collect();
        let actual_capture = capture_targets(mode, &recorded, &visible);
        assert_eq!(actual_capture, want_capture, "capture plan seed={seed} step={step} mode={mode:?}");

        for target in actual_capture {
            // Simulate some capture failures to verify that Apply never acts
            // on an uncaptured target and the next observation can retry it.
            if rng.choose(4) == 0 {
                continue;
            }
            let row = make_original(&target, serial);
            serial += 1;
            assert!(captured.insert(target_identity(mode, &target), row.clone()).is_none());
            assert!(recorded.insert(surface_key(mode, target.display_id, &target.space), row.original).is_none());
        }
        assert_recorded(mode, &recorded, &captured, seed, step);

        let mut stills = BTreeMap::new();
        for target in &visible {
            if rng.choose(4) != 0 {
                // Both Screen targets for a logical '*' share the desired
                // still key; their applied/captured records remain distinct.
                stills
                    .entry(target.space.clone())
                    .or_insert_with(|| format!("/fixture/generated/still-{}.png", rng.choose(9)));
            }
            if rng.choose(7) == 0 {
                expected_applied.remove(&target_identity(mode, target));
                applied.remove(&surface_key(mode, target.display_id, &target.space));
            }
        }
        let want_apply: Vec<_> = visible
            .iter()
            .filter_map(|target| {
                let key = target_identity(mode, target);
                let still = stills.get(&target.space)?;
                (supported(mode, target) && captured.contains_key(&key) && expected_applied.get(&key) != Some(still))
                    .then(|| (target.clone(), still.clone()))
            })
            .collect();
        let actual_apply = apply_targets(mode, &recorded, &applied, &stills, &visible);
        assert_eq!(actual_apply, want_apply, "apply plan seed={seed} step={step} mode={mode:?}");
        for (target, still) in actual_apply {
            // Some simulated setters fail; only confirmed writes enter the
            // applied map. Old stills on other displays cannot mask retries.
            if rng.choose(5) != 0 {
                expected_applied.insert(target_identity(mode, &target), still.clone());
                applied.insert(surface_key(mode, target.display_id, &target.space), still);
            }
        }

        if step.is_multiple_of(8) {
            // Serialize historical records using intentionally outdated keys;
            // original tuple identity, not legacy key spelling, is authority.
            let legacy: BTreeMap<_, _> = recorded
                .values()
                .enumerate()
                .map(|(index, original)| (format!("legacy-{step}-{index}"), original.clone()))
                .collect();
            let wire = serde_json::to_vec(&legacy).unwrap();
            let loaded: BTreeMap<String, Original> = serde_json::from_slice(&wire).unwrap();
            recorded = rekey_recorded(mode, loaded).expect("synthetic distinct targets");
            assert_recorded(mode, &recorded, &captured, seed, step);
            assert_restore(mode, &recorded, &captured, &roots, seed, step);
        }
    }
    assert!(captured.len() > 2, "insufficient distinct fixtures seed={seed} mode={mode:?}");
    assert_restore(mode, &recorded, &captured, &roots, seed, STEPS);
}

#[test]
fn seeded_capture_apply_rekey_and_restore_preserve_independent_display_space_identity() {
    let seed = seed();
    let mut rng = Rng(seed);
    for mode in [Mode::Screen, Mode::PerSpace] {
        exercise(mode, seed, &mut rng);
    }
}

#[test]
fn seeded_lexical_and_canonical_private_roots_do_not_match_near_prefix_siblings() {
    let seed = seed();
    let mut rng = Rng(seed);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("Control/private/Stills");
    let media = temp.path().join("Relocated/private/Wallpapers");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&media).unwrap();
    let lexical = temp.path().join("alias");
    std::os::unix::fs::symlink(temp.path().join("Relocated"), &lexical).unwrap();
    let alias = lexical.join("private/Wallpapers");
    let roots = root_paths(vec![dir.clone(), alias.clone()]);
    assert!(roots.contains(&dir.canonicalize().unwrap()));
    assert!(roots.contains(&media.canonicalize().unwrap()));
    assert!(roots.contains(&alias));
    for step in 0..128 {
        let leaf = format!("fixture-{}-{step}.png", rng.choose(100_000));
        let path = match step % 5 {
            0 => dir.join(&leaf),
            1 => alias.join(&leaf),
            2 => media.canonicalize().unwrap().join(&leaf),
            3 => temp.path().join("Control/private/Stills-other").join(&leaf),
            _ => temp.path().join("Relocated/private/Wallpapers-other").join(&leaf),
        };
        assert_eq!(under_roots(path.to_str().unwrap(), &roots), step % 5 < 3, "root boundary seed={seed} step={step}");
    }
}
