//! Independent production offer syntax oracle. No native URL object,
//! application, feed download or installer is invoked.
use super::{ProductionListing, production_version, target_proof};

const BASE: &str = "https://github.com/BelHetile/LiveWall/releases";
const MAX: u64 = 512 * 1024 * 1024;
const DEFAULT_SEED: u32 = 0x7d49_a321;

fn seed() -> u32 {
    let value = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(value, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("production listing property seed={value}; reproduce with LIVEWALL_QA_SEED={value}");
    value
}

fn next(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}

struct Fixture {
    current: String,
    version: String,
    archive: String,
    info: String,
    description: String,
    length: u64,
    length_text: String,
}

impl Fixture {
    fn new(current: String, version: String, length: u64) -> Self {
        Self {
            current,
            archive: format!("{BASE}/download/v{version}/LiveWall-macOS.zip"),
            info: format!("{BASE}/tag/v{version}"),
            description: format!("LiveWall {version}. Full release notes are available on the release page."),
            version,
            length,
            length_text: length.to_string(),
        }
    }

    fn listing(&self) -> ProductionListing<'_> {
        ProductionListing {
            current_version: &self.current,
            version: &self.version,
            signed_version: &self.version,
            file_url: &self.archive,
            signed_file_url: &self.archive,
            info_url: Some(&self.info),
            signed_info_url: Some(&self.info),
            release_notes: None,
            full_release_notes: None,
            install_type: "application",
            enclosure_type: "application/octet-stream",
            delta: false,
            length: self.length,
            signed_length: &self.length_text,
            description: Some(&self.description),
            description_format: Some("plain-text"),
        }
    }
}

fn variants(url: &str) -> Vec<String> {
    vec![
        url.replace("https://", "http://"),
        url.replace("https://", "HTTPS://"),
        url.replace("github.com", "Github.com"),
        url.replace("github.com", "github.com.example.invalid"),
        url.replace("github.com", "github.com@outside.invalid"),
        url.replace("github.com", "outside.invalid@github.com"),
        url.replace("github.com", "github.com:443"),
        url.replace("github.com", "github.com."),
        url.replace("https://", "//"),
        url.replace("/BelHetile/", "/belhetile/"),
        url.replace("/LiveWall/", "/livewall/"),
        url.replace("/LiveWall/", "/LiveWall-other/"),
        url.replace("/LiveWall/", "/%4civeWall/"),
        url.replace("/releases/", "/releases//"),
        url.replace("/releases/", "/releases/./"),
        url.replace("/releases/", "/releases/fixture/../"),
        url.replace("/releases/", "/releases/%2e/"),
        url.replace("/releases/", "/releases\\/"),
        url.replace("/v", "/V"),
        format!("{url}/"),
        format!("{url}?download=1"),
        format!("{url}#asset"),
        format!("{url}\n"),
        format!(" {url}"),
        url.replacen("/v", "/v0", 1),
    ]
}

#[test]
fn production_version_uses_only_three_canonical_bounded_decimal_components() {
    for (text, expected) in
        [("0.0.0", [0, 0, 0]), ("2.17.3", [2, 17, 3]), ("999999999.0.999999999", [999_999_999, 0, 999_999_999])]
    {
        assert_eq!(production_version(text), Some(expected));
    }
    for text in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "v1.2.3",
        "01.2.3",
        "1.02.3",
        "1.2.03",
        "1.2.3-beta",
        "1.2.3+build",
        "1.2.-3",
        "+1.2.3",
        "1.2.3 ",
        " 1.2.3",
        "1.2.3\0",
        "１.2.3",
        "1..3",
        "1.2.",
        ".2.3",
        "1000000000.2.3",
        "1.4294967295.3",
        "1.2.9999999999",
    ] {
        assert!(production_version(text).is_none(), "invalid semantic release {text:?}");
    }
}

