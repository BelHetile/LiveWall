use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{NSMenu, NSMenuItem, NSView};
use objc2_core_foundation::CGPoint;

use crate::i18n::tr;
use crate::ui::controls;
use crate::ui::workshop::details::{favorite_title, primary_title};
use crate::ui::workshop::state::State;
use crate::ui::workshop::target;

const DROP: f64 = 6.0;

fn add(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    title: &str,
    icon: &str,
    action: Sel,
) -> Retained<NSMenuItem> {
    let item = controls::menu_item(mtm, title, Some(action), Some(&target(mtm)));
    item.setImage(controls::symbol(icon).as_deref());
    menu.addItem(&item);
    return item;
}

pub fn account(mtm: MainThreadMarker, name: &str) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.addItem(&NSMenuItem::sectionHeaderWithTitle(
        &crate::ui::ns(name),
        mtm,
    ));
    add(
        mtm,
        &menu,
        &tr("Open Steam Profile"),
        "person.crop.circle",
        sel!(accountProfile:),
    );
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add(
        mtm,
        &menu,
        &tr("Sign Out"),
        "rectangle.portrait.and.arrow.right",
        sel!(signOut:),
    );
    return menu;
}

pub fn wallpaper(
    mtm: MainThreadMarker,
    state: &State,
    id: u64,
    with_primary: bool,
) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    if with_primary {
        let primary = state.primary(id);
        let (title, icon) = primary_title(&primary);
        add(mtm, &menu, &title, icon, sel!(detailsPrimary:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    let standing = state.standing(id);
    let (title, icon) = favorite_title(standing);
    let enabled = state.can_change(id);
    menu.setAutoenablesItems(false);
    add(mtm, &menu, &title, icon, sel!(detailsFavorite:)).setEnabled(enabled);
    let (title, icon) = if standing.subscribed {
        (tr("Unsubscribe"), "minus.circle")
    } else {
        (tr("Subscribe"), "plus.circle")
    };
    add(mtm, &menu, &title, icon, sel!(detailsSubscribe:)).setEnabled(enabled);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add(
        mtm,
        &menu,
        &tr("Show more from this creator"),
        "person",
        sel!(detailsAuthor:),
    );
    add(
        mtm,
        &menu,
        &tr("Open in Steam"),
        "arrow.up.right.square",
        sel!(openSteam:),
    );
    add(mtm, &menu, &tr("Copy Link"), "link", sel!(copyLink:));
    return menu;
}

pub fn drop_down(menu: &NSMenu, anchor: &NSView) {
    let bounds = anchor.bounds();
    let y = if anchor.isFlipped() {
        bounds.size.height + DROP
    } else {
        -DROP
    };
    menu.popUpMenuPositioningItem_atLocation_inView(None, CGPoint::new(0.0, y), Some(anchor));
}
