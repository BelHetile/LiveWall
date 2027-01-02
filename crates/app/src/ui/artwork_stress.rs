//! Seeded operation sequence for the real pure artwork demand planner.
//! An independent ordered-vector/set oracle checks exact bounded batches;
//! native worker permits, actual images and GPU accounting are separate tests.
use std::collections::BTreeSet;

use super::{BATCH, Demand, MAX_ARTWORK, prioritize};
use crate::model::ItemId;

const DEFAULT_SEED: u32 = 0xb194_630d;
const STEPS: usize = 1024;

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
    println!("artwork demand property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

#[derive(Default)]
struct Oracle {
    wanted: Vec<ItemId>,
    remaining: Vec<ItemId>,
    blocked: BTreeSet<ItemId>,
    failed: BTreeSet<ItemId>,
}

impl Oracle {
    fn wants(&self, id: ItemId) -> bool {
        self.wanted.contains(&id)
    }

    fn set(&mut self, wanted: Vec<ItemId>) -> bool {
        if self.wanted == wanted {
            return false;
        }
        let previous = std::mem::replace(&mut self.wanted, wanted);
        // Keep outstanding work in the new priority order and retain only
        // still-visible failures/deferred requests. A previously attempted
        // unchanged viewport item must not be requeued solely by scrolling.
        self.failed.retain(|id| self.wanted.contains(id));
        self.blocked.retain(|id| self.wanted.contains(id));
        let next = self
            .wanted
            .iter()
            .filter(|id| !self.failed.contains(id) && (!previous.contains(id) || self.remaining.contains(id)))
            .copied()
            .collect();
        self.remaining = next;
        true
    }

    fn revisit(&mut self) {
        self.remaining = self.wanted.iter().filter(|id| !self.failed.contains(id)).copied().collect();
        self.blocked.clear();
    }

    fn take(&mut self) -> Vec<ItemId> {
        let n = self.remaining.len().min(BATCH);
        let tail = self.remaining.split_off(n);
        std::mem::replace(&mut self.remaining, tail)
    }

    fn defer(&mut self, id: ItemId) {
        if self.wants(id) {
            self.blocked.insert(id);
        }
    }

    fn mark_failed(&mut self, id: ItemId) {
        if self.wants(id) {
            self.failed.insert(id);
            self.remaining.retain(|other| *other != id);
            self.blocked.remove(&id);
        }
    }

    fn completed(&mut self, id: ItemId, retry: bool) {
        if self.wants(id) {
            if retry {
                self.failed.remove(&id);
                self.remaining.retain(|other| *other != id);
                self.remaining.insert(0, id);
            } else {
                self.mark_failed(id);
            }
        }
        let blocked = std::mem::take(&mut self.blocked);
        for id in &self.wanted {
            if blocked.contains(id) && !self.remaining.contains(id) && !self.failed.contains(id) {
                self.remaining.push(*id);
            }
        }
    }
}

struct Scenario {
    seed: u32,
    step: usize,
    count: usize,
}

impl Scenario {
    fn note(&self, operation: &str) -> String {
        format!("seed={} rows={} step={} operation={operation}", self.seed, self.count, self.step)
    }
}

fn admissible(id: ItemId, count: usize, active: bool, locked: bool) -> bool {
    let index = id.as_u128();
    active && index > 0 && index <= u128::try_from(count).unwrap() && (!locked || !index.is_multiple_of(7))
}

fn snapshot(universe: &[ItemId], rng: &mut Rng, step: usize) -> (Vec<ItemId>, bool, bool) {
    // Use fixed 16-row window plus margin across all library sizes. Every
    // twentieth change deliberately overwhelms the window and tests its cap.
    let active = !step.is_multiple_of(17);
    let locked = rng.choose(2) == 0;
    let start = rng.choose(universe.len());
    let end = (start + 24).min(universe.len());
    let selected = universe[rng.choose(universe.len())];
    let current = universe[rng.choose(universe.len())];
    let next = universe[rng.choose(universe.len())];
    let viewport = if step.is_multiple_of(20) { universe } else { &universe[start..end] };
    let ids = [selected, current, next, selected, ItemId::nil()]
        .into_iter()
        .chain(viewport.iter().copied())
        .chain([current, next])
        .collect();
    (ids, active, locked)
}

fn set_snapshot(demand: &mut Demand, oracle: &mut Oracle, universe: &[ItemId], rng: &mut Rng, scenario: &Scenario) {
    let (ids, active, locked) = snapshot(universe, rng, scenario.step);
    let allowed = |id| admissible(id, universe.len(), active, locked);
    // Deliberately use ordered linear membership rather than the product's
    // hash-set priority helper for the independent expectation.
    let mut expected = Vec::new();
    for id in &ids {
        if allowed(*id) && !expected.contains(id) && expected.len() < MAX_ARTWORK {
            expected.push(*id);
        }
    }
    let wanted = prioritize(ids, allowed);
    assert_eq!(wanted, expected, "{}", scenario.note("priority"));
    assert_eq!(demand.set(wanted), oracle.set(expected), "{}", scenario.note("set"));
}

fn batch(demand: &mut Demand, oracle: &mut Oracle, rng: &mut Rng, scenario: &Scenario) {
    let actual = demand.take_batch();
    assert_eq!(actual, oracle.take(), "{}", scenario.note("batch"));
    assert!(actual.len() <= BATCH);
    assert_eq!(actual.iter().copied().collect::<BTreeSet<_>>().len(), actual.len());
    // Simulate demand reaching an independently tested native queue with
    // intermittent backpressure (no claim about actual worker permits here).
    for id in actual {
        assert!(oracle.wants(id));
        if rng.choose(3) == 0 {
            demand.defer(id);
            oracle.defer(id);
        }
    }
}

fn arbitrary(universe: &[ItemId], oracle: &Oracle, rng: &mut Rng) -> ItemId {
    // Both genuinely desired and long-departed/foreign IDs appear in completions.
    if !oracle.wanted.is_empty() && rng.choose(2) == 0 {
        oracle.wanted[rng.choose(oracle.wanted.len())]
    } else {
        universe[rng.choose(universe.len())]
    }
}

fn step(demand: &mut Demand, oracle: &mut Oracle, universe: &[ItemId], rng: &mut Rng, scenario: &Scenario) {
    let id = arbitrary(universe, oracle, rng);
    match scenario.step % 13 {
        0..=2 => set_snapshot(demand, oracle, universe, rng, scenario),
        3 | 4 => batch(demand, oracle, rng, scenario),
        5 => {
            demand.defer(id);
            oracle.defer(id);
        }
        6 | 7 => {
            let retry = rng.choose(2) == 0;
            demand.completed(id, retry);
            oracle.completed(id, retry);
        }
        8 => {
            demand.failed(id);
            oracle.mark_failed(id);
        }
        9 => {
            demand.source_changed(id);
            oracle.failed.remove(&id);
            if rng.choose(2) == 0 {
                demand.revisit();
                oracle.revisit();
            }
        }
        10 => {
            let same = oracle.wanted.clone();
            assert!(!demand.set(same.clone()), "{}", scenario.note("no-op set"));
            assert!(!oracle.set(same));
        }
        11 => {
            demand.satisfied(id);
            oracle.remaining.retain(|other| *other != id);
            oracle.blocked.remove(&id);
            oracle.failed.remove(&id);
        }
        _ => {
            // Hidden/relocked/closed page clears every demand, blocked ID and
            // failure. A later completion must not recreate any wanted UUID.
            demand.clear();
            *oracle = Oracle::default();
            demand.completed(id, true);
            oracle.completed(id, true);
            assert!(!demand.ready(), "{}", scenario.note("late completion after clear"));
        }
    }
    assert_eq!(demand.ids(), oracle.wanted, "{}", scenario.note("wanted"));
    assert_eq!(demand.ready(), !oracle.remaining.is_empty(), "{}", scenario.note("ready"));
    assert_eq!(demand.wants(id), oracle.wants(id), "{}", scenario.note("membership"));
    assert!(demand.ids().len() <= MAX_ARTWORK);
    if scenario.step.is_multiple_of(32) {
        for id in universe {
            assert_eq!(demand.wants(*id), oracle.wants(*id), "{}", scenario.note("all membership"));
        }
    }
}

#[test]
fn seeded_scroll_failure_completion_and_hidden_page_churn_matches_bounded_demand_oracle() {
    let seed = seed();
    let mut rng = Rng(seed);
    for count in [128, 512, 1000] {
        let universe: Vec<_> = (1..=count).map(|id| ItemId::from_u128(u128::try_from(id).unwrap())).collect();
        let mut demand = Demand::default();
        let mut oracle = Oracle::default();
        for index in 0..STEPS {
            let scenario = Scenario { seed, step: index, count };
            step(&mut demand, &mut oracle, &universe, &mut rng, &scenario);
        }
        let scenario = Scenario { seed, step: STEPS, count };
        for _ in 0..MAX_ARTWORK.div_ceil(BATCH) {
            assert_eq!(demand.take_batch(), oracle.take(), "{}", scenario.note("final drain"));
        }
        assert!(!demand.ready() && oracle.remaining.is_empty());
    }
}
