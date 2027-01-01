use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::app::{App, Event, post};
use crate::i18n::tr;
use crate::import;
use crate::model::{Item, ItemKind};
use crate::paths::DirKind;
use crate::ui::workshop::{DownloadChange, Event as ShopEvent, Failure};

impl App {
    pub(in crate::app) fn workshop_imported(
        &mut self,
        id: u64,
        report: import::Report,
        base: Option<u64>,
    ) {
        self.shop.importing.remove(&id);
        self.workshop_clear_originals();
        let mut main: Option<Item> = None;
        let mut extras: Vec<Item> = Vec::new();
        let mut skipped_reason: Option<String> = None;
        for imported in report.imported {
            let item = imported.item;
            if item.workshop == Some(id) && main.is_none() {
                main = Some(item);
            } else {
                extras.push(item);
            }
        }
        if let Some(failed) = report.results.iter().find(|result| result.reason.is_some()) {
            skipped_reason.clone_from(&failed.reason);
        }
        let Some(main) = main else {
            self.workshop_fail(
                id,
                Failure::Message(
                    skipped_reason
                        .unwrap_or_else(|| tr("Could not add the wallpaper to the library.")),
                ),
            );
            return;
        };
        let mut touched: Vec<Item> = Vec::new();
        let existing = self
            .library
            .items
            .iter()
            .position(|item| item.workshop == Some(id));
        if let Some(index) = existing {
            match self.update_workshop_item(index, main) {
                Ok(item) => touched.push(item),
                Err(error) => {
                    tracing::warn!(%error, "cannot update Workshop item");
                    self.workshop_fail(id, Failure::Message(error));
                    return;
                }
            }
        } else {
            let item = main;
            if let Err(response) = self.add_items(vec![item], None) {
                let message = match response.body {
                    proto::ResponseBody::Err(body) => body.message,
                    proto::ResponseBody::Ok { .. } => {
                        tr("Could not add the wallpaper to the library.")
                    }
                };
                self.workshop_fail(id, Failure::Message(message));
                return;
            }
            if let Some(added) = self
                .library
                .items
                .iter()
                .rev()
                .find(|item| item.workshop == Some(id))
            {
                touched.push(added.clone());
            }
        }
        for item in extras {
            let workshop = item.workshop;
            let known = workshop.is_some_and(|value| {
                value == id
                    || self
                        .library
                        .items
                        .iter()
                        .any(|entry| entry.workshop == Some(value))
            });
            if known || workshop.is_none() || (base.is_some() && workshop != base) {
                if let Err(error) = remove_path(Path::new(&item.path)) {
                    tracing::warn!(%error, path = %item.path, "cannot discard an extra Workshop item");
                }
                continue;
            }
            let path = item.path.clone();
            if let Err(response) = self.add_items(vec![item], None) {
                tracing::warn!(?response, "cannot add the preset base item");
                if let Err(error) = remove_path(Path::new(&path)) {
                    tracing::warn!(%error, path = %path, "cannot discard an extra Workshop item");
                }
                continue;
            }
            if let Some(added) = self
                .library
                .items
                .iter()
                .rev()
                .find(|entry| entry.workshop == workshop)
            {
                touched.push(added.clone());
            }
        }
        for item in &touched {
            self.ensure_thumbnail(item);
        }
        self.shop.failed.remove(&id);
        post(Event::WorkshopEvent(ShopEvent::Library(
            self.workshop_library(),
        )));
        post(Event::WorkshopEvent(ShopEvent::Download {
            id,
            change: DownloadChange::Done,
        }));
        if touched.iter().any(|item| item.kind == ItemKind::Scene) {
            self.workshop_ensure_assets();
        }
    }

