//! Independent pure live-GIF count/duration and eviction envelope checks.
//! No `ImageIO` source, native timer, actual frame decoder or media file.
use super::{MAX_LIVE_DURATION, MAX_LIVE_FRAMES, Timeline, allowed_live_count, allowed_live_duration, frames_to_evict};
use crate::engine::multi_live::{MULTI_GIF_BUDGET, retained_pixel_bytes};
use std::collections::BTreeSet;

fn next(bits: &mut u64) -> u64 {
    *bits ^= *bits << 13;
    *bits ^= *bits >> 7;
    *bits ^= *bits << 17;
    *bits
}

#[test]
fn exact_live_count_and_finite_duration_boundaries_preserve_only_valid_timeline() {
    for count in [0, 1, 2, MAX_LIVE_FRAMES - 1, MAX_LIVE_FRAMES, MAX_LIVE_FRAMES + 1, usize::MAX] {
        assert_eq!(allowed_live_count(count), (1..=4096).contains(&count));
    }
    for invalid in [
        vec![],
        vec![0.0],
        vec![-0.0],
        vec![-1.0],
        vec![f64::NAN],
        vec![f64::INFINITY],
        vec![0.25, f64::NEG_INFINITY],
        vec![f64::MAX, f64::MAX],
        vec![MAX_LIVE_DURATION, 0.25],
        vec![0.25; MAX_LIVE_FRAMES + 1],
    ] {
        assert!(!allowed_live_duration(&invalid));
    }
    assert!(allowed_live_duration(&[MAX_LIVE_DURATION]));
    assert!(allowed_live_duration(&[MAX_LIVE_DURATION - 0.25, 0.25]));
    let max = vec![0.25; MAX_LIVE_FRAMES];
    assert!(allowed_live_duration(&max));
    let timeline = Timeline::new(&max);
    assert_eq!(timeline.count(), MAX_LIVE_FRAMES);
    assert_eq!(timeline.frame(timeline.phase(1023.75)), MAX_LIVE_FRAMES - 1);
    assert_eq!(timeline.frame(timeline.phase(1024.0)), 0);
}

#[test]
fn seeded_cache_eviction_respects_checked_current_admission_and_shared_reservation() {
    // The production eviction helper preserves the current frame. The actual
    // decoder must first check row*height so that preserving it is safe.
    // A one-frame oversize current cannot be solved merely by evicting peers.
    assert!(retained_pixel_bytes(MULTI_GIF_BUDGET + 1, 1, MULTI_GIF_BUDGET).is_none());
    assert_eq!(retained_pixel_bytes(MULTI_GIF_BUDGET, 1, MULTI_GIF_BUDGET), Some(MULTI_GIF_BUDGET));
    for seed in [0xD15A_51C0_u64, 0xC0FF_EE23, 0x9E37_79D4, 0xBAD5_BACA] {
        let mut bits = seed;
        for tick in 0..256 {
            let count = usize::try_from(next(&mut bits) % 64 + 1).unwrap();
            let budget = usize::try_from(next(&mut bits) % 128 + 1).unwrap();
            let current = usize::try_from(next(&mut bits) % u64::try_from(count).unwrap()).unwrap();
            let mut sizes = Vec::with_capacity(count);
            for _ in 0..count {
                sizes.push(usize::try_from(next(&mut bits) % 129).unwrap());
            }
            // Explicitly satisfy the actual checked current-admission contract.
            sizes[current] = usize::try_from(next(&mut bits) % u64::try_from(budget).unwrap() + 1).unwrap();
            assert_eq!(retained_pixel_bytes(sizes[current], 1, budget), Some(sizes[current]));
            let total: usize = sizes.iter().sum::<usize>();
            let evicted = frames_to_evict(&sizes, current, total, budget);
            let mut unique = BTreeSet::new();
            let mut retained = total;
            for index in evicted {
                assert_ne!(index, current);
                assert!(index < count && sizes[index] > 0 && unique.insert(index));
                retained = retained.checked_sub(sizes[index]).unwrap();
            }
            assert!(retained <= budget, "seed {seed:x} tick {tick}");
            assert_eq!(
                retained,
                sizes
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| !unique.contains(index))
                    .map(|(_, size)| *size)
                    .sum::<usize>()
            );
            // An admitted new frame may coexist transiently with one old
            // layer-held frame bounded to the same budget, not unbounded old
            // animation cache. This is a conservative decoded reservation.
            assert!(retained.saturating_add(budget) <= budget.saturating_mul(2));
        }
    }
}
