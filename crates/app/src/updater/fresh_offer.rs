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

/// The isolated, explicitly sealed Stage fixture is its own trust domain.
/// This accepts only the generated 9001 -> 9002 loopback offer. Its SHA and
/// signature are signed item commitments, not observations of downloaded bytes.
#[cfg(feature = "staging-support")]
pub(super) struct StageArchiveListing<'a> {
    pub feed: &'a str,
    pub status: isize,
    pub parsed_build: u64,
    pub signed_build: &'a str,
    pub version: &'a str,
    pub signed_version: &'a str,
    pub file_url: &'a str,
    pub signed_url: &'a str,
    pub length: u64,
    pub signed_length: &'a str,
    pub install_type: &'a str,
    pub enclosure_type: &'a str,
    pub alternate: bool,
    pub description: &'a str,
    pub description_format: &'a str,
    pub sha256: &'a str,
    pub signature: &'a str,
}

#[cfg(feature = "staging-support")]
impl StageArchiveListing<'_> {
    pub(super) fn commitment(&self) -> Option<ArchiveCommitment> {
        let port = self.feed.strip_prefix("http://127.0.0.1:")?.strip_suffix("/appcast.xml")?;
        let number = port.parse::<u16>().ok()?;
        if number == 0 || port != number.to_string() {
            return None;
        }
        let archive = format!("http://127.0.0.1:{port}/update.zip");
        if self.status != 1
            || self.parsed_build != 9002
            || self.signed_build != "9002"
            || self.version != "9.0.2"
            || self.signed_version != self.version
            || self.file_url != archive
            || self.signed_url != archive
            || self.signed_length != self.length.to_string()
            || self.install_type != "application"
            || self.enclosure_type != "application/octet-stream"
            || self.alternate
            || self.description != "Disposable local full-product staging fixture."
            || self.description_format != "plain-text"
        {
            return None;
        }
        ArchiveCommitment::parse(archive, self.length, self.sha256, self.signature)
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

    #[cfg(feature = "staging-support")]
    #[test]
    fn stage_claim_requires_exact_sealed_fixture_listing_and_canonical_archive() {
        let hash = "ab".repeat(32);
        let sig = STANDARD.encode([1; 64]);
        let valid = || StageArchiveListing {
            feed: "http://127.0.0.1:49152/appcast.xml",
            status: 1,
            parsed_build: 9002,
            signed_build: "9002",
            version: "9.0.2",
            signed_version: "9.0.2",
            file_url: "http://127.0.0.1:49152/update.zip",
            signed_url: "http://127.0.0.1:49152/update.zip",
            length: 9,
            signed_length: "9",
            install_type: "application",
            enclosure_type: "application/octet-stream",
            alternate: false,
            description: "Disposable local full-product staging fixture.",
            description_format: "plain-text",
            sha256: &hash,
            signature: &sig,
        };
        let expected = valid().commitment().unwrap();
        assert!(valid().commitment().is_some_and(|claim| claim == expected));
        // A structurally valid but changed commitment cannot replay the
        // selected item after the modal, even with a valid fresh Stage shape.
        let other_hash = "cd".repeat(32);
        let mut changed = valid();
        changed.sha256 = &other_hash;
        let changed = changed.commitment().unwrap();
        let mut slot = FreshSelection::default();
        slot.begin();
        assert!(slot.select(expected.clone()));
        assert!(slot.display(|proof| proof == &expected));
        assert!(!slot.consume(|proof| proof == &changed));
        assert!(!slot.consume(|proof| proof == &expected));
        for change in 0..19 {
            let mut item = valid();
            match change {
                0 => item.feed = "http://localhost:49152/appcast.xml",
                1 => item.feed = "http://127.0.0.1:049152/appcast.xml",
                2 => item.feed = "http://127.0.0.1:0/appcast.xml",
                3 => item.status = 0,
                4 => item.parsed_build = 9003,
                5 => item.signed_build = "09002",
                6 => item.version = "9.0.3",
                7 => item.signed_version = "9.0.3",
                8 => item.file_url = "http://127.0.0.1:49152/update.zip?x=1",
                9 => item.signed_url = "http://127.0.0.1:49153/update.zip",
                10 => item.length = 0,
                11 => item.signed_length = "09",
                12 => item.install_type = "package",
                13 => item.enclosure_type = "application/zip",
                14 => item.alternate = true,
                15 => item.description = "Other fixture",
                16 => item.description_format = "html",
                17 => item.sha256 = "bad",
                _ => item.signature = "bad",
            }
            assert!(item.commitment().is_none(), "accepted invalid staging item {change}");
        }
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
