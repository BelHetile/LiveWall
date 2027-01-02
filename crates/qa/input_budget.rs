use crate::{artwork, model};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::cell::Cell;
use uuid::Uuid;

fn exercise<T: Serialize + DeserializeOwned + Default>(mut state: u32) {
    let source = serde_json::to_vec(&T::default()).unwrap();
    for step in 0..192 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mut bytes = source.clone();
        let position = usize::try_from(state).unwrap() % bytes.len();
        match step % 5 {
            0 => bytes.truncate(position),
            1 => bytes[position] ^= 1u8 << (state % 8),
            2 => bytes.extend_from_slice(&source[..position]),
            3 => {
                bytes.insert(0, b'[');
                bytes.push(b']');
            }
            _ => {}
        }
        if let Ok(value) = serde_json::from_slice::<T>(&bytes) {
            let encoded = serde_json::to_value(&value).unwrap();
            let reread: T = serde_json::from_value(encoded.clone()).unwrap();
            assert_eq!(encoded, serde_json::to_value(reread).unwrap(), "step={step} state={state}");
        }
    }
}

#[test]
fn seeded_user_documents_round_trip_when_accepted() {
    let seed = std::env::var("LIVEWALL_QA_SEED").map_or(0x71a4_b655, |s| s.parse().expect("u32 seed"));
    eprintln!("LIVEWALL_QA_SEED={seed}");
    exercise::<model::Settings>(seed);
    exercise::<model::Library>(seed);
}

#[test]
fn repeated_scroll_reads_only_demanded_rows_and_retains_bounded_images() {
    let rows: Vec<_> = (1..=4_096).map(Uuid::from_u128).collect();
    let (mut projection, rejected) = artwork::Projection::from_rows(rows.iter().map(|id| (*id, false)));
    assert!(rejected.is_empty());
    let mut demand = artwork::Demand::default();
    for start in (0..3_840).step_by(7) {
        let probes = Cell::new(0);
        let wanted = projection.prioritize_available(rows[start..start + 200].iter().copied(), |i| {
            probes.set(probes.get() + 1);
            Some(artwork::RowState { id: rows[i], reference: false, availability: model::Availability::Available })
        });
        assert_eq!(probes.get(), artwork::MAX_ARTWORK, "one lookup per demand, not per library row");
        assert_eq!(wanted, rows[start..start + artwork::MAX_ARTWORK]);
        demand.set(wanted);
        projection.take_departed(|id| demand.wants(id));
        while demand.ready() {
            let batch = demand.take_batch();
            assert!(!batch.is_empty() && batch.len() <= artwork::BATCH);
            for id in batch {
                assert!(projection.record_image(id, true));
                demand.satisfied(id);
            }
        }
        assert_eq!(projection.retained_ids().count(), artwork::MAX_ARTWORK);
    }
}

#[test]
fn repeated_settings_requests_only_schedule_work_for_effective_changes() {
    // One request each simulated second; count the same decision used at dispatch,
    // not wall-clock timings, filesystem timestamps or the speed of the Mac.
    let mut settings = model::Settings { muted: false, ..Default::default() };
    let mut work = Vec::new();
    for second in 0..3600 {
        let patch = match second {
            200..400 => serde_json::json!({"muted":true}),
            400..600 => serde_json::json!({"muted":false}),
            _ => serde_json::json!({}),
        };
        if model::apply_patch(&mut settings, &patch).unwrap() {
            work.push(second);
        }
    }
    assert_eq!(work, [200, 400]);
    let previous = settings.clone();
    assert!(model::apply_patch(&mut settings, &serde_json::json!({"volume":"bad"})).is_err());
    assert_eq!(previous, settings);
}
