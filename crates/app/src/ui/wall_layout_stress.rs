//! Seeded pure logical layout tests. The synthetic projection churns stable
//! IDs, mixed library rows, membership order and visibility; the actual
//! layout and keyboard step helpers are checked against an independent
//! position/intersection oracle. No native windows or real assets are opened.
use std::collections::BTreeSet;

use super::{COLUMN_GAP, Layout, LogicalRow, MAX_MOUNTED, PADDING, metrics, step};

#[test]
fn card_frames_fit_in_reading_order_at_every_supported_width() {
    for width in 520..=5120 {
        let width = f64::from(width);
        for (height, list) in [(640.0, false), (2160.0, false), (2160.0, true)] {
            let (_, columns, tile_width, tile_height, row_gap) = metrics(width, height, list);
            let layout = Layout {
                columns,
                count: 5000,
                left: PADDING,
                top: 14.0,
                tile_width,
                tile_height,
                column_gap: COLUMN_GAP,
                row_gap,
            };
            // Every column, a row boundary, and the final (possibly partial) row.
            for pos in (0..columns * 2).chain(5000 - columns..5000) {
                let card = layout.rect(pos).unwrap();
                assert!(card.x >= PADDING && card.x + card.w <= width - PADDING + 1e-8, "{width} {pos}");
                if pos > 0 {
                    let before = layout.rect(pos - 1).unwrap();
                    if pos.is_multiple_of(columns) {
                        assert!(card.y >= before.y + before.h && card.x <= before.x);
                    } else {
                        assert!(card.x >= before.x + before.w && (card.y - before.y).abs() < 1e-8);
                    }
                }
            }
        }
    }
}
use crate::model::ItemId;

const DEFAULT_SEED: u32 = 0x53e1_2adb;
const STEPS: usize = 1024;

#[test]
fn five_thousand_wallpapers_only_construct_tiles_entering_the_viewport() {
    use std::collections::HashMap;
    let width = 32;
    let mut previous = HashMap::new();
    let mut render = |ids: &[ItemId]| {
        let mut built = 0;
        let mut next = HashMap::new();
        for &id in ids {
            let known = previous.contains_key(&id);
            let (tile, fresh) = super::mount_tile(&mut previous, id, || {
                built += 1;
                id
            });
            assert_eq!(tile, id);
            assert!(next.insert(id, tile).is_none());
            assert_ne!(fresh, known);
        }
        previous = next;
        assert!(previous.len() <= width);
        built
    };
    for start in 0..=5000 - width {
        let rows: Vec<_> = (start..start + width).map(id).collect();
        assert_eq!(render(&rows), if start == 0 { width } else { 1 });
        assert_eq!(render(&rows), 0);
        if start == 2500 {
            let mut changed = rows.clone();
            changed[9] = id(6000);
            assert_eq!(render(&changed), 1);
            assert_eq!(render(&rows), 1);
        }
    }
}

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
    println!("logical wall property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

fn id(index: usize) -> ItemId {
    ItemId::from_u128(u128::try_from(index + 1).unwrap())
}

fn points(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap())
}

#[derive(Clone, Copy)]
struct Entry {
    id: ItemId,
    group: usize,
    kind: usize,
    private: bool,
}

impl Entry {
    fn new(index: usize) -> Self {
        Self { id: id(index), group: index % 7, kind: index % 5, private: index.is_multiple_of(9) }
    }
}

#[derive(Default)]
struct Projection {
    unlocked: bool,
    kind: Option<usize>,
    group: Option<usize>,
    reversed: bool,
}

impl Projection {
    // The test intentionally creates its own projection rather than
    // duplicating the application's filter code. It models what arrives
    // after filter/sort/reorder and privacy have selected stable logical IDs.
    fn rows(&self, entries: &[Entry]) -> (Vec<ItemId>, Vec<LogicalRow>) {
        let accessible: Vec<_> = entries.iter().filter(|row| self.unlocked || !row.private).collect();
        let backing = accessible.iter().map(|row| row.id).collect();
        let mut logical: Vec<_> = accessible
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                self.kind.is_none_or(|kind| row.kind == kind) && self.group.is_none_or(|group| row.group == group)
            })
            .map(|(index, row)| LogicalRow { id: row.id, index })
            .collect();
        if self.reversed {
            logical.reverse();
        }
        (backing, logical)
    }
}

