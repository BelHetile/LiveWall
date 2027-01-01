//! File sizes are display metadata, not authorization to open or mutate a source.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::SystemTime;

use crate::model::{Item, ItemId, ItemKind};
use crate::paths::{DirKind, Paths, Visibility};

/// When the file changed last and how large it is; a folder counts with everything in it.
type Size = (Option<SystemTime>, u64);

#[derive(PartialEq, Eq)]
struct Revision {
    path: String,
    directory: std::path::PathBuf,
    kind: ItemKind,
    media: Option<ItemId>,
    visibility: Visibility,
}

struct Entry {
    revision: Arc<Revision>,
    size: Size,
    // Shown as it is until the file has been looked at again.
    old: bool,
}

struct Check {
    paths: Paths,
    item: Item,
    revision: Weak<Revision>,
    known: Size,
}

impl Check {
    // Only the worker touches disk; reject escaped paths just as an ordinary managed read would.
    fn measure(&self, visibility: Visibility) -> Size {
        let Ok(path) = self.paths.managed_item_path(&self.item, visibility) else { return (None, 0) };
        let Ok(stat) = std::fs::symlink_metadata(&path) else { return (None, 0) };
        let modified = stat.modified().ok();
        // Counting the files of a folder takes a while, so it is done once per change.
        if modified.is_some() && modified == self.known.0 {
            return self.known;
        }
        (modified, if stat.is_dir() { scene::bundle::weight(&path) } else { stat.len() })
    }
}

#[derive(Default)]
pub(super) struct Weights {
    entries: HashMap<ItemId, Entry>,
    pending: Vec<Check>,
    running: bool,
}

impl Weights {
    #[cfg(test)]
    pub fn queued(&self) -> usize {
        self.pending.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.pending.clear();
    }

    /// Files can change behind the back of a closed window. The next look at the library checks them again.
    pub fn recheck(&mut self) {
        for entry in self.entries.values_mut() {
            entry.old = true;
        }
    }

    pub fn retain(&mut self, visible: &HashSet<ItemId>) {
        self.entries.retain(|id, _| visible.contains(id));
        self.pending.retain(|check| check.revision.strong_count() > 0);
    }

    pub fn remove(&mut self, id: ItemId) {
        self.entries.remove(&id);
    }

    pub fn get(&mut self, paths: &Paths, item: &Item, visibility: Visibility) -> Size {
        let directory = paths.dir_for(DirKind::Wallpapers, visibility);
        if let Some(entry) = self.entries.get_mut(&item.id)
            && entry.revision.path == item.path
            && entry.revision.media == item.media_revision
            && entry.revision.kind == item.kind
            && entry.revision.directory == directory
            && entry.revision.visibility == visibility
        {
            if std::mem::take(&mut entry.old) {
                let revision = Arc::downgrade(&entry.revision);
                self.pending.push(Check { paths: paths.clone(), item: item.clone(), revision, known: entry.size });
            }
            return entry.size;
        }
        let revision = Arc::new(Revision {
            path: item.path.clone(),
            directory,
            kind: item.kind,
            media: item.media_revision,
            visibility,
        });
        let known = (None, 0);
        self.pending.push(Check {
            paths: paths.clone(),
            item: item.clone(),
            revision: Arc::downgrade(&revision),
            known,
        });
        self.entries.insert(item.id, Entry { revision, size: known, old: false });
        known
    }

    fn measured(&mut self, result: Vec<(ItemId, Weak<Revision>, Size)>) -> bool {
        let mut changed = false;
        for (id, revision, size) in result {
            if let Some(entry) = self.entries.get_mut(&id)
                && Weak::ptr_eq(&revision, &Arc::downgrade(&entry.revision))
                && entry.size != size
            {
                entry.size = size;
                changed = true;
            }
        }
        changed
    }

