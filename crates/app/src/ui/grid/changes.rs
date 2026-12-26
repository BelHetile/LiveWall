use std::collections::{HashMap, HashSet};

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, msg_send};
use objc2_app_kit::{
    NSAnimationContext, NSIndexPathNSCollectionViewAdditions, NSProgressIndicator,
    NSTableViewAnimationOptions,
};
use objc2_foundation::{NSIndexSet, NSMutableIndexSet, NSRange};

use crate::model::ItemId;
use crate::platform::schedule_block;
use crate::ui::motion;

use super::tile::Tile;
use super::{Cell, Grid};

impl Grid {
    pub(super) fn update_progress(&self) {
        let ivars = self.source.ivars();
        let cells = ivars.cells.borrow();
        for item in &ivars.view.visibleItems() {
            let progress = ivars
                .view
                .indexPathForItem(&item)
                .and_then(|path| usize::try_from(path.item()).ok())
                .and_then(|index| cells.get(index))
                .and_then(|cell| cell.progress);
            if let Ok(tile) = item.downcast::<Tile>() {
                tile.show_progress(progress);
            }
        }
        let rows = ivars.table.rowsInRect(ivars.table.visibleRect());
        for row in rows.location..rows.location + rows.length {
            let progress = cells.get(row).and_then(|cell| cell.progress);
            let bar = isize::try_from(row)
                .ok()
                .and_then(|row| ivars.table.viewAtColumn_row_makeIfNecessary(0, row, false))
                .and_then(|view| {
                    view.subviews()
                        .iter()
                        .find_map(|sub| sub.downcast::<NSProgressIndicator>().ok())
                });
            if let (Some(bar), Some(progress)) = (bar, progress) {
                bar.setDoubleValue(progress);
            }
        }
    }

    pub(super) fn visible_tiles(&self) -> Vec<(ItemId, motion::Seen)> {
        let ivars = self.source.ivars();
        let ids = ivars.ids.borrow();
        let top = self.scroll.contentView().bounds().origin.y;
        return ivars
            .view
            .visibleItems()
            .iter()
            .filter_map(|item| {
                let path = ivars.view.indexPathForItem(&item)?;
                let id = *ids.get(usize::try_from(path.item()).ok()?)?;
                let mut seen = motion::seen(&*item.view().layer()?);
                seen.frame.origin.y -= top;
                return Some((id, seen));
            })
            .collect();
    }

    pub(super) fn slide(&self, before: &[(ItemId, motion::Seen)], old: &HashMap<ItemId, Cell>) {
        let ivars = self.source.ivars();
        if !motion::live(&ivars.view) {
            return;
        }
        let ids = ivars.ids.borrow();
        let top = self.scroll.contentView().bounds().origin.y;
        let mut left: HashMap<ItemId, motion::Seen> = before.iter().copied().collect();
        for item in &ivars.view.visibleItems() {
            let id = ivars
                .view
                .indexPathForItem(&item)
                .and_then(|path| usize::try_from(path.item()).ok())
                .and_then(|index| ids.get(index));
            let (Some(id), Some(layer)) = (id, item.view().layer()) else {
                continue;
            };
            motion::settle(&layer);
            let Some(mut seen) = left.remove(id) else {
                motion::opacity(&layer, 0.0);
                continue;
            };
            seen.frame.origin.y += top;
            motion::slide(&layer, seen.frame);
            if seen.opacity < 1.0 {
                motion::opacity(&layer, seen.opacity);
            }
        }
        drop(ids);
        for (id, mut seen) in left {
            if let Some(cell) = old.get(&id) {
                seen.frame.origin.y += top;
                self.leave(cell, seen);
            }
        }
    }

    fn leave(&self, cell: &Cell, seen: motion::Seen) {
        let mtm = self.controller.mtm();
        let tile: Retained<Tile> = unsafe { msg_send![Tile::alloc(mtm), init] };
        let view = tile.view();
        view.setWantsLayer(true);
        tile.fill(cell);
        view.setFrame(seen.frame);
        self.source.ivars().view.addSubview(&view);
        if let Some(layer) = view.layer() {
            motion::vanish(&layer, seen.opacity);
        }
        self.ghosts.borrow_mut().push(view.clone());
        schedule_block(motion::DURATION, false, move || view.removeFromSuperview());
    }

