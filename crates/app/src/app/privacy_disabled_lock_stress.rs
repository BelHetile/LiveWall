//! An unsupported legacy command must not reveal hidden item existence.
use super::denies;
use crate::model::{Item, Library};
use proto::{ApplyTarget, Request};
use serde_json::json;
use uuid::Uuid;

#[test]
fn unsupported_legacy_apply_both_has_no_private_item_lookup_result() {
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
    assert!(library.is_private_id(sealed));
    for item in [public, sealed, missing] {
        let request = Request::ApplyBoth {
            item: item.to_string(),
            target: ApplyTarget::Default,
            everywhere: false,
            time: None,
            transition: None,
        };
        assert!(
            !denies(&library, &request),
            "disabled route must return same generic unsupported result after global gates"
        );
    }
    assert!(!denies(&library, &Request::LockFollowDesktop));
}