#[test]
fn seeded_exact_production_url_and_signed_public_field_mismatches_fail_closed() {
    let mut state = seed();
    for tick in 0..256_u64 {
        let major = next(&mut state) % 1_000_000_000;
        let minor = next(&mut state) % 1_000_000_000;
        let patch = 1 + next(&mut state) % 999_999_999;
        let length = match tick % 4 {
            0 => 1,
            1 => MAX,
            _ => 1 + u64::from(next(&mut state)) % MAX,
        };
        let fixture =
            Fixture::new(format!("{major}.{minor}.{}", patch - 1), format!("{major}.{minor}.{patch}"), length);
        assert_eq!(production_version(&fixture.version), Some([major, minor, patch]));
        assert!(fixture.listing().valid());
        for (archive, base_url) in [(true, &fixture.archive), (false, &fixture.info)] {
            for changed in variants(base_url) {
                assert_ne!(&changed, base_url);
                for mask in 1..=3 {
                    let mut listing = fixture.listing();
                    if archive {
                        if mask & 1 != 0 {
                            listing.file_url = &changed;
                        }
                        if mask & 2 != 0 {
                            listing.signed_file_url = &changed;
                        }
                    } else {
                        if mask & 1 != 0 {
                            listing.info_url = Some(&changed);
                        }
                        if mask & 2 != 0 {
                            listing.signed_info_url = Some(&changed);
                        }
                    }
                    assert!(!listing.valid(), "archive={archive}, signed/public mask={mask}, changed={changed:?}");
                }
            }
        }
        let cd = "ab".repeat(20);
        let sha = "12".repeat(32);
        assert!(target_proof(1, &cd, &sha).is_some());
        assert!(target_proof(0, &cd, &sha).is_none());
        assert!(target_proof(1, &cd.to_uppercase(), &sha).is_none());
        assert!(target_proof(1, &cd, &"0".repeat(64)).is_none());
    }
}

#[test]
fn exact_release_listing_rejects_replay_missing_fields_and_unsafe_enclosure() {
    let fixture = Fixture::new("2.3.0".to_owned(), "2.3.1".to_owned(), 100);
    assert!(fixture.listing().valid());
    for current in ["2.3.1", "2.3.2", "3.0.0", "2.03.0", "v2.3.0", ""] {
        let mut listing = fixture.listing();
        listing.current_version = current;
        assert!(!listing.valid());
    }
    let other_archive = fixture.archive.replace("LiveWall-macOS.zip", "LiveWall.dmg");
    let other_release = fixture.info.replace("v2.3.1", "v2.3.0");
    let mut listing = fixture.listing();
    listing.file_url = &other_archive;
    listing.signed_file_url = &other_archive;
    assert!(!listing.valid());
    let mut listing = fixture.listing();
    listing.info_url = Some(&other_release);
    listing.signed_info_url = Some(&other_release);
    assert!(!listing.valid());
    for bad_field in 0..15 {
        let mut listing = fixture.listing();
        match bad_field {
            0 => listing.signed_version = "2.3.2",
            1 => listing.info_url = None,
            2 => listing.signed_info_url = None,
            3 => listing.release_notes = Some("https://outside.invalid"),
            4 => listing.full_release_notes = Some("https://outside.invalid"),
            5 => listing.install_type = "package",
            6 => listing.enclosure_type = "application/zip",
            7 => listing.delta = true,
            8 => listing.length = 0,
            9 => listing.length = MAX + 1,
            10 => listing.signed_length = "0100",
            11 => listing.signed_length = "101",
            12 => listing.description = None,
            13 => listing.description = Some("Unexpected HTML or text"),
            _ => listing.description_format = Some("html"),
        }
        assert!(!listing.valid(), "bad metadata field {bad_field}");
    }
    let mut listing = fixture.listing();
    listing.description_format = None;
    assert!(!listing.valid());
    for bad in ["+100", "100\n", " 100", "１００", "-1", "1e2", "18446744073709551616"] {
        let mut listing = fixture.listing();
        listing.signed_length = bad;
        assert!(!listing.valid());
    }
    // Lexicographic numeric ordering across decimal seams, not string ordering.
    for (current, target) in [("2.9.9", "2.10.0"), ("9.999.999", "10.0.0"), ("0.0.0", "0.0.1")] {
        let fixture = Fixture::new(current.to_owned(), target.to_owned(), MAX);
        assert!(fixture.listing().valid());
    }
}
