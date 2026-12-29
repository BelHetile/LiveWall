//! Pure one-shot consent, readback settling and durable-record lifecycle.
//! Every identity and media proof below is synthetic; no native API or file
//! access, and no use of the real clock beyond constructing synthetic Instants.
use super::{MATCHES, PLAN_TTL, Plan, Record, Stage, StaticLane, VERSION, Watch};
use crate::engine::desktop::Mode;
use crate::platform::default_screen::Snapshot;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use uuid::Uuid;

fn snapshot(path: &str, ordinal: u64) -> Snapshot {
    let dir = path.rsplit_once('/').unwrap().0;
    let value = json!({
        "authority": {
            "boot": Uuid::from_u128(1),
            "gui": {"login": 2, "user": 501, "console": {"present":false}},
            "windowserver": {"pid":3, "start_seconds":4, "start_microseconds":5},
            "display_number":17, "physical_display":Uuid::from_u128(6), "space_number":42
        },
        "native": {"image_path":path, "change_path":dir, "new_change_path":dir, "placement":"Crop",
            "background":[{"kind":"integer","bits":"0"},{"kind":"integer","bits":"0"},{"kind":"integer","bits":"0"}]},
        "options": {"scaling":3, "clipping":true, "profile":"YQ==", "archive":"YQ==", "model":1,
            "components":["0000000000000000","0000000000000000","0000000000000000","3ff0000000000000"]},
        "url": format!("file://{path}"),
        "source": {"stamp": {"path":path, "device":1, "inode":ordinal, "size":4096,
            "mtime_s":1,"mtime_ns":2,"ctime_s":3,"ctime_ns":4,"birth_s":5,"birth_ns":6},
            "sha256": format!("{ordinal:02x}").repeat(32), "kind":"png"},
    });
    let decoded: Snapshot = serde_json::from_value(value).expect("fixture schema");
    assert!(decoded.valid());
    decoded
}

fn altered(value: &Snapshot, change: impl FnOnce(&mut Value)) -> Snapshot {
    let mut wire = serde_json::to_value(value).unwrap();
    change(&mut wire);
    serde_json::from_value(wire).unwrap()
}

fn record() -> (Record, Snapshot) {
    let original = snapshot("/fixture/original.png", 1);
    let target = snapshot("/fixture/owned/target.png", 2);
    (
        Record {
            v: VERSION,
            item: Uuid::from_u128(7),
            revision: Uuid::from_u128(8),
            original,
            target: target.source.clone(),
            stage: Stage::Requested,
        },
        target,
    )
}

#[test]
fn one_item_token_is_usable_only_inside_exact_monotonic_three_way_consent_window() {
    let (record, _) = record();
    let created = Instant::now();
    let plan = Plan {
        token: Uuid::from_u128(9),
        created,
        item: record.item,
        original: record.original,
        target: record.target,
    };
    assert!(plan.usable(plan.item, plan.token, created));
    assert!(plan.usable(plan.item, plan.token, (created + PLAN_TTL).checked_sub(Duration::from_nanos(1)).unwrap()));
    assert!(plan.usable(plan.item, plan.token, created + PLAN_TTL));
    assert!(!plan.usable(plan.item, plan.token, created + PLAN_TTL + Duration::from_nanos(1)));
    assert!(!plan.usable(plan.item, plan.token, created.checked_sub(Duration::from_nanos(1)).unwrap()));
    assert!(!plan.usable(Uuid::from_u128(10), plan.token, created));
    assert!(!plan.usable(plan.item, Uuid::from_u128(10), created));
}

#[test]
fn watch_requires_three_consecutive_semantically_equal_readbacks_without_miss() {
    let (_, target) = record();
    // Different secure archive ordering is not different public option
    // semantics; equality still requires all normalized values unchanged.
    let same = altered(&target, |wire| wire["options"]["archive"] = json!("Yg=="));
    let changed = altered(&target, |wire| wire["authority"]["windowserver"]["start_seconds"] = json!(5));
    assert_eq!(target, same);
    assert_ne!(target, changed);
    assert_eq!(MATCHES, 3);

    let mut watch = Watch::new();
    assert!(!watch.observe(target.clone()));
    assert!(!watch.observe(same.clone()));
    watch.missed();
    assert!(!watch.observe(target.clone()));
    assert!(!watch.observe(same.clone()));
    assert!(watch.observe(target.clone()));
    assert!(!watch.observe(changed.clone()), "an epoch change must reset the stable run");
    assert!(!watch.observe(target.clone()), "a new current snapshot must reset again");
    assert!(!watch.observe(same));
    assert!(watch.observe(target));
}

#[test]
fn durable_record_has_exact_requested_active_and_restoring_target_and_lease() {
    let (request, target) = record();
    assert!(request.valid());
    let lease = request.lease();
    assert!(lease.valid());
    assert_eq!(lease.mode, Mode::Screen);
    assert!(lease.space.is_empty(), "never fabricate a persistent UUID from a numeric Space");
    assert_eq!(lease.default_authority.as_ref(), Some(&request.original.authority));
    assert_eq!(request.expected(), (&request.target, false));

    let mut active = request.clone();
    active.stage = Stage::Active { observed: target.clone() };
    assert!(active.valid());
    assert_eq!(active.lease(), lease);
    assert_eq!(active.expected(), (&active.target, false));

    let mut restoring = active.clone();
    restoring.stage = Stage::Restoring { observed: target };
    assert!(restoring.valid());
    assert_eq!(restoring.lease(), lease);
    assert_eq!(restoring.expected(), (&restoring.original.source, true));

    let roundtrip: Record = serde_json::from_slice(&serde_json::to_vec(&restoring).unwrap()).unwrap();
    assert_eq!(roundtrip, restoring);
    assert!(roundtrip.valid());
}

#[test]
fn durable_record_rejects_wrong_stage_source_authority_options_or_ids() {
    let (request, target) = record();
    for variant in 0..7 {
        let mut bad = request.clone();
        match variant {
            0 => bad.v = VERSION + 1,
            1 => bad.item = Uuid::nil(),
            2 => bad.revision = Uuid::nil(),
            3 => bad.target = bad.original.source.clone(),
            4 => bad.stage = Stage::Active { observed: bad.original.clone() },
            5 => {
                bad.stage = Stage::Restoring {
                    observed: altered(&target, |wire| wire["authority"]["space_number"] = json!(99)),
                }
            }
            _ => {
                bad.stage =
                    Stage::Active { observed: altered(&target, |wire| wire["options"]["profile"] = json!("Yg==")) }
            }
        }
        assert!(!bad.valid(), "invalid durable record variant {variant}");
    }
}

#[test]
fn authority_loss_cancels_token_and_watch_but_retains_record_and_affected_item_hold() {
    let (record, _) = record();
    // Construct an inert synthetic lane; no Store, native method or real
    // profile is involved. Authority change must not infer a restoration.
    let mut lane = StaticLane::new(None, true);
    lane.plan = Some(Plan {
        token: Uuid::from_u128(9),
        created: Instant::now(),
        item: record.item,
        original: record.original.clone(),
        target: record.target.clone(),
    });
    lane.record = Some(record.clone());
    lane.watch = Some(Watch::new());
    assert!(lane.needs_tick());
    lane.authority_changed();
    assert!(lane.plan.is_none());
    assert!(!lane.needs_tick());
    assert!(lane.held() && lane.uncertain);
    assert_eq!(lane.record.as_ref(), Some(&record));
    assert!(lane.blocks_item(record.item));
    assert!(!lane.blocks_item(Uuid::from_u128(99)));
    assert_eq!(lane.revision(), Some(record.revision));
}
