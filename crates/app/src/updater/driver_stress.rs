//! Independent pure signed-target parser and installation-flow stress.
//! No Sparkle object, application, feed, real installer or native callback
//! invoked. The pinned framework's serialized kind-only terminal callback
//! assumption is not proved by these synthetic events.
use std::fmt::Write as _;

use super::{Flow, Phase, TargetProof, strict_hex, target_proof};

const DEFAULT_SEED: u32 = 0x9438_2c51;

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
    println!("signed target/driver property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

fn bytes<const N: usize>(rng: &mut Rng) -> [u8; N] {
    let mut output = std::array::from_fn(|_| u8::try_from(rng.choose(256)).unwrap());
    // Ensure nonzero and an actual lowercase hexadecimal letter.
    output[0] = 0xab;
    output
}

fn hex(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

fn corrupted(mut text: String, kind: usize) -> String {
    match kind % 8 {
        0 => text.pop().map_or_else(String::new, |_| text),
        1 => text.to_uppercase(),
        2 => format!("{text} "),
        3 => format!("\0{}", &text[1..]),
        4 => format!("g{}", &text[1..]),
        5 => "0".repeat(text.len()),
        6 => format!("＋{}", &text[1..]),
        _ => format!("{text}\n"),
    }
}

fn exercise_proof(rng: &mut Rng) {
    for tick in 0..1024 {
        let cdhash = bytes::<20>(rng);
        let executable = bytes::<32>(rng);
        let cd = hex(&cdhash);
        let exe = hex(&executable);
        assert_eq!(strict_hex(&cd), Some(cdhash));
        assert_eq!(strict_hex(&exe), Some(executable));
        assert_eq!(target_proof(1, &cd, &exe), Some(TargetProof { cdhash, executable }));
        let other_status = [-2, -1, 0, 2, 3, isize::MIN, isize::MAX][rng.choose(7)];
        assert!(target_proof(other_status, &cd, &exe).is_none());
        let bad_cd = corrupted(cd.clone(), tick);
        let bad_exe = corrupted(exe.clone(), tick + 3);
        assert!(strict_hex::<20>(&bad_cd).is_none());
        assert!(strict_hex::<32>(&bad_exe).is_none());
        assert!(target_proof(1, &bad_cd, &exe).is_none());
        assert!(target_proof(1, &cd, &bad_exe).is_none());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OraclePhase {
    Offer,
    Reserved,
    Prepared,
    Authorized,
    Complete,
}

#[derive(Clone, Copy)]
struct OracleCycle {
    generation: u64,
    check: isize,
    phase: OraclePhase,
    token: Option<u64>,
}

#[derive(Default)]
struct Model {
    epoch: u64,
    cycle: Option<OracleCycle>,
    uncertain: bool,
    held: Option<u64>,
}

impl Model {
    fn begin(&mut self, flow: &mut Flow<u64>, check: isize) {
        let allowed = !self.uncertain && self.cycle.is_none() && [0, 1, 2].contains(&check) && self.epoch < u64::MAX;
        assert_eq!(flow.begin(check), allowed);
        if allowed {
            self.epoch += 1;
            self.cycle = Some(OracleCycle { generation: self.epoch, check, phase: OraclePhase::Offer, token: None });
        } else if self.cycle.is_some() {
            self.uncertain = true;
        }
    }

    fn current(&self, generation: u64) -> bool {
        !self.uncertain && self.cycle.is_some_and(|cycle| cycle.generation == generation)
    }

    fn reserve(&mut self, flow: &mut Flow<u64>, generation: u64, token: u64) {
        let allowed = self.current(generation) && self.cycle.is_some_and(|cycle| cycle.phase == OraclePhase::Offer);
        assert_eq!(flow.reserve(generation, token), allowed);
        if allowed {
            let cycle = self.cycle.as_mut().unwrap();
            cycle.phase = OraclePhase::Reserved;
            cycle.token = Some(token);
        }
    }

    fn prepare(&mut self, flow: &mut Flow<u64>) {
        flow.prepared();
        match self.cycle.as_mut() {
            Some(cycle) => {
                match cycle.phase {
                    OraclePhase::Offer | OraclePhase::Reserved => cycle.phase = OraclePhase::Prepared,
                    OraclePhase::Prepared | OraclePhase::Authorized | OraclePhase::Complete => {}
                }
                self.uncertain |= cycle.token.is_none();
            }
            None => self.uncertain = true,
        }
    }

    fn authorize(&mut self, flow: &mut Flow<u64>, generation: u64) {
        let allowed = self.current(generation)
            && self.cycle.is_some_and(|c| c.phase == OraclePhase::Prepared && c.token.is_some());
        assert_eq!(flow.authorize(generation), allowed);
        if allowed {
            self.cycle.as_mut().unwrap().phase = OraclePhase::Authorized;
        }
    }

    fn complete(&mut self, flow: &mut Flow<u64>) {
        flow.installed();
        if !self.uncertain
            && let Some(cycle) = self.cycle.as_mut()
            && cycle.phase == OraclePhase::Authorized
            && cycle.token.is_some()
        {
            cycle.phase = OraclePhase::Complete;
        }
    }

    fn hold_product_install(&mut self, flow: &mut Flow<u64>, check: isize) {
        let expected = self
            .cycle
            .is_some_and(|cycle| cycle.check == check && cycle.phase == OraclePhase::Complete && cycle.token.is_some());
        assert_eq!(flow.hold_installed(check), expected);
        if expected {
            self.uncertain = true;
        }
    }

    fn terminal(&mut self, flow: &mut Flow<u64>, check: isize) {
        let expected = match self.cycle {
            Some(cycle) if cycle.check == check => {
                self.cycle = None;
                if self.uncertain || matches!(cycle.phase, OraclePhase::Prepared | OraclePhase::Authorized) {
                    self.uncertain = true;
                    if cycle.token.is_some() {
                        self.held = cycle.token;
                    }
                    None
                } else {
                    cycle.token
                }
            }
            _ => None,
        };
        assert_eq!(flow.terminal(check), expected);
    }

    fn assert_state(&self, flow: &Flow<u64>) {
        assert_eq!(flow.generation, self.epoch);
        assert_eq!(flow.uncertain, self.uncertain);
        assert_eq!(flow.held, self.held);
        let actual = flow.active.map(|cycle| (cycle.generation, cycle.check, cycle.phase, cycle.token));
        let expected = self.cycle.map(|cycle| {
            let phase = match cycle.phase {
                OraclePhase::Offer => Phase::Offer,
                OraclePhase::Reserved => Phase::Reserved,
                OraclePhase::Prepared => Phase::MayBePrepared,
                OraclePhase::Authorized => Phase::FinalAuthorized,
                OraclePhase::Complete => Phase::Installed,
            };
            (cycle.generation, cycle.check, phase, cycle.token)
        });
        assert_eq!(actual, expected);
        for generation in [0, self.epoch.saturating_sub(1), self.epoch, self.epoch.saturating_add(1)] {
            let current = self.current(generation);
            assert_eq!(flow.current(generation), current);
            let cycle = self.cycle.filter(|_| current);
            assert_eq!(flow.can_reserve(generation), cycle.is_some_and(|c| c.phase == OraclePhase::Offer));
            assert_eq!(
                flow.can_authorize(generation),
                cycle.is_some_and(|c| c.phase == OraclePhase::Prepared && c.token.is_some())
            );
            assert_eq!(
                flow.prepared_token(generation),
                cycle
                    .filter(|c| matches!(c.phase, OraclePhase::Prepared | OraclePhase::Authorized))
                    .and_then(|c| c.token)
            );
        }
    }
}

fn exercise_flow(rng: &mut Rng) {
    // Independent sessions avoid falsely testing a product reset of a held
    // ambiguous installation. No real updater can discard that hold.
    for session in 0..128u64 {
        let mut flow = Flow::default();
        let mut model = Model::default();
        // Force exact successful initial offer, stale authorization and
        // duplicate final callbacks before the randomized trace.
        let check = isize::try_from(rng.choose(3)).unwrap();
        model.begin(&mut flow, check);
        let generation = model.epoch;
        model.reserve(&mut flow, generation, session * 100 + 1);
        model.prepare(&mut flow);
        model.authorize(&mut flow, generation - 1);
        model.authorize(&mut flow, generation);
        model.authorize(&mut flow, generation);
        model.prepare(&mut flow); // prepared notification cannot regress final authorization
        if session.is_multiple_of(2) {
            model.complete(&mut flow);
        }
        // Outgoing product success retains marker authority until exact new
        // process proof. Wrong-kind and preinstalled callbacks cannot claim it.
        model.hold_product_install(&mut flow, (check + 1) % 3);
        if session.is_multiple_of(4) || !session.is_multiple_of(2) {
            model.hold_product_install(&mut flow, check);
        }
        model.terminal(&mut flow, check);
        model.assert_state(&flow);
        for tick in 0..32u64 {
            let generation = [0, model.epoch, model.epoch.saturating_sub(1), model.epoch + 1][rng.choose(4)];
            let check = [-1, 0, 1, 2, 3][rng.choose(5)];
            match rng.choose(8) {
                0 => model.begin(&mut flow, check),
                1 => model.reserve(&mut flow, generation, session * 100 + tick + 2),
                2 => model.prepare(&mut flow),
                3 => model.authorize(&mut flow, generation),
                4 => model.complete(&mut flow),
                5 => model.terminal(&mut flow, check),
                6 => model.hold_product_install(&mut flow, check),
                _ => model.assert_state(&flow),
            }
            model.assert_state(&flow);
        }
    }
    let mut exhausted = Flow::<u64> { generation: u64::MAX, ..Flow::default() };
    assert!(!exhausted.begin(0));
    assert!(exhausted.active.is_none());
}

#[test]
fn seeded_signed_target_parser_and_driver_final_authorization_hold_stress() {
    let mut rng = Rng(seed());
    exercise_proof(&mut rng);
    exercise_flow(&mut rng);
}
