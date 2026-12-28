//! Independent pure staging marker/identity mutation corpus. Only synthetic
//! JSON, paths and identity numbers: never activate a profile or read any
//! actual bundle, system state, file or process.
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::{
    BUNDLE, EXECUTABLE, ID_PREFIX, Marker, ROOT_PREFIX, blocked_env, canonical_build, layout_matches, valid_marker,
};

const DEFAULT_SEED: u32 = 0x7f31_2ab5;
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
    println!("staging marker property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

fn valid_document(seed: u32, at: usize, rng: &mut Rng) -> Value {
    let nonce = format!("{:032x}", (u128::from(seed) << 64) | u128::try_from(at + 1).unwrap());
    // Alternate numerical boundary and varied valid identities; no native
    // device, inode or bundle information is read.
    let device = if at.is_multiple_of(9) { u64::MAX } else { u64::try_from(rng.choose(100_000) + 1).unwrap() };
    let inode = if at.is_multiple_of(7) { u64::MAX - 2 } else { u64::try_from(rng.choose(100_000) + 1).unwrap() };
    let from = if at.is_multiple_of(11) { u64::MAX - 1 } else { u64::try_from(rng.choose(100_000) + 1).unwrap() };
    let port = if at.is_multiple_of(13) { 65535 } else { 1 + rng.choose(65535) };
    let key = STANDARD.encode([u8::try_from(1 + rng.choose(255)).unwrap(); 32]);
    json!({
        "protocol":2, "nonce":nonce, "bundle_id":format!("{ID_PREFIX}{nonce}"),
        "feed":format!("http://127.0.0.1:{port}/appcast.xml"), "public_key":key,
        "data":"data", "socket":"ipc.sock", "sources":"sources",
        "root_dev":device, "root_ino":inode,
        "data_dev":device, "data_ino":inode+1,
        "sources_dev":device, "sources_ino":inode+2,
        "from_build":from, "target_build":from+1
    })
}

fn rejected(value: Value) -> bool {
    serde_json::from_value::<Marker>(value).map_or(true, |marker| !valid_marker(&marker))
}

fn mutate(value: &mut Value, tick: usize) {
    // Every mutation independently violates one required authority field
    // or strict JSON shape. The source document was validated first.
    let original = value.clone();
    match tick % 30 {
        0 => value["protocol"] = json!(1),
        1 => value["nonce"] = json!("A0000000000000000000000000000000"),
        2 => value["nonce"] = json!("0".repeat(33)),
        3 => value["bundle_id"] = json!("io.github.belhetile.livewall"),
        4 => value["feed"] = json!("https://127.0.0.1:123/appcast.xml"),
        5 => value["feed"] = json!("http://localhost:123/appcast.xml"),
        6 => value["feed"] = json!("http://127.0.0.2:123/appcast.xml"),
        7 => value["feed"] = json!("http://127.0.0.1:001/appcast.xml"),
        8 => value["feed"] = json!("http://127.0.0.1:65536/appcast.xml"),
        9 => value["feed"] = json!("http://127.0.0.1:1/appcast.xml?next=1"),
        10 => value["public_key"] = json!(STANDARD.encode([0u8; 32])),
        11 => value["public_key"] = json!(STANDARD.encode([1u8; 31])),
        12 => value["public_key"] = json!(format!("{}\n", original["public_key"].as_str().unwrap())),
        13 => value["data"] = json!("../data"),
        14 => value["socket"] = json!("/fixture/outside.sock"),
        15 => value["sources"] = json!("../sources"),
        16 => value["root_dev"] = json!(0),
        17 => value["root_ino"] = json!(0),
        18 => value["data_dev"] = json!(0),
        19 => value["sources_dev"] = json!(0),
        20 => value["data_ino"] = original["root_ino"].clone(),
        21 => value["sources_ino"] = original["root_ino"].clone(),
        22 => value["sources_ino"] = original["data_ino"].clone(),
        23 => value["data_ino"] = json!(0),
        24 => value["sources_ino"] = json!(0),
        25 => value["from_build"] = json!(0),
        26 => value["target_build"] = original["from_build"].clone(),
        27 => value["target_build"] = json!(-1),
        28 => value["unknown_target_proof"] = json!("fixture"),
        _ => {
            value.as_object_mut().unwrap().remove("root_dev");
        }
    }
}

#[test]
fn seeded_staging_identity_marker_mutations_reject_ambiguous_authority() {
    let seed = seed();
    let mut rng = Rng(seed);
    for tick in 0..STEPS {
        let mut document = valid_document(seed, tick, &mut rng);
        let marker: Marker = serde_json::from_value(document.clone()).unwrap();
        assert!(valid_marker(&marker), "valid marker seed={seed} case={tick}");
        let root = Path::new("/private/tmp").join(format!("{ROOT_PREFIX}{}", marker.nonce));
        let app = root.join(BUNDLE);
        let executable = app.join("Contents/MacOS").join(EXECUTABLE);
        assert!(layout_matches(&executable, &app, &root, &marker.nonce));
        let offered_copy = root.join("next").join(BUNDLE);
        assert!(!layout_matches(
            &offered_copy.join("Contents/MacOS").join(EXECUTABLE),
            &offered_copy,
            &root,
            &marker.nonce
        ));
        assert!(!layout_matches(&executable, &app, &root, "ffffffffffffffffffffffffffffffff"));
        assert!(!layout_matches(&app.join("Contents/MacOS/LiveWall"), &app, &root, &marker.nonce));
        assert_eq!(canonical_build(&marker.from_build.to_string()), Some(marker.from_build));
        assert_eq!(canonical_build(&marker.target_build.to_string()), Some(marker.target_build));
        mutate(&mut document, tick);
        assert!(rejected(document), "invalid marker accepted seed={seed} case={tick}");
    }
}

#[test]
fn staging_marker_strict_schema_duplicate_and_canonical_numeric_boundaries() {
    let document = valid_document(1, 0, &mut Rng(1));
    let raw = serde_json::to_string(&document).unwrap();
    // Decode raw duplicate member, not Value, which would discard duplicate
    // fields before the actual typed schema sees them.
    let duplicate = format!("{},\"protocol\":2}}", raw.strip_suffix('}').unwrap());
    assert!(serde_json::from_str::<Marker>(&duplicate).is_err());
    for name in document.as_object().unwrap().keys() {
        let mut missing = document.clone();
        missing.as_object_mut().unwrap().remove(name);
        assert!(serde_json::from_value::<Marker>(missing).is_err(), "missing required marker field {name}");
    }
    for text in ["", "0", "00", "01", "+1", "-1", "1.0", "1e2", " 1", "1\n", "18446744073709551616"] {
        assert!(canonical_build(text).is_none(), "noncanonical build accepted: {text:?}");
    }
    assert_eq!(canonical_build("1"), Some(1));
    assert_eq!(canonical_build(&u64::MAX.to_string()), Some(u64::MAX));
    for name in ["LIVEWALL_", "LW_", "DYLD_", "LIVEWALL_PROFILE", "LW_NEW_SETTING", "DYLD_LIBRARY_PATH"] {
        assert!(blocked_env(std::ffi::OsStr::new(name)));
    }
    for name in ["HOME", "PATH", "LIVEWALL", "LWW_OTHER", "XDYLD_LIBRARY_PATH"] {
        assert!(!blocked_env(std::ffi::OsStr::new(name)));
    }
}
