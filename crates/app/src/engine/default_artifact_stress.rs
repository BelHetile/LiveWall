//! Independent mixed typed/legacy lease oracle. Fake paths and serialized
//! authority only; no artifact file, native readback or setter is used.
use serde_json::json;
use uuid::Uuid;

use crate::model::Library;
use crate::platform::default_screen::DefaultAuthority;

use super::{LeaseTarget, Ledger, Mode};

const DEFAULT_SEED: u32 = 0xa53d_1e87;

fn seed() -> u32 {
    let value = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(value, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("typed default-screen lease property seed={value}; reproduce with LIVEWALL_QA_SEED={value}");
    value
}

fn authority(seed: u32, epoch: u64) -> DefaultAuthority {
    let mut bits = seed;
    bits ^= bits << 13;
    bits ^= bits >> 17;
    bits ^= bits << 5;
    serde_json::from_value(json!({
        "boot":Uuid::from_u128(u128::from(seed)+1),
        "gui":{"login":1+bits%(u32::MAX-2),"user":501,"console":{"present":true,"value":1}},
        "windowserver":{"pid":1+bits%(i32::MAX.unsigned_abs()-1),"start_seconds":epoch+1,"start_microseconds":100},
        "display_number":1+bits%(u32::MAX-1),"physical_display":Uuid::from_u128((u128::from(seed)<<64)|1),
        "space_number":42
    }))
    .unwrap()
}

fn token(tick: u64, step: u64) -> Uuid {
    Uuid::from_u128((u128::from(tick + 1) << 64) | u128::from(step))
}

fn ordinary(epoch: &DefaultAuthority) -> LeaseTarget {
    LeaseTarget {
        mode: Mode::PerSpace,
        display_id: epoch.display_number,
        display_uuid: epoch.physical_display.clone(),
        space: "synthetic-legacy-space".into(),
        default_authority: None,
    }
}

fn begin_owned(ledger: &mut Ledger, target: &LeaseTarget, generation: Uuid, path: &str) -> bool {
    ledger.begin(target.clone(), generation, Some(path.to_owned()), Some(path.to_owned()))
}

#[test]
fn typed_target_schema_is_disjoint_from_opaque_empty_and_legacy_uuid_routes() {
    let epoch = authority(DEFAULT_SEED, 1);
    let valid = LeaseTarget::native_default(&epoch);
    assert!(epoch.valid() && valid.valid());
    let legacy = ordinary(&epoch);
    assert!(legacy.valid());
    let encoded = serde_json::to_value(&legacy).unwrap();
    assert!(encoded.get("default_authority").is_none());
    assert_eq!(serde_json::from_value::<LeaseTarget>(encoded).unwrap(), legacy);
    let typed = serde_json::to_value(&valid).unwrap();
    assert!(typed.get("default_authority").is_some());
    assert_eq!(serde_json::from_value::<LeaseTarget>(typed).unwrap(), valid);
    let owner = Uuid::from_u128(77);
    let mut ledger = Ledger::new(owner, &Library::default());
    for variant in 0..6 {
        let mut malformed = valid.clone();
        match variant {
            0 => malformed.mode = Mode::PerSpace,
            1 => malformed.space = "*".into(),
            2 => malformed.space = "fixture-legacy".into(),
            3 => malformed.display_id = 0,
            4 => malformed.display_id = if valid.display_id == 1 { 2 } else { 1 },
            _ => malformed.display_uuid = Uuid::nil().to_string(),
        }
        assert!(!malformed.valid(), "typed target variant {variant}");
        assert!(!begin_owned(&mut ledger, &malformed, token(0, 1), "/fixture/target.png"));
    }
    assert!(ledger.pending().is_empty());
    // The first desktop by its empty name is another target with a lease of its own.
    let mut named = legacy.clone();
    named.space.clear();
    assert!(named.valid() && named != valid);
    let mut both = ledger.clone();
    assert!(begin_owned(&mut both, &named, token(0, 2), "/fixture/target.png"));
    assert!(!both.confirm(&valid, token(0, 2), "/fixture/target.png"));
    assert!(both.confirm(&named, token(0, 2), "/fixture/target.png"));
    // A valid typed pending foreign original proof has no fake managed asset
    // record; schema validation and staging denial can therefore be tested.
    let foreign = "/fixture/original.png";
    assert!(ledger.begin(valid.clone(), token(0, 3), None, Some(foreign.to_owned())));
    assert!(ledger.validate_for(owner, false).is_ok());
    assert!(ledger.validate_for(owner, true).is_err());
    assert!(ledger.validate_for(Uuid::from_u128(78), false).is_err());
    let restored: Ledger = serde_json::from_slice(&serde_json::to_vec(&ledger).unwrap()).unwrap();
    assert_eq!(restored, ledger);
    assert!(restored.validate_for(owner, false).is_ok());
    let mut duplicate = restored.clone();
    duplicate.leases.push(duplicate.leases[0].clone());
    assert!(duplicate.validate_for(owner, false).is_err());
    let mut invalid = restored.clone();
    invalid.leases[0].target.space = "*".into();
    assert!(invalid.validate_for(owner, false).is_err());
}

#[test]
fn seeded_default_pending_never_supersedes_unknown_and_exact_restore_releases_only_own_epoch() {
    let mut rng = seed();
    for tick in 0..256_u64 {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let first_epoch = authority(rng, tick * 2);
        let changed_epoch = authority(rng, tick * 2 + 1);
        let first = LeaseTarget::native_default(&first_epoch);
        let changed = LeaseTarget::native_default(&changed_epoch);
        assert!(first.valid() && changed.valid());
        assert_ne!(first, changed, "same numeric Space and display across a new epoch is distinct");
        let previous = ordinary(&first_epoch);
        let mut ledger = Ledger::new(Uuid::from_u128(u128::from(tick) + 1), &Library::default());
        let legacy_path = "/fixture/owned/legacy.png";
        let a = "/fixture/owned/a.png";
        let b = "/fixture/owned/b.png";
        let c = "/fixture/owned/c.png";
        let original = "/fixture/original/public.png";
        let old_token = token(tick, 1);
        let first_token = token(tick, 2);
        let next_token = token(tick, 3);
        let later_token = token(tick, 4);
        let changed_token = token(tick, 5);
        let restore_token = token(tick, 6);
        assert!(begin_owned(&mut ledger, &previous, old_token, legacy_path));
        assert!(ledger.confirm(&previous, old_token, legacy_path));
        assert!(begin_owned(&mut ledger, &first, first_token, a));
        assert!(begin_owned(&mut ledger, &first, first_token, a), "same exact pending token is idempotent");
        let pending = ledger.clone();
        assert!(!begin_owned(&mut ledger, &first, first_token, b));
        assert!(!begin_owned(&mut ledger, &first, next_token, b));
        assert!(!ledger.confirm(&first, first_token, a), "generic URL confirmation cannot release typed lease");
        assert!(!ledger.confirm_default(&first, first_token, &changed_epoch, a));
        assert!(!ledger.confirm_default(&first, next_token, &first_epoch, a));
        assert!(!ledger.confirm_default(&first, first_token, &first_epoch, b));
        assert!(!ledger.abort_default_not_called(&first, next_token));
        assert_eq!(ledger, pending);
        assert!(ledger.leased(a));
        assert!(!ledger.leased(b));
        assert!(ledger.confirm_default(&first, first_token, &first_epoch, a));
        assert!(ledger.leased(a));
        assert!(ledger.leased(legacy_path));
        assert!(begin_owned(&mut ledger, &first, next_token, b));
        assert!(ledger.leased(a) && ledger.leased(b));
        // Only a proved NotCalled result may cancel the current pending token.
        assert!(!ledger.abort_default_not_called(&first, first_token));
        assert!(ledger.abort_default_not_called(&first, next_token));
        assert!(!ledger.leased(b));
        assert!(ledger.leased(a));
        assert!(begin_owned(&mut ledger, &first, later_token, c));
        assert!(!ledger.confirm_default(&first, next_token, &first_epoch, b));
        assert!(ledger.confirm_default(&first, later_token, &first_epoch, c));
        assert!(!ledger.leased(a));
        assert!(ledger.leased(c));
        // Low-level separate epochs can be recorded without ever releasing
        // previous authority; the actual App lane additionally forbids new
        // operations while any prior debt exists.
        assert!(begin_owned(&mut ledger, &changed, changed_token, b));
        assert!(!ledger.confirm_default(&first, changed_token, &changed_epoch, b));
        assert!(ledger.confirm_default(&changed, changed_token, &changed_epoch, b));
        assert!(ledger.leased(c) && ledger.leased(b) && ledger.leased(legacy_path));
        assert!(ledger.begin(changed.clone(), restore_token, None, Some(original.to_owned())));
        assert!(!ledger.confirm_default(&changed, restore_token, &first_epoch, original));
        assert!(!ledger.confirm_default(&changed, restore_token, &changed_epoch, c));
        assert!(!ledger.confirm_default(&changed, changed_token, &changed_epoch, original));
        assert!(ledger.leased(b));
        assert!(ledger.confirm_default(&changed, restore_token, &changed_epoch, original));
        assert!(!ledger.leased(b));
        assert!(ledger.leased(c) && ledger.leased(legacy_path));
        assert!(ledger.pending().is_empty());
        assert_eq!(ledger.leases.len(), 2, "restoration removed only the own exact typed lease");
    }
}
