use crate::model::{ItemId, Library};

// Only an unambiguous public item may give AppKit a detached thumbnail.
pub(super) fn public_drag(library: &Library, id: ItemId) -> bool {
    let mut items = library.items.iter().filter(|item| item.id == id);
    let Some(item) = items.next() else { return false };
    if items.next().is_some() {
        return false;
    }
    let Some(folder) = item.folder else { return true };
    let mut matches = library.folders.iter().filter(|entry| entry.id == folder);
    matches.next().is_some_and(|entry| !entry.locked) && matches.next().is_none()
}

/// Whether a search gives away the name of something private. `fold` is how the search compares names.
pub(super) fn protected_query<'a>(
    model: &str,
    displayed: &str,
    titles: impl Iterator<Item = &'a str>,
    fold: impl Fn(&str) -> String,
) -> bool {
    let queries = [model, displayed].map(|s| fold(s.trim()));
    if queries.iter().all(String::is_empty) {
        return false;
    }
    titles.filter(|name| !name.is_empty()).any(|name| {
        let title = fold(name);
        queries.iter().any(|q| !q.is_empty() && (title.contains(q) || q.contains(&title)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn protected_and_ambiguous_wallpapers_cannot_leave_drag_pixels_behind() {
        let mut library = Library::default();
        let folder = library.create_folder("Fixture".into());
        let id = ItemId::from_u128(77);
        let item = serde_json::from_value(json!({"id":id, "kind":"image", "path":"fixture.png",
            "title":"fixture", "added_at":"1970-01-01T00:00:00Z", "folder":folder}))
        .unwrap();
        assert!(!public_drag(&library, id));
        library.items.push(item);
        assert!(public_drag(&library, id));
        library.folders[0].locked = true;
        assert!(!public_drag(&library, id));
        library.folders[0].locked = false;
        library.folders.push(library.folders[0].clone());
        assert!(!public_drag(&library, id));
        library.folders.clear();
        assert!(!public_drag(&library, id));
        library.items[0].folder = None;
        assert!(public_drag(&library, id));
        library.items.push(library.items[0].clone());
        assert!(!public_drag(&library, id));
    }

    #[test]
    fn relocking_scrubs_both_committed_and_edited_private_queries_only() {
        let titles = || ["Тихий закат", "Second wallpaper"].into_iter();
        for (model, field) in [("ТИХИЙ", ""), ("", "закат"), ("", "Тихий закат!"), ("Second wallpaper", "public")]
        {
            assert!(protected_query(model, field, titles(), str::to_lowercase));
        }
        assert!(!protected_query("sea", "sea", titles(), str::to_lowercase));
        assert!(!protected_query("", " ", titles(), str::to_lowercase));
    }
}