fn layout(count: usize, rng: &mut Rng, tick: usize) -> Layout {
    let columns = if tick.is_multiple_of(2) { 1 } else { 1 + rng.choose(8) };
    Layout {
        columns,
        count,
        left: 16.0,
        top: 50.0 + points(rng.choose(4) * 8),
        tile_width: if columns == 1 { 800.0 } else { 180.0 + points(rng.choose(6) * 10) },
        tile_height: if columns == 1 { 78.0 } else { 160.0 + points(rng.choose(5) * 9) },
        column_gap: 16.0,
        row_gap: points(rng.choose(4) * 7),
    }
}

fn viewport(layout: Layout, rng: &mut Rng, tick: usize) -> (f64, f64) {
    let stride = layout.tile_height + layout.row_gap;
    let row = rng.choose(layout.count.div_ceil(layout.columns).max(1));
    let y = layout.top + points(row) * stride;
    let bottom = layout.document_height(32.0);
    match tick % 8 {
        0 => (0.0, 620.0),
        1 => (y, 620.0),
        2 => (y + layout.tile_height, 24.0),
        3 => (y + 0.25, 300.0 + points(rng.choose(900))),
        4 => (bottom + 100.0, 500.0),
        5 => (-100.0, 40.0),
        6 => (layout.top, bottom + 100.0),
        _ => (y + stride - 0.25, 1.0),
    }
}

fn assert_positions(layout: Layout, origin: f64, height: f64, backing: &[ItemId], rows: &[LogicalRow]) {
    // Enumerate conceptual rows and use ordinary interval intersections;
    // unlike row_range this oracle does not divide viewport endpoints by
    // row stride. The candidate range intentionally includes row spacings.
    let stride = layout.tile_height + layout.row_gap;
    let expected: Vec<_> = (0..rows.len())
        .filter(|position| {
            let start = layout.top + points(position / layout.columns) * stride;
            start < origin + height && start + stride > origin
        })
        .collect();
    let visible = layout.visible_range(origin, height);
    assert_eq!(visible.clone().collect::<Vec<_>>(), expected);
    let mounted = layout.mount_range(origin, height);
    assert!(mounted.start <= mounted.end && mounted.end <= rows.len());
    assert!(mounted.len() <= MAX_MOUNTED);
    if visible.len() >= MAX_MOUNTED {
        assert_eq!(mounted, visible.start..visible.start + MAX_MOUNTED);
    } else {
        assert!(mounted.start <= visible.start && mounted.end >= visible.end);
        assert!(visible.start - mounted.start <= layout.columns);
        assert!(mounted.end - visible.end <= layout.columns);
        let before = visible.start.min(layout.columns);
        let after = (rows.len() - visible.end).min(layout.columns);
        if MAX_MOUNTED - visible.len() >= before + after {
            assert_eq!(mounted, visible.start - before..visible.end + after);
        }
    }
    let mut mounted_ids = BTreeSet::new();
    for position in mounted {
        let row = rows[position];
        assert_eq!(backing.get(row.index), Some(&row.id));
        assert!(mounted_ids.insert(row.id));
        let rect = layout.rect(position).unwrap();
        let x = layout.left + points(position % layout.columns) * (layout.tile_width + layout.column_gap);
        let y = layout.top + points(position / layout.columns) * stride;
        assert!((rect.x - x).abs() < 1e-8 && (rect.y - y).abs() < 1e-8);
        assert!((rect.w - layout.tile_width).abs() < 1e-8);
        assert!((rect.h - layout.tile_height).abs() < 1e-8);
    }
    let document = layout.top + points(rows.len().div_ceil(layout.columns)) * stride + 32.0;
    assert!((layout.document_height(32.0) - document).abs() < 1e-8);
    assert!(layout.rect(rows.len()).is_none());
}

fn assert_keyboard(layout: Layout, rows: &[LogicalRow], selected: Option<ItemId>, delta: isize) -> Option<ItemId> {
    let expected = if let Some(position) = selected.and_then(|selected| rows.iter().position(|row| row.id == selected))
    {
        let next = i128::try_from(position).unwrap() + i128::try_from(delta).unwrap();
        if next < 0 || next >= i128::try_from(rows.len()).unwrap() {
            rows.get(position)
        } else {
            rows.get(usize::try_from(next).unwrap())
        }
    } else {
        rows.first()
    };
    let actual = step(rows, selected, delta);
    assert_eq!(actual, expected.copied(), "logical keyboard selection cannot use recycled native indices");
    if let Some(row) = actual {
        let position = rows.iter().position(|logical| logical.id == row.id).unwrap();
        let frame = layout.rect(position).unwrap();
        assert!(
            layout.mount_range(frame.y, layout.tile_height).contains(&position),
            "offscreen keyboard destination must have a revealable logical frame"
        );
    }
    actual.map(|row| row.id)
}

