//! Independent typed native authority and readback shape/property tests.
//! Every path, digest, option representation and epoch is synthetic. No FFI,
//! file capture, renderer, actual host topology or public setter is invoked.
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    ConsoleSet, DefaultAuthority, GuiEpoch, NativeConfig, Number, Options, ServerEpoch, Snapshot, SourceProof, Stamp,
};

const DEFAULT_SEED: u32 = 0x8db6_4a1f;

fn seed() -> u32 {
    let value = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(value, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("default-screen authority property seed={value}; reproduce with LIVEWALL_QA_SEED={value}");
    value
}

fn next(rng: &mut u32) -> u32 {
    *rng ^= *rng << 13;
    *rng ^= *rng >> 17;
    *rng ^= *rng << 5;
    *rng
}

fn authority(tick: u32, rng: &mut u32) -> DefaultAuthority {
    let boot = next(rng);
    let display = next(rng);
    DefaultAuthority {
        boot: Uuid::from_u128(u128::from(boot) + 1).to_string(),
        gui: GuiEpoch {
            login: 1 + next(rng) % (u32::MAX - 2),
            user: 1 + next(rng) % 50_000,
            console: ConsoleSet { present: tick.is_multiple_of(2), value: tick.is_multiple_of(2).then_some(next(rng)) },
        },
        windowserver: ServerEpoch {
            pid: 1 + next(rng) % (i32::MAX.unsigned_abs() - 1),
            start_seconds: i64::from(tick) + 1,
            start_microseconds: next(rng) % 1_000_000,
        },
        display_number: 1 + next(rng) % (u32::MAX - 1),
        physical_display: Uuid::from_u128((u128::from(display) << 64) | u128::from(tick + 1)).to_string(),
        space_number: if tick.is_multiple_of(7) { i64::MAX.unsigned_abs() } else { u64::from(next(rng)) + 1 },
    }
}

fn change_authority(original: &DefaultAuthority, field: usize) -> DefaultAuthority {
    let mut changed = original.clone();
    match field {
        0 => changed.boot = Uuid::from_u128(u128::MAX).to_string(),
        1 => changed.gui.login = if original.gui.login == 1 { 2 } else { 1 },
        2 => changed.gui.user += 1,
        3 => {
            changed.gui.console.present = !changed.gui.console.present;
            changed.gui.console.value = changed.gui.console.present.then_some(1);
        }
        4 => changed.windowserver.pid = if original.windowserver.pid == 1 { 2 } else { 1 },
        5 => changed.windowserver.start_seconds += 1,
        6 => changed.windowserver.start_microseconds = (changed.windowserver.start_microseconds + 1) % 1_000_000,
        7 => changed.display_number = if original.display_number == 1 { 2 } else { 1 },
        8 => changed.physical_display = Uuid::from_u128(u128::MAX - 1).to_string(),
        _ => changed.space_number = if original.space_number == 1 { 2 } else { 1 },
    }
    changed
}

#[test]
fn typed_authority_schema_rejects_missing_unknown_duplicate_and_invalid_values() {
    let mut rng = DEFAULT_SEED;
    let valid = authority(0, &mut rng);
    assert!(valid.valid());
    let original = serde_json::to_value(&valid).unwrap();
    for key in ["boot", "gui", "windowserver", "display_number", "physical_display", "space_number"] {
        let mut wire = original.clone();
        wire.as_object_mut().unwrap().remove(key);
        assert!(serde_json::from_value::<DefaultAuthority>(wire).is_err(), "missing key {key}");
    }
    for path in [Vec::<&str>::new(), vec!["gui"], vec!["gui", "console"], vec!["windowserver"]] {
        let mut wire = original.clone();
        let mut current = &mut wire;
        for part in path {
            current = &mut current[part];
        }
        current.as_object_mut().unwrap().insert("unexpected".into(), json!(true));
        assert!(serde_json::from_value::<DefaultAuthority>(wire).is_err());
    }
    let encoded = serde_json::to_string(&valid).unwrap();
    let duplicate = encoded.replacen("\"space_number\":", "\"space_number\":1,\"space_number\":", 1);
    assert!(serde_json::from_str::<DefaultAuthority>(&duplicate).is_err());
    for (field, value) in [
        ("display_number", json!(true)),
        ("display_number", json!(-1)),
        ("space_number", json!(1.5)),
        ("space_number", json!("2")),
        ("gui", Value::Null),
    ] {
        let mut wire = original.clone();
        wire[field] = value;
        assert!(serde_json::from_value::<DefaultAuthority>(wire).is_err());
    }
    for fault in 0..15 {
        let mut bad = valid.clone();
        match fault {
            0 => bad.boot = Uuid::nil().to_string(),
            1 => bad.boot = "not-uuid".to_owned(),
            2 => bad.physical_display = Uuid::nil().to_string(),
            3 => bad.gui.login = 0,
            4 => bad.gui.login = u32::MAX,
            5 => bad.gui.user = 0,
            6 => {
                bad.gui.console.present = true;
                bad.gui.console.value = None;
            }
            7 => {
                bad.gui.console.present = false;
                bad.gui.console.value = Some(1);
            }
            8 => bad.windowserver.pid = 0,
            9 => bad.windowserver.pid = u32::MAX,
            10 => bad.windowserver.start_seconds = 0,
            11 => bad.windowserver.start_microseconds = 1_000_000,
            12 => bad.display_number = 0,
            13 => bad.space_number = 0,
            _ => bad.space_number = u64::MAX,
        }
        assert!(!bad.valid(), "invalid authority field {fault}");
    }
}

fn proof(path: &str, byte: u8) -> SourceProof {
    SourceProof {
        stamp: Stamp {
            path: path.to_owned(),
            device: 1,
            inode: u64::from(byte) + 1,
            size: 4096,
            mtime_s: 1,
            mtime_ns: 2,
            ctime_s: 3,
            ctime_ns: 4,
            birth_s: 5,
            birth_ns: 6,
        },
        sha256: format!("{byte:02x}").repeat(32),
        kind: "png".to_owned(),
    }
}

fn snapshot(authority: DefaultAuthority, source: SourceProof) -> Snapshot {
    let path = source.stamp.path.clone();
    let parent = std::path::Path::new(&path).parent().unwrap().to_str().unwrap().to_owned();
    Snapshot {
        authority,
        source,
        native: NativeConfig {
            image_path: path.clone(),
            change_path: parent.clone(),
            new_change_path: parent,
            placement: "Crop".into(),
            background: std::array::from_fn(|_| Number { kind: "integer".into(), bits: "0".into() }),
        },
        options: Options {
            scaling: 3,
            clipping: true,
            profile: "AQIDBA==".into(),
            components: vec![
                "0000000000000000".into(),
                "0000000000000000".into(),
                "0000000000000000".into(),
                "3ff0000000000000".into(),
            ],
            model: 1,
            archive: "BQYHCA==".into(),
        },
        url: format!("file://{path}"),
    }
}

fn changed_proof(original: &SourceProof, field: usize) -> SourceProof {
    let mut changed = original.clone();
    match field {
        0 => changed.stamp.device += 1,
        1 => changed.stamp.inode += 1,
        2 => changed.stamp.size += 1,
        3 => changed.stamp.mtime_s += 1,
        4 => changed.stamp.mtime_ns += 1,
        5 => changed.stamp.ctime_s += 1,
        6 => changed.stamp.ctime_ns += 1,
        7 => changed.stamp.birth_s += 1,
        8 => changed.stamp.birth_ns += 1,
        9 => changed.sha256 = "ab".repeat(32),
        _ => changed.kind = "jpeg".into(),
    }
    changed
}

#[test]
fn seeded_exact_typed_epoch_target_and_source_readback_reject_single_field_changes() {
    let mut rng = seed();
    for tick in 0..512 {
        let epoch = authority(tick, &mut rng);
        assert!(epoch.valid());
        let roundtrip: DefaultAuthority = serde_json::from_value(serde_json::to_value(&epoch).unwrap()).unwrap();
        assert_eq!(roundtrip, epoch);
        let original = snapshot(epoch.clone(), proof("/fixture/original/home.png", 1));
        let target = proof("/fixture/managed/target.png", 2);
        let mut observed = snapshot(epoch.clone(), target.clone());
        assert!(original.valid() && observed.valid() && target.valid());
        let roundtrip: Snapshot = serde_json::from_slice(&serde_json::to_vec(&observed).unwrap()).unwrap();
        assert_eq!(roundtrip, observed);
        assert!(observed.target_matches(&original, &target));
        for field in 0..10 {
            let changed = change_authority(&epoch, field);
            assert!(changed.valid());
            assert_ne!(changed, epoch);
            let other = snapshot(changed, target.clone());
            assert!(!other.target_matches(&original, &target), "epoch field {field}");
        }
        for field in 0..11 {
            let changed = changed_proof(&target, field);
            assert!(changed.valid());
            assert_ne!(changed, target);
            let other = snapshot(epoch.clone(), changed);
            assert!(!other.target_matches(&original, &target), "source field {field}");
        }
        for variant in 0..5 {
            let mut other = observed.clone();
            match variant {
                0 => other.options.scaling = 2,
                1 => other.options.clipping = false,
                2 => other.options.profile = "FRYXGA==".into(),
                3 => other.options.components[0] = "3ff0000000000000".into(),
                _ => other.options.model += 1,
            }
            assert!(!other.target_matches(&original, &target), "public option field {variant}");
        }
        // Semantic option equality is intentionally independent of archive
        // byte layout. Native secure decode/revalidation remains separate.
        observed.options.archive = "CQoLDA==".into();
        assert!(observed.target_matches(&original, &target));
        assert_ne!(original, observed, "restoration needs the exact original snapshot, not target success");
    }
}

#[test]
fn readback_shape_rejects_invalid_source_native_configuration_and_option_bounds() {
    let mut rng = DEFAULT_SEED;
    let epoch = authority(1, &mut rng);
    let exact = snapshot(epoch, proof("/fixture/managed/target.png", 2));
    assert!(exact.valid());
    for field in 0..20 {
        let mut invalid = exact.clone();
        match field {
            0 => invalid.source.stamp.path = "relative.png".into(),
            1 => invalid.source.stamp.path = "/fixture/target\0.png".into(),
            2 => invalid.source.stamp.inode = 0,
            3 => invalid.source.stamp.size = 0,
            4 => invalid.source.stamp.size = 64 * 1024 * 1024 + 1,
            5 => invalid.source.stamp.mtime_ns = -1,
            6 => invalid.source.stamp.ctime_ns = 1_000_000_000,
            7 => invalid.source.stamp.birth_ns = -1,
            8 => invalid.source.sha256 = "ab".repeat(31),
            9 => invalid.source.sha256 = "AB".repeat(32),
            10 => invalid.source.kind = "gif".into(),
            11 => invalid.native.image_path = "/fixture/other.png".into(),
            12 => invalid.native.change_path = "/fixture/other".into(),
            13 => invalid.native.new_change_path = "/fixture/other".into(),
            14 => invalid.native.placement = "Fit".into(),
            15 => invalid.native.background[0].bits = "1".into(),
            16 => invalid.options.profile.clear(),
            17 => invalid.options.components.clear(),
            18 => invalid.options.components[0] = "bad-real".into(),
            _ => invalid.url = "https://example.invalid/fixture".into(),
        }
        assert!(!invalid.valid(), "bad readback field {field}");
        assert!(!invalid.target_matches(&exact, &exact.source));
    }
    let mut extra = serde_json::to_value(&exact).unwrap();
    extra["native"]["unreviewed"] = json!(true);
    assert!(serde_json::from_value::<Snapshot>(extra).is_err());
    let mut exact_restore = exact.clone();
    exact_restore.native.background[0] = Number { kind: "real".into(), bits: "0000000000000000".into() };
    assert!(exact_restore.valid());
    assert_ne!(exact_restore, exact, "same black appearance does not equal exact typed native original");
}
