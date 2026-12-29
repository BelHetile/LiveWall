//! Independent synthetic aggregate decoded-artwork checks. These are app
//! reservation/stride limits, not native ImageIO/GPU/AV/RSS instrumentation.
use super::{
    MAX_SHARED_SIDE, MULTI_ARTWORK_BUDGET, MULTI_ARTWORK_SLOTS, MULTI_GIF_BUDGET, MULTI_ITEM_BUDGET, artwork_demand,
    retained_pixel_bytes,
};
use crate::model::ItemId;
use std::collections::BTreeMap;

fn next(bits: &mut u64) -> u64 {
    *bits ^= *bits << 13;
    *bits ^= *bits >> 7;
    *bits ^= *bits << 17;
    *bits
}

#[test]
fn per_asset_demand_is_order_invariant_and_unrelated_resize_does_not_change_other_assets() {
    let a = ItemId::from_u128(1);
    let b = ItemId::from_u128(2);
    let before = artwork_demand([(a, 3024.0), (b, 720.0)]);
    let after = artwork_demand([(a, 1200.0), (b, 720.0)]);
    assert_eq!(before[&b], 720);
    assert_eq!(after[&b], before[&b]);
    assert_eq!(before[&a], MAX_SHARED_SIDE);
    assert_eq!(after[&a], 1200);
    let shared = artwork_demand([(a, 3024.0), (a, 720.0)]);
    assert_eq!(shared, BTreeMap::from([(a, MAX_SHARED_SIDE)]));
    assert!(artwork_demand([]).is_empty());

    // Active planner can admit at most one current User Space per physical
    // display. Build the oracle from an independent lookup table of input
    // side categories, not the production display-pixel rounding helper.
    let categories = [
        (0.0, None),
        (-1.0, None),
        (f64::NAN, None),
        (f64::INFINITY, None),
        (0.25, Some(1)),
        (240.0, Some(240)),
        (720.25, Some(721)),
        (1447.5, Some(1448)),
        (u32::MAX.into(), Some(1448)),
        (f64::MAX, Some(1448)),
    ];
    for seed in [0xD15A_51C0_u64, 0xC0FF_EE23, 0x9E37_79D4, 0xBAD5_BACA] {
        let mut bits = seed;
        for tick in 0..192 {
            let count = usize::try_from(next(&mut bits) % 5).unwrap();
            let mut rows = Vec::new();
            let mut oracle = BTreeMap::new();
            for _ in 0..count {
                let item = ItemId::from_u128(u128::from(next(&mut bits) % 4 + 1));
                let index = usize::try_from(next(&mut bits) % u64::try_from(categories.len()).unwrap()).unwrap();
                let (side, wanted) = categories[index];
                rows.push((item, side));
                if let Some(wanted) = wanted {
                    oracle
                        .entry(item)
                        .and_modify(|previous: &mut u32| *previous = (*previous).max(wanted))
                        .or_insert(wanted);
                }
            }
            let result = artwork_demand(rows.iter().copied());
            assert_eq!(result, oracle, "seed {seed:x} tick {tick}");
            rows.reverse();
            assert_eq!(artwork_demand(rows), result);
            assert!(result.len() <= 4);
        }
    }
}

#[test]
fn four_distinct_current_and_four_outgoing_reservations_cannot_exceed_decoded_envelope() {
    assert_eq!(MULTI_ARTWORK_SLOTS, 8);
    assert_eq!(MULTI_ARTWORK_BUDGET, 128 * 1024 * 1024);
    assert_eq!(MULTI_ITEM_BUDGET, 16 * 1024 * 1024);
    assert_eq!(MULTI_GIF_BUDGET, 8 * 1024 * 1024);
    let side = usize::try_from(MAX_SHARED_SIDE).unwrap();
    let max_rgba_stride = side.checked_mul(4).unwrap();
    let gif_frame = retained_pixel_bytes(max_rgba_stride, side, MULTI_GIF_BUDGET).unwrap();
    let image_frame = retained_pixel_bytes(max_rgba_stride * 2, side, MULTI_ITEM_BUDGET).unwrap();
    for gifs in 0..=MULTI_ARTWORK_SLOTS {
        let conservative = gifs * 2 * gif_frame + (MULTI_ARTWORK_SLOTS - gifs) * image_frame;
        assert!(conservative <= MULTI_ARTWORK_BUDGET);
        // Every GIF reservation covers both bounded decoded cache and a prior
        // layer-held frame; a retained current frame is never an exception.
        let full_reserve = gifs * (2 * MULTI_GIF_BUDGET) + (MULTI_ARTWORK_SLOTS - gifs) * MULTI_ITEM_BUDGET;
        assert_eq!(full_reserve, MULTI_ARTWORK_BUDGET);
    }
    assert!(retained_pixel_bytes(max_rgba_stride * 2, side, MULTI_GIF_BUDGET).is_none());
    assert!(
        retained_pixel_bytes(max_rgba_stride * 2 + 128, side, MULTI_ITEM_BUDGET).is_none(),
        "unexpected padded stride is refused, not estimated by width"
    );
}

#[test]
fn checked_native_stride_matches_widened_reference_at_and_beyond_each_budget() {
    for budget in [0, 1, MULTI_GIF_BUDGET, MULTI_ITEM_BUDGET, usize::MAX] {
        for (row, height) in [
            (0, 1),
            (1, 0),
            (1, 1),
            (4096, 4096),
            (4097, 4096),
            (8192, 2048),
            (8193, 2048),
            (usize::MAX, 1),
            (usize::MAX, 2),
            (usize::MAX, usize::MAX),
        ] {
            let product = u128::try_from(row).unwrap() * u128::try_from(height).unwrap();
            let wanted =
                (product > 0 && product <= u128::try_from(budget).unwrap()).then(|| usize::try_from(product).unwrap());
            assert_eq!(retained_pixel_bytes(row, height, budget), wanted, "row {row} height {height} budget {budget}");
        }
    }
    for seed in [0xA1B2_C3D4_u64, 0x6A09_E667, 0xBADC_0FFE, 0x9E37_7907] {
        let mut bits = seed;
        for _ in 0..256 {
            let row = usize::try_from(next(&mut bits) % 65_537).unwrap();
            let height = usize::try_from(next(&mut bits) % 8193).unwrap();
            let product = u128::try_from(row).unwrap() * u128::try_from(height).unwrap();
            for budget in [MULTI_GIF_BUDGET, MULTI_ITEM_BUDGET] {
                let wanted = (product > 0 && product <= u128::try_from(budget).unwrap())
                    .then(|| usize::try_from(product).unwrap());
                assert_eq!(retained_pixel_bytes(row, height, budget), wanted);
            }
        }
    }
}