    pub(super) fn clear_ghosts(&self) {
        for view in self.ghosts.take() {
            view.removeFromSuperview();
        }
    }

    pub(super) fn refill(&self, old: &[Cell]) {
        let ivars = self.source.ivars();
        let cells = ivars.cells.borrow();
        for item in &ivars.view.visibleItems() {
            let index = ivars
                .view
                .indexPathForItem(&item)
                .and_then(|path| usize::try_from(path.item()).ok());
            if let Some(index) = index
                && let (Some(old), Some(new)) = (old.get(index), cells.get(index))
                && !old.same_shape(new)
                && let Ok(tile) = item.downcast::<Tile>()
            {
                tile.refill(old, new);
            }
        }
        let changed: Vec<usize> = old
            .iter()
            .zip(cells.iter())
            .enumerate()
            .filter(|(_, (old, new))| !old.same_shape(new))
            .map(|(index, _)| index)
            .collect();
        for row in &changed {
            let faded =
                old[*row].markers != cells[*row].markers || old[*row].image != cells[*row].image;
            if faded
                && let Some(view) = isize::try_from(*row)
                    .ok()
                    .and_then(|row| ivars.table.rowViewAtRow_makeIfNecessary(row, false))
            {
                motion::crossfade(&view);
            }
        }
        drop(cells);
        self.reload_rows(&changed);
    }

    fn reload_rows(&self, rows: &[usize]) {
        let table = &self.source.ivars().table;
        let columns =
            NSIndexSet::indexSetWithIndexesInRange(NSRange::new(0, table.tableColumns().count()));
        table.reloadDataForRowIndexes_columnIndexes(&index_set(rows), &columns);
    }

    pub(super) fn move_rows(&self, plan: &Plan) {
        let table = &self.source.ivars().table;
        NSAnimationContext::beginGrouping();
        let context = NSAnimationContext::currentContext();
        context.setDuration(motion::DURATION);
        context.setTimingFunction(Some(&motion::timing()));
        table.beginUpdates();
        table.removeRowsAtIndexes_withAnimation(
            &index_set(&plan.removed),
            NSTableViewAnimationOptions::EffectFade,
        );
        for (from, to) in &plan.moved {
            table.moveRowAtIndex_toIndex(*from, *to);
        }
        table.insertRowsAtIndexes_withAnimation(
            &index_set(&plan.inserted),
            NSTableViewAnimationOptions::EffectFade,
        );
        table.endUpdates();
        NSAnimationContext::endGrouping();
        self.reload_rows(&plan.changed);
    }
}

pub(super) struct Plan {
    removed: Vec<usize>,
    pub(super) moved: Vec<(isize, isize)>,
    inserted: Vec<usize>,
    changed: Vec<usize>,
}

impl Plan {
    pub(super) fn new(
        old: &[ItemId],
        new: &[ItemId],
        old_cells: &[Cell],
        new_cells: &[Cell],
    ) -> Self {
        let was: HashMap<ItemId, usize> = old.iter().copied().zip(0..).collect();
        let now: HashSet<ItemId> = new.iter().copied().collect();
        let mut rows: Vec<ItemId> = old.iter().copied().filter(|id| now.contains(id)).collect();
        let mut moved = Vec::new();
        for (to, id) in new.iter().filter(|id| was.contains_key(id)).enumerate() {
            if rows[to] == *id {
                continue;
            }
            if let Some(from) = rows.iter().position(|other| other == id) {
                rows.remove(from);
                rows.insert(to, *id);
                if let (Ok(from), Ok(to)) = (isize::try_from(from), isize::try_from(to)) {
                    moved.push((from, to));
                }
            }
        }
        return Self {
            removed: (0..old.len())
                .filter(|index| !now.contains(&old[*index]))
                .collect(),
            moved,
            inserted: (0..new.len())
                .filter(|index| !was.contains_key(&new[*index]))
                .collect(),
            changed: (0..new.len())
                .filter(|index| {
                    was.get(&new[*index])
                        .is_some_and(|before| !old_cells[*before].same_shape(&new_cells[*index]))
                })
                .collect(),
        };
    }
}

fn index_set(indexes: &[usize]) -> Retained<NSMutableIndexSet> {
    let set = NSMutableIndexSet::new();
    for index in indexes {
        set.addIndex(*index);
    }
    return set;
}
