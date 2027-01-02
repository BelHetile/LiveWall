//! Random signed target digests, right and damaged.
use std::fmt::Write as _;

use super::{TargetProof, strict_hex, target_proof};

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

#[test]
fn seeded_signed_target_parser_stress() {
    let mut rng = Rng(seed());
    exercise_proof(&mut rng);
}