fn mutate(entries: &mut Vec<Entry>, projection: &mut Projection, size: usize, tick: usize, rng: &mut Rng) {
    match tick % 8 {
        0 => projection.unlocked = !projection.unlocked,
        1 => projection.kind = if rng.choose(2) == 0 { None } else { Some(rng.choose(5)) },
        2 => projection.group = if rng.choose(2) == 0 { None } else { Some(rng.choose(7)) },
        3 => projection.reversed = !projection.reversed,
        4 if entries.len() > 1 => {
            // Stable anchor/reordered identity with different backing indices.
            let source = rng.choose(entries.len());
            let anchor = rng.choose(entries.len());
            let row = entries.remove(source);
            entries.insert(anchor.min(entries.len()), row);
        }
        5 if !entries.is_empty() => {
            entries.remove(rng.choose(entries.len()));
        }
        6 => entries.push(Entry::new(size + tick)),
        _ => {
            if !entries.is_empty() {
                let position = rng.choose(entries.len());
                entries[position].private = !entries[position].private;
            }
        }
    }
}

fn exercise(size: usize, rng: &mut Rng) {
    let mut entries: Vec<_> = (0..size).map(Entry::new).collect();
    let mut projection = Projection { unlocked: true, ..Projection::default() };
    let mut selected = Some(id(size - 1));
    // Known offscreen selection, whole document overflow and old-index
    // reorder before randomized churn. Never limit the logical list itself.
    let (backing, rows) = projection.rows(&entries);
    let initial = Layout {
        columns: 1,
        count: size,
        left: 16.0,
        top: 50.0,
        tile_width: 800.0,
        tile_height: 78.0,
        column_gap: 16.0,
        row_gap: 10.0,
    };
    assert_positions(initial, 0.0, 620.0, &backing, &rows);
    assert_positions(initial, initial.top, initial.document_height(32.0), &backing, &rows);
    assert!(!initial.mount_range(0.0, 620.0).contains(&(size - 1)));
    assert_eq!(assert_keyboard(initial, &rows, selected, -1), Some(id(size - 2)));
    entries.swap(0, size - 1);
    let (_, reordered) = projection.rows(&entries);
    assert_eq!(assert_keyboard(initial, &reordered, selected, 1), Some(id(1)));
    for tick in 0..STEPS {
        mutate(&mut entries, &mut projection, size, tick, rng);
        let (backing, rows) = projection.rows(&entries);
        let geometry = layout(rows.len(), rng, tick);
        let (origin, height) = viewport(geometry, rng, tick);
        assert_positions(geometry, origin, height, &backing, &rows);
        if tick.is_multiple_of(7) {
            selected = Some(id(rng.choose(size)));
        }
        let columns = isize::try_from(geometry.columns).unwrap();
        let delta = [-columns, -1, 0, 1, columns, isize::MIN, isize::MAX][rng.choose(7)];
        selected = assert_keyboard(geometry, &rows, selected, delta);
    }
}

#[test]
fn seeded_virtual_wall_geometry_selection_and_privacy_projection_stress() {
    let seed = seed();
    let mut rng = Rng(seed);
    for size in [128, 512, 1000] {
        exercise(size, &mut rng);
    }
}

#[test]
fn virtual_wall_invalid_viewports_and_geometry_fail_closed() {
    let valid = Layout {
        columns: 3,
        count: 1000,
        left: 16.0,
        top: 50.0,
        tile_width: 240.0,
        tile_height: 192.0,
        column_gap: 16.0,
        row_gap: 22.0,
    };
    for (origin, height) in
        [(f64::NAN, 620.0), (f64::INFINITY, 620.0), (0.0, f64::NAN), (0.0, f64::INFINITY), (0.0, 0.0), (0.0, -1.0)]
    {
        assert_eq!(valid.visible_range(origin, height), 0..0);
        assert_eq!(valid.mount_range(origin, height), 0..0);
    }
    for invalid in [
        Layout { columns: 0, ..valid },
        Layout { top: f64::NAN, ..valid },
        Layout { tile_width: 0.0, ..valid },
        Layout { tile_height: -1.0, ..valid },
        Layout { row_gap: -1.0, ..valid },
        Layout { column_gap: f64::INFINITY, ..valid },
    ] {
        assert_eq!(invalid.visible_range(0.0, 620.0), 0..0);
        assert_eq!(invalid.mount_range(0.0, 620.0), 0..0);
        assert!(invalid.rect(0).is_none());
        assert!(invalid.document_height(32.0).abs() < f64::EPSILON);
    }
}
