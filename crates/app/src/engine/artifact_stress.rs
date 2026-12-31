//! Independent bounded lease-state oracle. All target tuples, paths and
//! observations are fake data; no filesystem path is opened, no Desktop is
//! constructed and no macOS readback/setter is invoked.
use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use super::{LeaseTarget, Ledger, Mode};
use crate::model::Library;

const DEFAULT_SEED: u32 = 0xbad4_861d;
const STEPS: usize = 2048;
const PATHS: usize = 24;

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
    println!("artwork lease property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

fn owned(index: usize) -> String {
    format!("/fixture/owned/Stills/art-{index}.png")
}

fn foreign(index: usize) -> String {
    // Includes a near-prefix sibling which must not be interpreted as any
    // owned artifact path, even if its basename resembles one.
    format!("/fixture/owned/Stills-other/home-{index}.png")
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Surface {
    screen: bool,
    display: u32,
    physical: &'static str,
    space: &'static str,
}

impl Surface {
    fn target(&self) -> LeaseTarget {
        LeaseTarget {
            mode: if self.screen { Mode::Screen } else { Mode::PerSpace },
            display_id: self.display,
            display_uuid: self.physical.into(),
            space: self.space.into(),
            default_authority: None,
        }
    }

    fn observable(&self) -> bool {
        self.space != "*"
    }
}

// Independently choose actual display IDs and physical UUIDs. Same logical
// Space across displays, reused display ID with a new UUID, mode changes, and
// opaque Screen fallback all have separate identities.
fn surfaces() -> Vec<Surface> {
    [
        (false, 1, "physical-A", "shared"),
        (false, 2, "physical-B", "shared"),
        (true, 1, "physical-A", "shared"),
        (true, 2, "physical-B", "shared"),
        (false, 1, "physical-reused", "shared"),
        (true, 1, "physical-reused", "shared"),
        (true, 1, "physical-A", "*"),
        (true, 2, "physical-B", "*"),
        (false, 7, "physical-A", "space:2|雪"),
        (false, 7, "physical-C", "space:2|雪"),
        (false, u32::MAX, "physical-max", "space/3"),
        (true, u32::MAX, "physical-max", "*"),
    ]
    .into_iter()
    .map(|(screen, display, physical, space)| Surface { screen, display, physical, space })
    .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desired {
    Artifact(usize),
    Foreign(usize),
    Opaque,
}

impl Desired {
    fn artifact(self) -> Option<usize> {
        match self {
            Self::Artifact(index) => Some(index),
            Self::Foreign(_) | Self::Opaque => None,
        }
    }

    fn expected(self) -> Option<String> {
        match self {
            Self::Artifact(index) => Some(owned(index)),
            Self::Foreign(index) => Some(foreign(index)),
            Self::Opaque => None,
        }
    }

    fn random(rng: &mut Rng) -> Self {
        match rng.choose(5) {
            0 => Self::Foreign(rng.choose(PATHS)),
            1 => Self::Opaque,
            _ => Self::Artifact(rng.choose(PATHS)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    id: Uuid,
    desired: Desired,
}

#[derive(Clone, Debug, Default)]
struct Expected {
    // No encoding of the production ledger or path-key fields here. The
    // independent model keeps fixture artifact indices and the prior accepted
    // generation, with uncertain asynchronous superseded handoffs separate.
    stable: Option<usize>,
    unknown: BTreeSet<usize>,
    request: Option<Pending>,
    latest: Option<Uuid>,
    history: Vec<Pending>,
}

type Oracle = BTreeMap<Surface, Expected>;

fn token(seed: u32, serial: usize) -> Uuid {
    Uuid::from_u128((u128::from(seed) << 64) | u128::try_from(serial + 1).unwrap())
}

fn begin(ledger: &mut Ledger, oracle: &mut Oracle, surface: &Surface, request: Pending) {
    // Fresh generation from the deterministic monotonically increasing test
    // serial. Retry/replay of the latest generation is tested independently.
    assert!(ledger.begin(
        surface.target(),
        request.id,
        request.desired.artifact().map(owned),
        request.desired.expected(),
    ));
    let state = oracle.entry(surface.clone()).or_default();
    assert_ne!(state.latest, Some(request.id));
    if let Some(previous) = state.request {
        if let Some(artifact) = previous.desired.artifact() {
            state.unknown.insert(artifact);
        }
        state.history.push(previous);
    }
    state.request = Some(request);
    state.latest = Some(request.id);
}

fn confirm(ledger: &mut Ledger, oracle: &mut Oracle, surface: &Surface, id: Uuid, observed: &str) -> bool {
    let success = surface.observable()
        && oracle
            .get(surface)
            .and_then(|state| state.request)
            .is_some_and(|request| request.id == id && request.desired.expected().as_deref() == Some(observed));
    assert_eq!(ledger.confirm(&surface.target(), id, observed), success);
    if success {
        let state = oracle.get_mut(surface).unwrap();
        let completed = state.request.take().unwrap();
        state.stable = completed.desired.artifact();
        state.unknown.clear();
        state.history.push(completed);
    }
    success
}

fn assert_state(ledger: &Ledger, oracle: &Oracle, seed: u32, step: usize) {
    // Independent set union across *all* physical surfaces, including those
    // not selected/reported this iteration or a disconnected/opaque target.
    let mut leases = BTreeSet::new();
    let mut expected = BTreeMap::new();
    for (surface, state) in oracle {
        leases.extend(state.stable);
        leases.extend(&state.unknown);
        if let Some(request) = state.request {
            leases.extend(request.desired.artifact());
            expected.insert(surface.clone(), request);
        }
    }
    for index in 0..PATHS {
        assert_eq!(ledger.leased(&owned(index)), leases.contains(&index), "seed={seed} step={step} artifact={index}");
        assert!(!ledger.leased(&foreign(index)), "foreign near-prefix is never an owned lease");
    }
    let pending = ledger.pending();
    assert_eq!(pending.len(), expected.len(), "pending surface count seed={seed} step={step}");
    let mut checked_surfaces = BTreeSet::new();
    for (target, request) in pending {
        let (surface, wanted) = expected.iter().find(|(surface, _)| surface.target() == target).unwrap();
        assert!(checked_surfaces.insert(surface.clone()), "duplicate physical surface");
        assert_eq!(request.token, wanted.id, "pending token changed");
        assert_eq!(request.artifact, wanted.desired.artifact().map(owned));
        assert_eq!(request.expected, wanted.desired.expected());
    }
}

fn latest_request(oracle: &Oracle, rng: &mut Rng) -> Option<(Surface, Pending)> {
    let pending: Vec<_> =
        oracle.iter().filter_map(|(surface, state)| Some((surface.clone(), state.request?))).collect();
    (!pending.is_empty()).then(|| pending[rng.choose(pending.len())].clone())
}

fn retry(ledger: &mut Ledger, oracle: &Oracle, chosen: &Surface, rng: &mut Rng, change_payload: bool) {
    let Some((surface, request)) = latest_request(oracle, rng) else { return };
    let before = ledger.clone();
    if change_payload {
        // Same pending token with different payload, or a token replay after
        // successful acknowledgement, must not alter any lease.
        let different = if request.desired == Desired::Opaque { Desired::Foreign(0) } else { Desired::Opaque };
        assert!(!ledger.begin(surface.target(), request.id, different.artifact().map(owned), different.expected()));
        if let Some(state) = oracle.get(chosen)
            && state.request.is_none()
            && let Some(id) = state.latest
        {
            assert!(!ledger.begin(chosen.target(), id, None, None));
        }
    } else {
        assert!(ledger.begin(
            surface.target(),
            request.id,
            request.desired.artifact().map(owned),
            request.desired.expected(),
        ));
    }
    assert_eq!(*ledger, before, "retry/replay must not change retained holds");
}

fn invalid_begin(ledger: &mut Ledger, surface: &Surface, id: Uuid, choice: usize) {
    let before = ledger.clone();
    let mut target = surface.target();
    let (token, artifact, expected) = match choice {
        0 => (Uuid::nil(), Some(owned(0)), Some(owned(0))),
        1 => {
            target.display_id = 0;
            (id, Some(owned(0)), Some(owned(0)))
        }
        2 => {
            target.display_uuid.clear();
            (id, Some(owned(0)), Some(owned(0)))
        }
        3 => {
            target.space.clear();
            (id, Some(owned(0)), Some(owned(0)))
        }
        4 => (id, Some(owned(0)), Some(foreign(0))),
        _ => {
            // Per-Space synthetic wildcard has no Space proof at all.
            // Unlike opaque Screen fallback, it cannot issue a handoff.
            target.mode = Mode::PerSpace;
            "*".clone_into(&mut target.space);
            (id, Some(owned(0)), Some(owned(0)))
        }
    };
    assert!(!ledger.begin(target, token, artifact, expected));
    assert_eq!(*ledger, before);
}

fn exercise(ledger: &mut Ledger, oracle: &mut Oracle, surfaces: &[Surface], rng: &mut Rng, seed: u32, step: usize) {
    let surface = &surfaces[rng.choose(surfaces.len())];
    let id = token(seed, step);
    match step % 16 {
        0..=5 => begin(ledger, oracle, surface, Pending { id, desired: Desired::random(rng) }),
        6 => retry(ledger, oracle, surface, rng, false),
        7 => retry(ledger, oracle, surface, rng, true),
        8 | 9 => {
            if let Some((target, request)) = latest_request(oracle, rng) {
                let observed = request.desired.expected().unwrap_or_else(|| foreign(0));
                confirm(ledger, oracle, &target, request.id, &observed);
            }
        }
        10 => {
            if let Some((target, request)) = latest_request(oracle, rng) {
                let false_path = if request.desired == Desired::Foreign(0) { foreign(1) } else { foreign(0) };
                assert!(!confirm(ledger, oracle, &target, request.id, &false_path));
            }
        }
        11 => {
            // Callback for the physical display which used this numeric ID
            // previously, or an adjacent Space/mode, is not this generation.
            if let Some((target, request)) = latest_request(oracle, rng) {
                let wrong = surfaces
                    .iter()
                    .find(|surface| {
                        **surface != target && (surface.display == target.display || surface.space == target.space)
                    })
                    .or_else(|| surfaces.iter().find(|surface| **surface != target))
                    .unwrap();
                let observed = request.desired.expected().unwrap_or_else(|| foreign(0));
                assert!(!confirm(ledger, oracle, wrong, request.id, &observed));
            }
        }
        12 => {
            // A *real earlier* issued generation of this exact physical
            // surface, with its own formerly requested path, cannot release
            // the newer current intent or any uncertain old holds.
            let historical: Vec<_> = oracle
                .iter()
                .flat_map(|(surface, state)| state.history.iter().map(move |request| (surface.clone(), *request)))
                .collect();
            if !historical.is_empty() {
                let (target, request) = &historical[rng.choose(historical.len())];
                let observed = request.desired.expected().unwrap_or_else(|| foreign(0));
                assert!(!confirm(ledger, oracle, target, request.id, &observed));
            }
        }
        13 => invalid_begin(ledger, surface, id, rng.choose(6)),
        // Timeout/disconnect/unknown readback invokes no confirm at all.
        // Subsequent independent oracle comparison must retain every hold.
        14 if rng.choose(8) != 0 => {}
        // The desktop is gone or shows somebody else's picture.
        14 => {
            let held = oracle.remove(surface).is_some();
            assert_eq!(ledger.settle(|target| *target == surface.target()), held);
        }
        _ => {
            // Round-trip pure state, including superseded/opaque unresolved
            // holds. This is not a valid durable Store without registered
            // artifact proofs; independent Store tests cover actual IO.
            let wire = serde_json::to_vec(ledger).unwrap();
            let restored: Ledger = serde_json::from_slice(&wire).unwrap();
            assert_eq!(restored, *ledger);
            *ledger = restored;
        }
    }
}

/// A deterministic two-surface prelude establishes that release really is
/// possible when all current exact observations are safe; otherwise an
/// implementation that never retires anything might pass a churn-only run.
fn establish_release(ledger: &mut Ledger, oracle: &mut Oracle, surfaces: &[Surface], seed: u32) {
    let a = &surfaces[0];
    let b = &surfaces[1];
    let old = PATHS - 1;
    let new = PATHS - 2;
    let uncertain = PATHS - 3;
    let latest = PATHS - 4;
    for (serial, surface) in [(0, a), (1, b)] {
        let id = token(seed, STEPS + serial);
        begin(ledger, oracle, surface, Pending { id, desired: Desired::Artifact(old) });
        assert!(confirm(ledger, oracle, surface, id, &owned(old)));
    }
    let id = token(seed, STEPS + 2);
    begin(ledger, oracle, a, Pending { id, desired: Desired::Artifact(new) });
    assert!(ledger.leased(&owned(old)), "request never releases old confirmed path");
    assert!(confirm(ledger, oracle, a, id, &owned(new)));
    assert!(ledger.leased(&owned(old)), "other display still leases old path");
    let restore = token(seed, STEPS + 3);
    begin(ledger, oracle, b, Pending { id: restore, desired: Desired::Foreign(0) });
    assert!(confirm(ledger, oracle, b, restore, &foreign(0)));
    assert!(!ledger.leased(&owned(old)), "all old exact surfaces confirmed safe");

    let superseded = token(seed, STEPS + 4);
    begin(ledger, oracle, a, Pending { id: superseded, desired: Desired::Artifact(uncertain) });
    let current = token(seed, STEPS + 5);
    begin(ledger, oracle, a, Pending { id: current, desired: Desired::Artifact(latest) });
    assert!(confirm(ledger, oracle, a, current, &owned(latest)));
    assert!(!ledger.leased(&owned(new)));
    assert!(!ledger.leased(&owned(uncertain)), "the system carries changes out in order");
    assert!(!confirm(ledger, oracle, a, superseded, &owned(uncertain)));
    assert!(!confirm(ledger, oracle, a, current, &owned(latest)));
    assert!(ledger.leased(&owned(latest)));
}

#[test]
fn seeded_physical_surface_lease_churn_never_releases_unconfirmed_generations() {
    let seed = seed();
    let mut rng = Rng(seed);
    let surfaces = surfaces();
    let mut ledger = Ledger::new(Uuid::from_u128(17), &Library::default());
    let mut oracle = Oracle::new();
    establish_release(&mut ledger, &mut oracle, &surfaces, seed);
    assert_state(&ledger, &oracle, seed, STEPS);
    for step in 0..STEPS {
        exercise(&mut ledger, &mut oracle, &surfaces, &mut rng, seed, step);
        assert_state(&ledger, &oracle, seed, step);
    }
    // The test must actually have reached multiple formerly active physical
    // surfaces and retained asynchronous superseded paths, not only exercised
    // refused inputs against an empty ledger.
    assert!(oracle.len() >= 8);
    assert!(oracle.values().any(|state| !state.unknown.is_empty()));
    assert!(oracle.iter().any(|(surface, state)| !surface.observable() && state.request.is_some()));
}