    pub fn start(&mut self) {
        if self.running || self.pending.is_empty() {
            return;
        }
        self.running = true;
        let batch = std::mem::take(&mut self.pending);
        dispatch2::DispatchQueue::global_queue(dispatch2::GlobalQueueIdentifier::QualityOfService(
            dispatch2::DispatchQoS::Utility,
        ))
        .exec_async(move || {
            let result = measure(batch);
            super::deliver(move |ui| {
                let cache = &mut ui.thumbs.weights;
                cache.running = false;
                let changed = cache.measured(result);
                cache.start();
                if changed {
                    super::changed();
                }
            });
        });
    }
}

fn measure(batch: Vec<Check>) -> Vec<(ItemId, Weak<Revision>, Size)> {
    batch
        .into_iter()
        .filter_map(|check| {
            let size = check.measure(check.revision.upgrade()?.visibility);
            Some((check.item.id, check.revision, size))
        })
        .collect()
}

#[cfg(test)]
pub(super) fn test_item(id: ItemId) -> Item {
    serde_json::from_value(serde_json::json!({"id": id, "path": format!("/{id}.png"), "kind": "image", "title": "fixture", "added_at": "2026-01-01T00:00:00Z"})).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(paths: &Paths, item: &mut Item, bytes: &[u8]) {
        let path = paths
            .dir_for(DirKind::Wallpapers, Visibility::Public)
            .join(format!("{}.png", Paths::managed_stem(item).unwrap()));
        std::fs::write(&path, bytes).unwrap();
        item.path = path.to_string_lossy().into_owned();
    }

    /// Looks at the library once; how many files had to be checked for it, and the sizes that were shown.
    fn look(cache: &mut Weights, paths: &Paths, items: &[Item]) -> (usize, Vec<u64>) {
        let shown = items.iter().map(|item| cache.get(paths, item, Visibility::Public).1).collect();
        let batch = std::mem::take(&mut cache.pending);
        let checked = batch.len();
        cache.measured(measure(batch));
        (checked, shown)
    }

    #[test]
    fn five_hundred_rows_check_only_new_files() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().canonicalize().unwrap());
        paths.ensure().unwrap();
        let mut items: Vec<_> = (0..500).map(|_| test_item(ItemId::new_v4())).collect();
        for item in &mut items {
            prepare(&paths, item, &[1]);
        }
        let mut cache = Weights::default();
        assert_eq!(look(&mut cache, &paths, &items).0, 500);
        assert_eq!(look(&mut cache, &paths, &items), (0, vec![1; 500]));
        items[17].title = "new title".into();
        assert_eq!(look(&mut cache, &paths, &items).0, 0);
        items[17].media_revision = Some(ItemId::new_v4());
        prepare(&paths, &mut items[17], &[1]);
        assert_eq!(look(&mut cache, &paths, &items).0, 1);
        let visible = items[40..].iter().map(|item| item.id).collect();
        cache.retain(&visible);
        assert_eq!(look(&mut cache, &paths, &items[40..]).0, 0);
    }

    #[test]
    fn a_file_changed_behind_a_closed_window_is_seen_the_next_time_and_the_old_size_stays_until_then() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().canonicalize().unwrap());
        paths.ensure().unwrap();
        let mut items = [test_item(ItemId::new_v4()), test_item(ItemId::new_v4())];
        for item in &mut items {
            prepare(&paths, item, &[1]);
        }
        let mut cache = Weights::default();
        look(&mut cache, &paths, &items);
        prepare(&paths, &mut items[1], &[1; 3]);
        let later = SystemTime::now() + std::time::Duration::from_mins(1);
        std::fs::File::options().write(true).open(&items[1].path).unwrap().set_modified(later).unwrap();
        assert_eq!(look(&mut cache, &paths, &items), (0, vec![1, 1]));
        cache.recheck();
        assert_eq!(look(&mut cache, &paths, &items), (2, vec![1, 1]));
        assert_eq!(look(&mut cache, &paths, &items), (0, vec![1, 3]));
    }
}
