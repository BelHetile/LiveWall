//! Independent staging wire/merged-settings and bounded source policy
//! fixtures. No global capability, App, worker, updater, actual library or
//! OS adapter is initialized.
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use proto::Request;
use serde_json::{Value, json};

use super::{MAX_PNG_BYTES, open_png, request_allowed, settings_patch_allowed, validate_settings};
use crate::app::update_control::update_control_stress::{MUTATING_OR_WORK, READ_ONLY};
use crate::model::{Settings, apply_patch};

const DEFAULT_SEED: u32 = 0xa2c8_71f3;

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
    println!("staging settings property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

// Independent command-name policy against the same full 75-wire fixture
// corpus used for the *different* update reservation fence. Request payload
// admission is only one layer; actual outside path/OS/worker checks separate.
const ADMITTED: &[&str] = &[
    "status",
    "static-baseline-status",
    "current",
    "quit",
    "lock",
    "spaces",
    "windows",
    "desktop",
    "rules",
    "library-list",
    "persistence-get",
    "persistence-retry",
    "storage-get",
    "playlist-list",
    "settings-get",
    "hotkeys-get",
    "menu",
    "downloads",
    "download-status",
    "optimize-status",
    "library-add",
    "library-remove",
    "library-rename",
    "library-move",
    "folder-create",
    "folder-rename",
    "folder-delete",
    "playlist-create",
    "playlist-update",
    "playlist-delete",
    "set-geometry",
    "set-item",
    "mute",
    "unmute",
    "settings-set",
];

#[test]
fn staging_exact_wire_policy_denies_os_network_assignment_and_hotkey_mutations() {
    let mut observed = BTreeSet::new();
    let mut commands = BTreeSet::new();
    for wire in READ_ONLY.iter().chain(MUTATING_OR_WORK) {
        let request: Request = serde_json::from_str(wire).expect("actual shared wire fixture");
        let value = serde_json::to_value(&request).unwrap();
        let command = value["cmd"].as_str().unwrap();
        assert!(commands.insert(command.to_owned()));
        if request_allowed(&request) {
            observed.insert(command.to_owned());
        }
    }
    assert_eq!(commands.len(), READ_ONLY.len() + MUTATING_OR_WORK.len());
    assert_eq!(observed, ADMITTED.iter().map(|name| (*name).to_owned()).collect());

    for wire in [
        r#"{"cmd":"playlist-create","name":"Fixture","hotkey":{"key":"r","modifiers":["control"]}}"#,
        r#"{"cmd":"playlist-update","id":"fixture","hotkey":{"key":"r","modifiers":["control"]}}"#,
        r#"{"cmd":"playlist-update","id":"fixture","clear-hotkey":true}"#,
    ] {
        let request: Request = serde_json::from_str(wire).unwrap();
        assert!(!request_allowed(&request), "staging must not register even synthetic hotkeys");
    }
}

const FORBIDDEN_SETTINGS: &[&str] = &[
    "launch_at_login",
    "hotkeys",
    "scenes",
    "privacy",
    "tools",
    "workshop_show_mature_results",
    "app_rules",
    "default_screen_static_opt_in",
];

fn preserved_settings(before: &Value, after: &Value) {
    // Metadata-only updates cannot change these settings, even when the
    // ordinary JSON Merge Patch would reset a null value to unsafe defaults.
    for field in FORBIDDEN_SETTINGS {
        assert_eq!(before[field], after[field], "staging patch altered protected field {field}");
    }
}

fn candidate_patch(rng: &mut Rng, tick: usize) -> (Value, bool, bool) {
    // expected admission, expected validity of ordinary model merge.
    // The no-effect adapter separately disables actual rotation and
    // optimization even if these legacy metadata booleans are preserved.
    let flag = rng.choose(2) == 1;
    match tick % 16 {
        0 => (json!({"muted":flag,"volume":0.4}), true, true),
        1 => (json!({"auto_rotate":flag,"optimize_on_import":flag}), true, true),
        2 => (json!({"auto_rotate":null,"optimize_on_import":null}), true, true),
        3 => (json!({"appearance":{"list":flag,"tint_window":flag}}), true, true),
        4 => (json!({"appearance":null,"transition":null}), true, true),
        5 => (json!({"copy_added_files":true,"speed":1.5}), true, true),
        6 => (json!({"open_library_at_launch":flag,"dock_icon":flag}), true, true),
        7 => (json!({"volume":"not a number"}), true, false),
        8 => (json!({"appearance":42}), true, false),
        9 => (Value::Null, false, false),
        10 => (json!({}), false, false),
        11 => (json!({"copy_added_files":false,"muted":flag}), false, false),
        12 => (json!({"copy_added_files":null}), false, false),
        13 => (json!({"copy_added_files":"true"}), false, false),
        14 => {
            let field = FORBIDDEN_SETTINGS[rng.choose(FORBIDDEN_SETTINGS.len())];
            let mut patch = json!({"muted":flag});
            patch[field] = Value::Null;
            (patch, false, false)
        }
        _ => (json!({"new_unreviewed_field":true,"muted":flag}), false, false),
    }
}

#[test]
fn seeded_staging_settings_admission_and_merged_protected_fields_remain_safe() {
    let seed = seed();
    let mut rng = Rng(seed);
    let mut settings = Settings::default();
    settings.scenes.listen = false;
    settings.copy_added_files = false; // legacy metadata initially preserved, import still refused until true
    assert!(validate_settings(&settings).is_ok());
    for tick in 0..1024 {
        let (patch, expected_admit, expected_merge) = candidate_patch(&mut rng, tick);
        let before = serde_json::to_value(&settings).unwrap();
        let request = Request::SettingsSet { patch: patch.clone() };
        assert_eq!(settings_patch_allowed(&patch), expected_admit, "patch admission seed={seed} case={tick}");
        assert_eq!(request_allowed(&request), expected_admit);
        if expected_admit {
            let merged = apply_patch(&mut settings, &patch);
            assert_eq!(merged.is_ok(), expected_merge, "ordinary merge seed={seed} case={tick}");
        }
        let after = serde_json::to_value(&settings).unwrap();
        if !expected_admit || !expected_merge {
            assert_eq!(before, after, "rejected or malformed patch partially altered settings");
        } else {
            preserved_settings(&before, &after);
            assert!(validate_settings(&settings).is_ok());
        }
    }
    assert!(settings.copy_added_files);
    assert!(!settings.scenes.listen);
    let mut external = settings.clone();
    external.scenes.engine_folder = Some("/fixture/outside".into());
    assert!(validate_settings(&external).is_err());
    external.scenes.engine_folder = None;
    external.scenes.steam_account = Some("fixture-account".into());
    assert!(validate_settings(&external).is_err());
}

#[test]
fn default_static_screen_opt_in_is_legacy_false_and_never_admitted_in_staging() {
    let mut before = Settings::default();
    before.scenes.listen = false;
    assert!(!before.default_screen_static_opt_in);
    let mut historical = serde_json::to_value(&before).unwrap();
    historical.as_object_mut().unwrap().remove("default_screen_static_opt_in");
    let restored: Settings = serde_json::from_value(historical).unwrap();
    assert!(!restored.default_screen_static_opt_in);
    assert!(validate_settings(&restored).is_ok());
    for value in [json!(false), json!(true), Value::Null, json!("true"), json!(1)] {
        let patch = json!({"muted":false,"default_screen_static_opt_in":value});
        assert!(!settings_patch_allowed(&patch));
        assert!(!request_allowed(&Request::SettingsSet { patch }));
    }
    let ordinary = json!({"default_screen_static_opt_in":true});
    assert!(apply_patch(&mut before, &ordinary).is_ok());
    assert!(before.default_screen_static_opt_in);
    assert!(validate_settings(&before).is_err(), "preseeded true must not activate staging");
    for wire in [
        r#"{"cmd":"static-baseline-plan","item":"fixture"}"#,
        r#"{"cmd":"static-baseline-apply","item":"fixture","proof":"fixture-token"}"#,
        r#"{"cmd":"static-baseline-apply","item":"fixture","proof":"fixture-token","consent":true}"#,
        r#"{"cmd":"static-baseline-restore"}"#,
        r#"{"cmd":"static-baseline-restore","consent":true}"#,
    ] {
        let request: Request = serde_json::from_str(wire).unwrap();
        assert!(!request_allowed(&request), "staging must decline the dedicated system setter path");
    }
}

fn header(width: u32, height: u32) -> [u8; 33] {
    let mut bytes = [0; 33];
    bytes[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR");
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    bytes
}

fn private_dir(path: &Path) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn staging_owned_png_preflight_rejects_dimensions_size_permissions_and_nested_children() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let root = parent.join("sources");
    private_dir(&root);
    let source = root.join("fixture.png");
    let good = header(4096, 4096);
    fs::write(&source, good).unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
    let mut opened = open_png(&root, &source).unwrap();
    let mut actual = [0; 33];
    opened.read_exact(&mut actual).unwrap();
    assert_eq!(actual, good, "preflight must rewind exact anchored descriptor");
    drop(opened);
    // Header preflight is not a full PNG decode. These are deliberately tiny
    // synthetic headers and sparse size boundaries only.
    for (width, height) in [(0, 1), (1, 0), (4097, 1), (1, 4097), (u32::MAX, 1)] {
        fs::write(&source, header(width, height)).unwrap();
        assert!(open_png(&root, &source).is_err());
    }
    for payload in [&good[..0], &good[..24], &good[..32], b"not a PNG header at all............."] {
        fs::write(&source, payload).unwrap();
        assert!(open_png(&root, &source).is_err());
    }
    fs::write(&source, good).unwrap();
    let file = OpenOptions::new().write(true).open(&source).unwrap();
    file.set_len(MAX_PNG_BYTES).unwrap();
    assert!(open_png(&root, &source).is_ok());
    file.set_len(MAX_PNG_BYTES + 1).unwrap();
    assert!(open_png(&root, &source).is_err());
    file.set_len(u64::try_from(good.len()).unwrap()).unwrap();
    drop(file);
    fs::set_permissions(&source, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(open_png(&root, &source).is_err());
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
    let uppercase = root.join("fixture.PNG");
    fs::write(&uppercase, good).unwrap();
    assert!(open_png(&root, &uppercase).is_err());
    let nested = root.join("nested");
    private_dir(&nested);
    let child = nested.join("valid.png");
    fs::write(&child, good).unwrap();
    assert!(open_png(&root, &child).is_err());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(open_png(&root, &source).is_err());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(open_png(&root, &source).is_ok());
    // No original fixture bytes were removed by a negative preflight.
    assert_eq!(fs::read(&source).unwrap(), good);
    assert_eq!(fs::read(&child).unwrap(), good);
    assert_eq!(fs::read(&uppercase).unwrap(), good);
}
