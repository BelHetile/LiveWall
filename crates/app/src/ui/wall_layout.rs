//! Logical library geometry and selection, independent of mounted `AppKit` rows.
use std::ops::Range;

use crate::geometry::Rect;

use crate::model::ItemId;

pub(super) const MAX_MOUNTED: usize = 128;
pub const TILE_ASPECT: f64 = 10.0 / 16.0;
pub(super) const PADDING: f64 = 16.0;
pub(super) const COLUMN_GAP: f64 = 16.0;
pub(super) const ROW_HEIGHT: f64 = 78.0;

pub(super) fn metrics(width: f64, height: f64, list: bool) -> (f64, usize, f64, f64, f64) {
    const MIN_TILE: f64 = 240.0;
    const ROW_GAP: f64 = 22.0;
    const LABEL_HEIGHT: f64 = 42.0;
    let usable = (width - PADDING * 2.0).max(MIN_TILE);
    if list {
        return (usable, 1, usable, ROW_HEIGHT, 2.0);
    }
    let columns = grid_columns(usable, height, MIN_TILE, COLUMN_GAP, TILE_ASPECT, LABEL_HEIGHT, ROW_GAP);
    let tile = (usable - COLUMN_GAP * points(columns - 1)) / points(columns);
    (usable, columns, tile, tile * TILE_ASPECT + LABEL_HEIGHT, ROW_GAP)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LogicalRow {
    pub id: ItemId,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    pub columns: usize,
    pub count: usize,
    pub left: f64,
    pub top: f64,
    pub tile_width: f64,
    pub tile_height: f64,
    pub column_gap: f64,
    pub row_gap: f64,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            columns: 1,
            count: 0,
            left: 0.0,
            top: 0.0,
            tile_width: 1.0,
            tile_height: 1.0,
            column_gap: 0.0,
            row_gap: 0.0,
        }
    }
}

pub(super) fn mount_tile<T>(
    previous: &mut std::collections::HashMap<ItemId, T>,
    id: ItemId,
    build: impl FnOnce() -> T,
) -> (T, bool) {
    previous.remove(&id).map_or_else(|| (build(), true), |tile| (tile, false))
}

fn points(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

impl Layout {
    fn valid(self) -> bool {
        self.columns > 0
            && self.left.is_finite()
            && self.top.is_finite()
            && self.tile_width.is_finite()
            && self.tile_width > 0.0
            && self.tile_height.is_finite()
            && self.tile_height > 0.0
            && self.column_gap.is_finite()
            && self.column_gap >= 0.0
            && self.row_gap.is_finite()
            && self.row_gap >= 0.0
            && (self.tile_height + self.row_gap).is_finite()
            && (self.tile_width + self.column_gap).is_finite()
    }

    pub fn rect(self, position: usize) -> Option<Rect> {
        if !self.valid() || position >= self.count {
            return None;
        }
        let columns = self.columns.max(1);
        let x = self.left + points(position % columns) * (self.tile_width + self.column_gap);
        let y = self.top + points(position / columns) * (self.tile_height + self.row_gap);
        (x.is_finite() && y.is_finite()).then_some(Rect { x, y, w: self.tile_width, h: self.tile_height })
    }

    pub fn visible_range(self, origin_y: f64, height: f64) -> Range<usize> {
        if !self.valid() {
            return 0..0;
        }
        row_range(self.count, self.columns, self.top, self.tile_height + self.row_gap, origin_y, height)
    }

    // Prioritize all actual rows, then one row before/after when space permits.
    // The full logical document never controls the native allocation bound.
    pub fn mount_range(self, origin_y: f64, height: f64) -> Range<usize> {
        if !self.valid() || !origin_y.is_finite() || !height.is_finite() || height <= 0.0 || self.count == 0 {
            return 0..0;
        }
        let visible = self.visible_range(origin_y, height);
        if visible.len() >= MAX_MOUNTED {
            return visible.start..visible.start.saturating_add(MAX_MOUNTED).min(visible.end);
        }
        let margin = self.columns.max(1);
        let spare = MAX_MOUNTED - visible.len();
        let before = visible.start.min(margin);
        let after = (self.count - visible.end).min(margin);
        let before = before.min(spare.saturating_sub(after.min(spare / 2)));
        let after = after.min(spare - before);
        visible.start - before..visible.end + after
    }

    pub fn document_height(self, bottom: f64) -> f64 {
        if !self.valid() || !bottom.is_finite() {
            return 0.0;
        }
        let height =
            self.top + points(self.count.div_ceil(self.columns.max(1))) * (self.tile_height + self.row_gap) + bottom;
        if height.is_finite() { height.max(0.0) } else { 0.0 }
    }
}

// Very large windows use fewer, larger columns if needed to fit the
// actually visible grid within the native row cap. Ordinary windows retain
// the existing minimum card width and exact column calculation.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn grid_columns(
    usable: f64,
    viewport_height: f64,
    min_tile: f64,
    gap: f64,
    aspect: f64,
    label_height: f64,
    row_gap: f64,
) -> usize {
    if !usable.is_finite() || usable <= 0.0 || !viewport_height.is_finite() || viewport_height <= 0.0 {
        return 1;
    }
    let mut columns = ((usable + gap) / (min_tile + gap)).floor().clamp(1.0, points(MAX_MOUNTED)) as usize;
    while columns > 1 {
        let tile = (usable - gap * points(columns - 1)) / points(columns);
        let stride = tile * aspect + label_height + row_gap;
        let rows = (viewport_height / stride).ceil() + 1.0;
        if points(columns) * rows <= points(MAX_MOUNTED) {
            break;
        }
        columns -= 1;
    }
    columns
}

