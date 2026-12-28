//! Independent permit/cancellation/generation oracle for the real thumbnail
//! admission Queue. No image decoding, worker threads, or native app launch.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use uuid::Uuid;

use super::{Admission, CancelToken, MAX_PENDING, Queue};

const DEFAULT_SEED: u32 = 0x92ac_1635;
const STEPS: usize = 2048;
const CAPACITY: usize = 12;
const LAZY_CAPACITY: usize = 10;
const RETAINED_TOKENS: usize = 64;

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
    println!("thumbnail queue property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

struct ModelJob {
    token: CancelToken,
    essential: bool,
    cancelled: bool,
}

#[derive(Default)]
struct Oracle {
    wanted: BTreeSet<Uuid>,
    active: BTreeMap<Uuid, ModelJob>,
    retired: VecDeque<(Uuid, CancelToken)>,
    peak: usize,
    completed: usize,
    cancelled: usize,
}

impl Oracle {
    fn demand(&mut self, queue: &mut Queue, ids: &[Uuid]) {
        self.wanted = ids.iter().copied().collect();
        for (id, job) in &mut self.active {
            if !job.essential && !self.wanted.contains(id) {
                job.cancelled = true;
            }
        }
        queue.demand(ids);
    }

    fn admission(&mut self, id: Uuid, essential: bool) -> Option<Admission> {
        if !essential && !self.wanted.contains(&id) {
            return Some(Admission::Unavailable);
        }
        if let Some(job) = self.active.get_mut(&id) {
            job.essential |= essential;
            return Some(Admission::Pending);
        }
        if self.active.len() >= if essential { CAPACITY } else { LAZY_CAPACITY } {
            return Some(Admission::Deferred);
        }
        None
    }

    fn admit(&mut self, queue: &mut Queue, id: Uuid, essential: bool, note: &str) {
        let expected = self.admission(id, essential);
        let actual = queue.admit(id, essential);
        if let Some(expected) = expected {
            assert_eq!(actual.err(), Some(expected), "wrong refusal {note}");
            return;
        }
        let token = actual.unwrap_or_else(|error| panic!("unexpected admission refusal {note}: {error:?}"));
        assert!(!token.load(Ordering::Acquire), "new generation starts cancelled {note}");
        for (old_id, old) in &self.retired {
            if *old_id == id {
                assert!(!Arc::ptr_eq(&token, old), "new admission reused an old generation {note}");
            }
        }
        assert!(self.active.insert(id, ModelJob { token, essential, cancelled: false }).is_none());
        self.peak = self.peak.max(self.active.len());
    }

    fn finish(&mut self, queue: &mut Queue, id: Uuid, note: &str) {
        let job = self.active.remove(&id).expect("only a real pending job completes here");
        assert_eq!(queue.finish(id, &job.token), Some((job.cancelled, job.essential)), "completion {note}");
        self.completed += 1;
        self.cancelled += usize::from(job.cancelled);
        self.retired.push_back((id, job.token));
        if self.retired.len() > RETAINED_TOKENS {
            self.retired.pop_front();
        }
    }

    fn stale(&self, queue: &mut Queue, index: usize, note: &str) {
        let (id, old) = &self.retired[index];
        // An obsolete cancellation/completion can never release a newer
        // permit for the same UUID or mark its current token cancelled.
        old.store(true, Ordering::Release);
        assert!(queue.finish(*id, old).is_none(), "stale generation consumed a permit {note}");
        if let Some(current) = self.active.get(id) {
            assert!(!Arc::ptr_eq(old, &current.token), "generation identity reused {note}");
            assert_eq!(current.token.load(Ordering::Acquire), current.cancelled, "old token changed new job {note}");
        }
    }

    fn assert_state(&self, queue: &Queue, universe: &[Uuid], note: &str, check_all: bool) {
        assert_eq!(queue.len(), self.active.len(), "pending count {note}");
        assert!(queue.len() <= CAPACITY, "pending exceeded cap {note}");
        assert_eq!(queue.peak, self.peak, "peak {note}");
        assert_eq!(queue.completed, self.completed, "completion count {note}");
        assert_eq!(queue.cancelled, self.cancelled, "cancelled completion count {note}");
        for (id, job) in &self.active {
            assert_eq!(queue.wants(*id), self.wanted.contains(id), "demand membership {note}");
            assert_eq!(job.token.load(Ordering::Acquire), job.cancelled, "cancellation state {note}");
        }
        if check_all {
            for id in universe {
                assert_eq!(queue.wants(*id), self.wanted.contains(id), "all demand membership {note}");
            }
        }
    }
}

fn start_saturated(queue: &mut Queue, oracle: &mut Oracle, ids: &[Uuid], seed: u32) {
    let note = format!("seed={seed} forced saturation and ABA");
    oracle.demand(queue, &ids[..20]);
    for id in &ids[..LAZY_CAPACITY] {
        oracle.admit(queue, *id, false, &note);
    }
    oracle.admit(queue, ids[10], false, &note); // two reserved slots remain
    oracle.admit(queue, ids[20], true, &note);
    oracle.admit(queue, ids[21], true, &note);
    oracle.admit(queue, ids[22], true, &note);
    // Upgrade one existing lazy job before hiding; it is now essential.
    oracle.admit(queue, ids[1], true, &note);
    oracle.demand(queue, &[]);
    // Upgrading already-cancelled work never resurrects its old token.
    oracle.admit(queue, ids[0], true, &note);
    oracle.assert_state(queue, ids, &note, true);
    assert_eq!(queue.len(), CAPACITY, "cancelled workers still own their permits");

    oracle.finish(queue, ids[0], &note);
    oracle.admit(queue, ids[0], true, &note);
    oracle.stale(queue, 0, &note);
    assert_eq!(queue.len(), CAPACITY);
    oracle.assert_state(queue, ids, &note, true);
}

fn choose_active(oracle: &Oracle, rng: &mut Rng, fallback: Uuid) -> Uuid {
    if oracle.active.is_empty() {
        fallback
    } else {
        *oracle.active.keys().nth(rng.choose(oracle.active.len())).unwrap()
    }
}

#[test]
fn seeded_thumbnail_queue_churn_holds_exact_permits_and_rejects_stale_generations() {
    assert_eq!(MAX_PENDING, CAPACITY, "documented thumbnail pending cap");
    let seed = seed();
    let mut rng = Rng(seed);
    let universe: Vec<Uuid> = (1..=1000).map(Uuid::from_u128).collect();
    let mut queue = Queue::default();
    let mut oracle = Oracle::default();
    start_saturated(&mut queue, &mut oracle, &universe, seed);
    for step in 0..STEPS {
        let note = format!("seed={seed} step={step}");
        let random = universe[rng.choose(universe.len())];
        match step % 8 {
            0 | 7 => {
                let start = rng.choose(universe.len());
                let end = (start + 24).min(universe.len());
                let mut visible = universe[start..end].to_vec();
                visible.extend([random, random]); // duplicate priority producer
                oracle.demand(&mut queue, &visible);
            }
            1 | 2 => {
                let id = if rng.choose(2) == 0 && !oracle.wanted.is_empty() {
                    *oracle.wanted.iter().nth(rng.choose(oracle.wanted.len())).unwrap()
                } else {
                    random
                };
                oracle.admit(&mut queue, id, rng.choose(4) == 0, &note);
            }
            3 if !oracle.active.is_empty() => {
                let id = choose_active(&oracle, &mut rng, random);
                oracle.finish(&mut queue, id, &note);
            }
            4 if !oracle.retired.is_empty() => {
                oracle.stale(&mut queue, rng.choose(oracle.retired.len()), &note);
            }
            5 => oracle.demand(&mut queue, &[]), // hidden/relocked/new page
            6 => {
                let id = choose_active(&oracle, &mut rng, random);
                oracle.admit(&mut queue, id, true, &note);
            }
            _ => {}
        }
        oracle.assert_state(&queue, &universe, &note, step.is_multiple_of(32));
    }
    oracle.demand(&mut queue, &[]);
    while let Some(id) = oracle.active.keys().next().copied() {
        oracle.finish(&mut queue, id, "final drain");
    }
    oracle.assert_state(&queue, &universe, "final drain", true);
    assert_eq!(queue.len(), 0);
}