    fn update_workshop_item(&mut self, index: usize, incoming: Item) -> Result<Item, String> {
        let existing = self.library.items[index].clone();
        let old_path = PathBuf::from(&existing.path);
        let new_path = PathBuf::from(&incoming.path);
        let same_kind = old_path.extension() == new_path.extension();
        let schema = crate::properties::Schema::load(&new_path);
        let properties = merge_properties(&incoming.properties, &existing.properties, &schema);
        let replacement = stage_replacement(&old_path, &new_path).map_err(|error| {
            if new_path != old_path
                && let Err(remove) = remove_path(&new_path)
            {
                tracing::warn!(%remove, path = %new_path.display(), "cannot discard new Workshop files");
            }
            return format!("cannot replace the item files: {error}");
        })?;
        let mut updated = incoming;
        updated.properties = properties;
        if same_kind && old_path != new_path {
            updated.path.clone_from(&existing.path);
        }
        updated.id = existing.id;
        updated.added_at = existing.added_at;
        updated.folder = existing.folder;
        updated.mode = existing.mode;
        updated.modes = existing.modes.clone();
        updated.volume = existing.volume;
        updated.speed = existing.speed;
        updated.muted = existing.muted;
        updated.still_time = existing.still_time;
        updated.favorite = existing.favorite;
        updated.hotkey.clone_from(&existing.hotkey);
        updated.used_at = existing.used_at;
        updated.title.clone_from(&existing.title);
        let visibility = self.library.visibility(&existing);
        let thumb = self
            .paths
            .dir_for(DirKind::Thumbs, visibility)
            .join(format!("{}.jpg", existing.id));
        self.library.items[index] = updated.clone();
        self.engine.forget(existing.id);
        self.save_and_reapply();
        replacement.commit();
        if let Err(error) = std::fs::remove_file(&thumb)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, path = %thumb.display(), "cannot remove old thumbnail");
        }
        return Ok(updated);
    }
}

fn merge_properties(
    incoming: &BTreeMap<String, serde_json::Value>,
    existing: &BTreeMap<String, serde_json::Value>,
    schema: &crate::properties::Schema,
) -> BTreeMap<String, serde_json::Value> {
    let mut merged = incoming.clone();
    for (name, value) in existing {
        if schema.find(name).is_none() {
            continue;
        }
        let mut single = BTreeMap::new();
        if schema.set(&mut single, name, Some(value.clone())).is_err() {
            continue;
        }
        match single.get(name) {
            Some(value) => {
                merged.insert(name.clone(), value.clone());
            }
            None => {
                merged.remove(name);
            }
        }
    }
    return merged;
}

struct Replacement {
    old_path: PathBuf,
    backup: Option<PathBuf>,
    remove_old: bool,
}

impl Replacement {
    fn commit(self) {
        if let Some(backup) = self.backup
            && let Err(error) = remove_path(&backup)
        {
            tracing::warn!(%error, path = %backup.display(), "cannot remove old Workshop files");
        }
        if self.remove_old
            && let Err(error) = remove_path(&self.old_path)
        {
            tracing::warn!(%error, path = %self.old_path.display(), "cannot remove old Workshop files");
        }
    }
}

