//! Pure one-cycle selection and canonical signed archive *claims*. Neither
//! matching a saved selection nor parsing a claim authorizes installation.
//! Sparkle authenticates the download itself; the SHA is a publisher claim,
//! not a hash of filesystem bytes read by `LiveWall`.
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

pub(super) const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;

pub(super) fn strict_hex<const N: usize>(value: &str) -> Option<[u8; N]> {
    if value.len() != N * 2 || !value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut result = [0; N];
    for (out, pair) in result.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        let nibble = |byte: u8| if byte.is_ascii_digit() { byte - b'0' } else { byte - b'a' + 10 };
        *out = (nibble(pair[0]) << 4) | nibble(pair[1]);
    }
    result.iter().any(|byte| *byte != 0).then_some(result)
}

// Structural parsing only, not Ed25519 verification, subgroup checking, or
// evidence of the bytes that the native installer opened.
fn signature(value: &str) -> Option<[u8; 64]> {
    if value.len() != 88 {
        return None;
    }
    let bytes: [u8; 64] = STANDARD.decode(value).ok()?.try_into().ok()?;
    (bytes != [0; 64] && STANDARD.encode(bytes) == value).then_some(bytes)
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ArchiveCommitment {
    url: String,
    length: u64,
    sha256: [u8; 32],
    signature: [u8; 64],
}

impl ArchiveCommitment {
    // The caller must independently verify the signed item status and exact
    // parsed and signed production URLs before constructing this snapshot.
    pub(super) fn parse(url: String, length: u64, sha256: &str, ed: &str) -> Option<Self> {
        if url.is_empty() || !(1..=MAX_ARCHIVE_BYTES).contains(&length) {
            return None;
        }
        Some(Self { url, length, sha256: strict_hex(sha256)?, signature: signature(ed)? })
    }
}

/// A successful new check must explicitly open this slot; a duplicate,
/// mismatch, or abandoned selection poisons it until a new check. The
/// payload's freshness and identity are verified by the main-thread caller.
#[derive(Default)]
pub(super) enum FreshSelection<T> {
    Waiting,
    Selected(T),
    Displayed(T),
    #[default]
    Spent,
}

impl<T> FreshSelection<T> {
    pub(super) fn begin(&mut self) {
        *self = Self::Waiting;
    }

    pub(super) fn select(&mut self, proof: T) -> bool {
        if matches!(self, Self::Waiting) {
            *self = Self::Selected(proof);
            true
        } else {
            self.invalidate();
            false
        }
    }

    pub(super) fn display(&mut self, matches: impl FnOnce(&T) -> bool) -> bool {
        match std::mem::replace(self, Self::Spent) {
            Self::Selected(proof) if matches(&proof) => {
                *self = Self::Displayed(proof);
                true
            }
            _ => false,
        }
    }

    // Consume before any reservation attempt. Even a failed reservation must
    // not replay this offer; the caller must still obtain a durable reservation.
    pub(super) fn consume(&mut self, matches: impl FnOnce(&T) -> bool) -> bool {
        match std::mem::replace(self, Self::Spent) {
            Self::Displayed(proof) => matches(&proof),
            _ => false,
        }
    }

    pub(super) fn invalidate(&mut self) {
        *self = Self::Spent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim() -> ArchiveCommitment {
        ArchiveCommitment::parse(
            "https://example.invalid/update.zip".into(),
            9,
            &"ab".repeat(32),
            &STANDARD.encode([1; 64]),
        )
        .unwrap()
    }

    #[test]
    fn canonical_sha_and_signature_are_structural_claims_only() {
        let url = "https://example.invalid/update.zip".to_owned();
        let digest = "ab".repeat(32);
        let sig = STANDARD.encode([1; 64]);
        assert!(ArchiveCommitment::parse(url.clone(), 9, &digest, &sig).is_some());
        for malformed in [
            String::new(),
            "00".repeat(32),
            digest.to_uppercase(),
            format!(" {digest}"),
            "ab".repeat(31),
            "g0".repeat(32),
        ] {
            assert!(ArchiveCommitment::parse(url.clone(), 9, &malformed, &sig).is_none());
        }
        for malformed in [
            String::new(),
            format!(" {sig}"),
            format!("{sig}\n"),
            sig.trim_end_matches('=').to_owned(),
            // 64 bytes end with two padding characters; nonzero unused bits
            // in the last encoded sextet are not a canonical signature.
            format!("{}AR==", &sig[..84]),
            STANDARD.encode([1; 63]),
            STANDARD.encode([1; 65]),
            STANDARD.encode([0; 64]),
        ] {
            assert!(ArchiveCommitment::parse(url.clone(), 9, &digest, &malformed).is_none());
        }
        for length in [0, MAX_ARCHIVE_BYTES + 1, u64::MAX] {
            assert!(ArchiveCommitment::parse(url.clone(), length, &digest, &sig).is_none());
        }
        assert!(ArchiveCommitment::parse(url, MAX_ARCHIVE_BYTES, &digest, &sig).is_some());
    }

    #[derive(PartialEq, Eq)]
    struct Proof {
        generation: u64,
        check: isize,
        object: u64,
        source: [u8; 32],
        archive: ArchiveCommitment,
    }

    fn proof() -> Proof {
        Proof { generation: 1, check: 0, object: 7, source: [5; 32], archive: claim() }
    }

    #[test]
    fn only_selected_and_displayed_one_time_offer_is_consumed() {
        let mut slot = FreshSelection::default();
        assert!(!slot.select(proof()));
        assert!(!slot.display(|_| true));
        slot.begin();
        assert!(!slot.display(|_| true)); // no fresh delegate observation
        assert!(!slot.select(proof()));
        slot.begin();
        assert!(slot.select(proof()));
        assert!(slot.display(|p| p == &proof()));
        assert!(slot.consume(|p| p == &proof()));
        assert!(!slot.consume(|_| true));
        assert!(!slot.select(proof()));
    }

    #[test]
    fn duplicate_selection_display_and_unshown_consume_poison_slot() {
        let mut slot = FreshSelection::default();
        slot.begin();
        assert!(slot.select(proof()));
        assert!(!slot.select(proof()));
        assert!(!slot.display(|_| true));
        slot.begin();
        assert!(slot.select(proof()));
        assert!(!slot.consume(|_| true));
        assert!(!slot.display(|_| true));
        slot.begin();
        assert!(slot.select(proof()));
        assert!(slot.display(|_| true));
        assert!(!slot.display(|_| true));
        assert!(!slot.consume(|_| true));
    }

    #[test]
    fn exact_tuple_change_before_display_or_modal_return_poison_slot() {
        for field in 0..8 {
            let mismatch = |candidate: &Proof| {
                let mut changed = proof();
                match field {
                    0 => changed.generation += 1,
                    1 => changed.check += 1,
                    2 => changed.object += 1,
                    3 => changed.source[0] ^= 1,
                    4 => changed.archive.url.push_str(".other"),
                    5 => changed.archive.length += 1,
                    6 => changed.archive.sha256[0] ^= 1,
                    _ => changed.archive.signature[0] ^= 1,
                }
                candidate == &changed
            };
            let mut slot = FreshSelection::default();
            slot.begin();
            assert!(slot.select(proof()));
            assert!(!slot.display(mismatch));
            assert!(!slot.consume(|_| true));
            slot.begin();
            assert!(slot.select(proof()));
            assert!(slot.display(|_| true));
            assert!(!slot.consume(mismatch));
            assert!(!slot.consume(|_| true));
        }
    }

    #[test]
    fn abandoned_check_cannot_be_replayed_in_later_cycle() {
        let mut slot = FreshSelection::default();
        slot.begin();
        assert!(slot.select(proof()));
        assert!(slot.display(|_| true));
        slot.invalidate();
        assert!(!slot.consume(|_| true));
        slot.begin();
        let mut new = proof();
        new.generation = 2;
        assert!(slot.select(new));
        assert!(!slot.display(|p| p == &proof()));
        assert!(!slot.consume(|_| true));
    }
}
