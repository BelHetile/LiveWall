//! A locked wallpaper goes neither to the desktop nor to the Lock Screen.
use super::denies;
use crate::model::{Item, Library};
use proto::{ApplyTarget, Request};
use serde_json::json;
use uuid::Uuid;

#[test]
fn a_locked_wallpaper_cannot_be_set_on_both_screens() {
    let public = Uuid::from_u128(1);
    let sealed = Uuid::from_u128(2);
    let missing = Uuid::from_u128(3);
    let mut library = Library::default();
    let folder = library.create_folder("Fixture sealed".into());
    library.set_folder_flags(folder, Some(true), Some(true));
    for (id, folder) in [(public, None), (sealed, Some(folder))] {
        let item: Item = serde_json::from_value(json!({
            "id":id,"kind":"image","title":"Fixture","path":"/fixture/never-opened.png",
            "added_at":"1970-01-01T00:00:00Z","folder":folder
        }))
        .unwrap();
        library.items.push(item);
    }
    for (item, denied) in [(public, false), (sealed, true), (missing, false)] {
        let item = item.to_string();
        let both = Request::ApplyBoth {
            item: item.clone(),
            target: ApplyTarget::Default,
            everywhere: false,
            time: None,
            transition: None,
        };
        let one = Request::Apply { item: Some(item), target: ApplyTarget::Default, transition: None };
        assert_eq!(denies(&library, &both), denied);
        assert_eq!(denies(&library, &one), denied);
    }
    assert!(!denies(&library, &Request::LockFollowDesktop));
}