fn copy_files(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = match std::fs::symlink_metadata(from) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !meta.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_files(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    return Ok(());
}

fn stage_replacement(old_path: &Path, new_path: &Path) -> std::io::Result<Replacement> {
    if old_path == new_path {
        return Ok(Replacement {
            old_path: old_path.to_path_buf(),
            backup: None,
            remove_old: false,
        });
    }
    if old_path.extension() != new_path.extension() {
        return Ok(Replacement {
            old_path: old_path.to_path_buf(),
            backup: None,
            remove_old: true,
        });
    }
    let carry_files = old_path.is_dir() && new_path.is_dir();
    let backup = old_path.with_file_name(format!(
        ".workshop-old-{}.{}",
        uuid::Uuid::new_v4(),
        old_path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("item")
    ));
    std::fs::rename(old_path, &backup)?;
    if let Err(error) = std::fs::rename(new_path, old_path) {
        if let Err(restore) = std::fs::rename(&backup, old_path) {
            tracing::error!(
                %restore,
                from = %backup.display(),
                to = %old_path.display(),
                "cannot restore old Workshop files"
            );
        }
        return Err(error);
    }
    if carry_files
        && backup.is_dir()
        && let Err(error) = copy_files(&backup.join("files"), &old_path.join("files"))
    {
        if let Err(remove) = remove_path(old_path) {
            tracing::warn!(%remove, path = %old_path.display(), "cannot discard new Workshop files");
        }
        if let Err(restore) = std::fs::rename(&backup, old_path) {
            tracing::error!(
                %restore,
                from = %backup.display(),
                to = %old_path.display(),
                "cannot restore old Workshop files"
            );
        }
        return Err(error);
    }
    return Ok(Replacement {
        old_path: old_path.to_path_buf(),
        backup: Some(backup),
        remove_old: false,
    });
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        return std::fs::remove_dir_all(path);
    }
    if path.exists() {
        return std::fs::remove_file(path);
    }
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compatible_overrides_survive_an_update() {
        let schema = crate::properties::Schema::parse(&json!({
            "properties": {
                "flag": { "type": "bool", "value": false },
                "speed": { "type": "slider", "value": 1, "min": 0, "max": 10 },
                "pick": { "type": "file", "value": "" }
            }
        }));
        let existing = BTreeMap::from([
            ("flag".to_string(), json!(true)),
            ("speed".to_string(), json!(4)),
            ("pick".to_string(), json!("files/a.png")),
            ("gone".to_string(), json!(true)),
            ("changed_type".to_string(), json!(true)),
        ]);
        let incoming = BTreeMap::from([("incoming".to_string(), json!(7))]);
        let merged = merge_properties(&incoming, &existing, &schema);
        assert_eq!(merged.get("flag"), Some(&json!(true)));
        assert_eq!(merged.get("speed"), Some(&json!(4.0)));
        assert_eq!(merged.get("pick"), Some(&json!("files/a.png")));
        assert!(!merged.contains_key("gone"));
        assert!(!merged.contains_key("changed_type"));
        assert_eq!(merged.get("incoming"), Some(&json!(7)));

        let changed = crate::properties::Schema::parse(&json!({
            "properties": {
                "speed": { "type": "bool", "value": false },
                "flag": { "type": "slider", "value": 1, "min": 0, "max": 10 }
            }
        }));
        let merged = merge_properties(&incoming, &existing, &changed);
        assert!(!merged.contains_key("speed"));
        assert!(!merged.contains_key("flag"));
    }

    #[test]
    fn replacing_files_carries_chosen_files_and_rolls_back_on_failure() {
        let root = tempfile::tempdir().expect("dir");
        let old = root.path().join("old.scene");
        let new = root.path().join("new.scene");
        std::fs::create_dir_all(old.join("files")).expect("old files");
        std::fs::write(old.join("marker"), b"old").expect("marker");
        std::fs::write(old.join("files/chosen.png"), b"chosen").expect("chosen");
        std::fs::create_dir_all(&new).expect("new");
        std::fs::write(new.join("marker"), b"new").expect("new marker");

        let replacement = stage_replacement(&old, &new).expect("stage");
        assert_eq!(std::fs::read(old.join("marker")).expect("marker"), b"new");
        assert_eq!(
            std::fs::read(old.join("files/chosen.png")).expect("chosen"),
            b"chosen"
        );
        assert!(!new.exists());
        replacement.commit();
        assert_eq!(std::fs::read(old.join("marker")).expect("marker"), b"new");

        let old = root.path().join("old2.scene");
        let new = root.path().join("new2.scene");
        std::fs::create_dir_all(old.join("files")).expect("old files");
        std::fs::write(old.join("marker"), b"old").expect("marker");
        std::fs::write(old.join("files/chosen.png"), b"chosen").expect("chosen");
        std::fs::create_dir_all(&new).expect("new");
        std::fs::write(new.join("marker"), b"new").expect("new marker");
        std::fs::write(new.join("files"), b"blocker").expect("blocker");
        assert!(stage_replacement(&old, &new).is_err());
        assert_eq!(std::fs::read(old.join("marker")).expect("marker"), b"old");
        assert_eq!(
            std::fs::read(old.join("files/chosen.png")).expect("chosen"),
            b"chosen"
        );
        assert!(!new.exists());
    }
}
