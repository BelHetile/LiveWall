use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2_app_kit::{NSMenu, NSMenuItem};

use crate::i18n::{key, tr};
use crate::ui::controls;
use crate::ui::state::{Filter, Only, Within};
use crate::ui::view::Library;

pub fn folder_menu(
    mtm: MainThreadMarker,
    library: &Library,
    filter: &Filter,
    target: &AnyObject,
    action: Sel,
) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let chosen = filter.within.tag(library);
    let entry = |title: &str, tag: isize| {
        let item = controls::menu_item(mtm, title, Some(action), Some(target));
        item.setTag(tag);
        item.setState(controls::state(tag == chosen));
        menu.addItem(&item);
        return item;
    };
    entry(&tr(key("All Folders")), Within::All.tag(library));
    entry(&tr(key("Unfiled")), Within::Unfiled.tag(library));
    if !library.folders.is_empty() {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    for (index, name) in library.folders.iter().enumerate() {
        if let Ok(tag) = isize::try_from(index) {
            entry(name, tag).setEnabled(!library.sealed(index));
        }
    }
    return menu;
}

pub fn kind_menu(
    mtm: MainThreadMarker,
    filter: &Filter,
    target: &AnyObject,
    action: Sel,
) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    for (tag, (only, title)) in (0..).zip(Only::ALL) {
        if only.is_kind() {
            let item = controls::menu_item(mtm, &tr(title), Some(action), Some(target));
            item.setTag(tag);
            item.setState(controls::state(filter.only.contains(&only)));
            menu.addItem(&item);
        }
    }
    return menu;
}