pub(super) fn row_range(count: usize, columns: usize, top: f64, stride: f64, origin: f64, height: f64) -> Range<usize> {
    let columns = columns.max(1);
    if count == 0
        || !top.is_finite()
        || !stride.is_finite()
        || stride <= 0.0
        || !origin.is_finite()
        || !height.is_finite()
        || height <= 0.0
    {
        return 0..0;
    }
    let limit = points(count.div_ceil(columns));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let first = ((origin - top) / stride).floor().clamp(0.0, limit) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let last = ((origin + height - top) / stride).ceil().clamp(0.0, limit) as usize;
    first.saturating_mul(columns).min(count)..last.max(first).saturating_mul(columns).min(count)
}

/// A row that has to come into sight, with some room around it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wanted {
    pub top: f64,
    pub bottom: f64,
    pub first: bool,
}

impl Wanted {
    /// Where the visible part of the document has to begin, or nothing if the row is in sight. The upper `covered`
    /// points of that part lie under the toolbar.
    pub fn scroll(self, top: f64, height: f64, covered: f64, document: f64) -> Option<f64> {
        let above = self.top < top + covered;
        if !above && self.bottom <= top + height {
            return None;
        }
        // What stands over the first row comes into sight with it.
        let origin = if self.first && self.bottom + covered <= height {
            -covered
        } else if above {
            self.top - covered
        } else {
            self.bottom - height
        };
        Some(origin.clamp(-covered, (document - height).max(-covered)))
    }
}

pub(super) fn step(rows: &[LogicalRow], selected: Option<ItemId>, delta: isize) -> Option<LogicalRow> {
    let next = match selected.and_then(|id| rows.iter().position(|row| row.id == id)) {
        Some(position) => position.checked_add_signed(delta).filter(|next| *next < rows.len()).unwrap_or(position),
        None => 0,
    };
    rows.get(next).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_document_and_reveal_are_independent_of_mounted_window() {
        let layout = Layout {
            columns: 3,
            count: 1000,
            left: 16.0,
            top: 50.0,
            tile_width: 240.0,
            tile_height: 192.0,
            column_gap: 16.0,
            row_gap: 22.0,
        };
        assert_eq!(layout.visible_range(50.0, 620.0), 0..9);
        assert_eq!(layout.mount_range(50.0, 620.0), 0..12);
        let last = layout.rect(999).unwrap();
        assert!(last.y + last.h < layout.document_height(100.0));
        assert!(layout.mount_range(last.y, 620.0).contains(&999));
        assert!(layout.mount_range(last.y, 620.0).len() <= MAX_MOUNTED);
        assert!(layout.rect(1000).is_none());
        assert_eq!(layout.mount_range(f64::NAN, 620.0), 0..0);
        let invalid = Layout { top: f64::NAN, ..layout };
        assert_eq!(invalid.mount_range(50.0, 620.0), 0..0);
        assert!(invalid.rect(0).is_none());
        assert_eq!(grid_columns(850.0, 700.0, 240.0, 16.0, 0.625, 42.0, 22.0), 3);
    }

    #[test]
    fn a_row_that_comes_into_sight_is_not_under_the_toolbar() {
        let row = |top, first| Wanted { top, bottom: top + 250.0, first };
        // 800 points of a document are visible, 52 of them under the toolbar.
        let scroll = |row: Wanted, top| row.scroll(top, 800.0, 52.0, 5000.0);
        assert_eq!(scroll(row(100.0, true), -52.0), None);
        assert_eq!(scroll(row(700.0, false), -52.0), Some(150.0));
        assert_eq!(scroll(row(700.0, false), 670.0), Some(648.0));
        assert_eq!(scroll(row(700.0, false), 648.0), None);
        assert_eq!(scroll(row(100.0, true), 670.0), Some(-52.0), "with what stands over the first row");
        assert_eq!(scroll(row(600.0, true), 670.0), Some(548.0), "unless that is too much");
        assert_eq!(scroll(row(4800.0, false), 0.0), Some(4200.0), "not past the end");
        assert_eq!(row(10.0, false).scroll(100.0, 800.0, 52.0, 300.0), Some(-52.0), "a short document");
    }

    #[test]
    fn a_reordered_or_removed_native_row_never_changes_logical_selection_identity() {
        let rows: Vec<_> = (0..1000).map(|index| LogicalRow { id: ItemId::new_v4(), index }).collect();
        let selected = rows[700];
        let mut reordered = rows.clone();
        reordered.swap(700, 500);
        assert_eq!(step(&reordered, Some(selected.id), 1), Some(reordered[501]));
        reordered.retain(|row| row.id != selected.id);
        assert_eq!(step(&reordered, Some(selected.id), 1), reordered.first().copied());
        assert_eq!(step(&rows, Some(rows[999].id), 1), Some(rows[999]));
        assert_eq!(step(&[], None, 1), None);
    }
}

#[cfg(test)]
#[path = "wall_layout_stress.rs"]
mod wall_layout_stress;
