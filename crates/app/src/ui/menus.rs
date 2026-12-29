use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use proto::HotkeyAction;

use crate::ui::actions::{Actions, PRIVACY_KEY};
use crate::ui::state::{FolderChoice, FolderDestination, TAG_ICON_FOLDER, TAG_NEW_FOLDER, folder_glyph, privacy_title};
use crate::ui::widgets::{bind_folder_choice, lock_mark, menu_item, ns, raw};
use crate::ui::{UI, inspector, settings};

fn submenu(mtm: MainThreadMarker, bar: &NSMenu, title: &str, items: &[Retained<NSMenuItem>]) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(title));
    for item in items {
        menu.addItem(item);
    }
    let holder = NSMenuItem::new(mtm);
    holder.setSubmenu(Some(&menu));
    bar.addItem(&holder);
    return menu;
}

fn command_item(
    mtm: MainThreadMarker,
    action: HotkeyAction,
    key: &str,
    modifiers: NSEventModifierFlags,
    target: &AnyObject,
) -> Retained<NSMenuItem> {
    let tag = HotkeyAction::ALL
        .iter()
        .position(|other| *other == action)
        .and_then(|index| isize::try_from(index).ok())
        .unwrap_or(0);
    return menu_item(mtm, settings::action_title(action), sel!(run:), Some(target), tag, Some((key, modifiers)));
}

pub fn main_menu(mtm: MainThreadMarker, actions: &Actions) -> Retained<NSMenu> {
    let command = NSEventModifierFlags::Command;
    let shift = command | NSEventModifierFlags::Shift;
    let option = command | NSEventModifierFlags::Option;
    let target: &AnyObject = actions;
    let bar = NSMenu::new(mtm);
    submenu(
        mtm,
        &bar,
        "LiveWall",
        &[
            menu_item(mtm, "About LiveWall", sel!(orderFrontStandardAboutPanel:), None, 0, None),
            menu_item(mtm, "Check for Updates…", sel!(checkForUpdates:), Some(target), 0, None),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "Settings…", sel!(showSettings:), Some(target), 0, Some((",", command))),
            menu_item(
                mtm,
                privacy_title(false),
                sel!(togglePrivacy:),
                Some(target),
                0,
                Some((PRIVACY_KEY, option | NSEventModifierFlags::Control)),
            ),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "Hide LiveWall", sel!(hideLibrary:), Some(target), 0, Some(("h", command))),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "Quit LiveWall", sel!(quit:), Some(target), 0, Some(("q", command))),
        ],
    );
    submenu(
        mtm,
        &bar,
        "File",
        &[
            menu_item(mtm, "Add Files…", sel!(addFiles:), Some(target), 0, Some(("n", command))),
            menu_item(mtm, "Add Folder…", sel!(addFiles:), Some(target), 1, Some(("n", option))),
            menu_item(mtm, "Download from URL…", sel!(download:), Some(target), 0, Some(("l", command))),
            menu_item(
                mtm,
                "Browse Wallpaper Engine Workshop…",
                sel!(showWorkshop:),
                Some(target),
                0,
                Some(("b", command)),
            ),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "New Folder…", sel!(folder:), Some(target), TAG_NEW_FOLDER, Some(("n", shift))),
            menu_item(mtm, "New Playlist…", sel!(newPlaylist:), Some(target), 0, None),
            menu_item(mtm, "Change Folder Icon…", sel!(folderLock:), Some(target), TAG_ICON_FOLDER, None),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "Close Window", sel!(performClose:), None, 0, Some(("w", command))),
        ],
    );
    submenu(
        mtm,
        &bar,
        "Edit",
        &[
            menu_item(mtm, "Undo", sel!(undo:), None, 0, Some(("z", command))),
            menu_item(mtm, "Redo", sel!(redo:), None, 0, Some(("z", shift))),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "Cut", sel!(cut:), None, 0, Some(("x", command))),
            menu_item(mtm, "Copy", sel!(copy:), None, 0, Some(("c", command))),
            menu_item(mtm, "Paste", sel!(paste:), None, 0, Some(("v", command))),
            menu_item(mtm, "Select All", sel!(selectAll:), None, 0, Some(("a", command))),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "Find", sel!(find:), Some(target), 0, Some(("f", command))),
            menu_item(
                mtm,
                "Deselect",
                sel!(deselect:),
                Some(target),
                0,
                Some(("\u{1b}", NSEventModifierFlags::empty())),
            ),
        ],
    );
    submenu(
        mtm,
        &bar,
        "View",
        &[
            menu_item(mtm, "as Grid", sel!(showGrid:), Some(target), 0, Some(("1", command))),
            menu_item(mtm, "as List", sel!(showList:), Some(target), 0, Some(("2", command))),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "Preview Wallpaper", sel!(previewWallpaper:), Some(target), 0, Some((" ", option))),
            menu_item(mtm, "Show Inspector", sel!(toggleInspector:), None, 0, Some(("i", option))),
            NSMenuItem::separatorItem(mtm),
            menu_item(
                mtm,
                "Enter Full Screen",
                sel!(toggleFullScreen:),
                None,
                0,
                Some(("f", command | NSEventModifierFlags::Control)),
            ),
        ],
    );
    wallpaper_menus(mtm, &bar, target);
    return bar;
}

fn wallpaper_menus(mtm: MainThreadMarker, bar: &NSMenu, target: &AnyObject) {
    let command = NSEventModifierFlags::Command;
    let shift = command | NSEventModifierFlags::Shift;
    let option = command | NSEventModifierFlags::Option;
    submenu(
        mtm,
        bar,
        "Wallpaper",
        &[
            menu_item(mtm, "Set as Wallpaper", sel!(setWallpaper:), Some(target), 0, Some(("\r", command))),
            menu_item(mtm, "Save as Lock Preview", sel!(setLock:), Some(target), 0, Some(("l", shift))),
            menu_item(
                mtm,
                inspector::FRAME_TO_LOCK,
                sel!(lockFrame:),
                Some(target),
                0,
                Some(("l", shift | NSEventModifierFlags::Option)),
            ),
            menu_item(mtm, "Reset to Defaults", sel!(resetSettings:), Some(target), 0, Some(("r", option))),
            menu_item(mtm, "Rotate 90° Clockwise", sel!(rotate:), Some(target), 0, Some(("r", shift))),
            menu_item(
                mtm,
                "Rotate 90° Counterclockwise",
                sel!(rotate:),
                Some(target),
                inspector::ROTATE_LEFT,
                Some(("r", shift | NSEventModifierFlags::Option)),
            ),
            menu_item(mtm, "Remove from Library…", sel!(delete:), Some(target), 0, Some(("\u{8}", command))),
            NSMenuItem::separatorItem(mtm),
            command_item(mtm, HotkeyAction::Next, "]", command, target),
            command_item(mtm, HotkeyAction::Previous, "[", command, target),
            command_item(mtm, HotkeyAction::Random, "r", command, target),
            NSMenuItem::separatorItem(mtm),
            command_item(mtm, HotkeyAction::TogglePause, "p", option, target),
            command_item(mtm, HotkeyAction::VolumeUp, "\u{f700}", command, target),
            command_item(mtm, HotkeyAction::VolumeDown, "\u{f701}", command, target),
            command_item(mtm, HotkeyAction::ToggleMute, "m", shift, target),
        ],
    );
    let window = submenu(
        mtm,
        bar,
        "Window",
        &[
            menu_item(mtm, "Minimize", sel!(performMiniaturize:), None, 0, Some(("m", command))),
            menu_item(mtm, "Zoom", sel!(performZoom:), None, 0, None),
            NSMenuItem::separatorItem(mtm),
            menu_item(mtm, "Bring All to Front", sel!(arrangeInFront:), None, 0, None),
        ],
    );
    NSApplication::sharedApplication(mtm).setWindowsMenu(Some(&window));
}

pub fn context_menu(mtm: MainThreadMarker, index: usize) -> Option<Retained<NSMenu>> {
    use super::library_actions::Action;
    return UI.with_borrow(|ui| {
        let ui = ui.as_ref()?;
        ui.visible_selection(Some(index))?;
        let target: &AnyObject = &ui.actions;
        let source = ui.library.items.get(index)?;
        let item = |title: &str, action: Sel, tag: isize| menu_item(mtm, title, action, Some(target), tag, None);
        let stable = |title: &str, action| {
            super::library_actions::menu_item(mtm, &crate::i18n::tr(title), source.id, action, target)
        };
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let destinations = super::library_actions::destinations(mtm, ui, source.id);
        let wallpaper = NSMenuItem::new(mtm);
        wallpaper.setTitle(&ns("Set as Wallpaper"));
        wallpaper.setSubmenu(Some(&destinations));
        wallpaper.setEnabled(ui.library.items.get(index).is_some_and(|entry| entry.playable));
        menu.addItem(&wallpaper);
        let screen = stable("Apply to Default Screen…", Action::StaticBaselineApply);
        screen.setEnabled(super::screen_integration::can_apply(source.id));
        screen.setToolTip(Some(&ns("Enable Default Screen Integration in General Settings. Only supported public managed static wallpapers may be applied.")));
        menu.addItem(&screen);
        let both = NSMenuItem::new(mtm);
        both.setTitle(&ns("Set as Wallpaper and Lock Screen (Unavailable)"));
        both.setSubmenu(Some(&super::library_actions::both_destinations(mtm, ui, source.id)));
        both.setEnabled(source.playable && super::state::native_lock_supported());
        both.setToolTip(Some(&ns(super::state::NATIVE_LOCK_UNAVAILABLE)));
        menu.addItem(&both);
        let preview = stable("Preview Wallpaper", Action::Preview);
        preview.setEnabled(source.playable);
        menu.addItem(&preview);
        let lock = stable("Save as Lock Preview", Action::LockPreview);
        lock.setEnabled(source.playable);
        lock.setToolTip(Some(&ns(super::state::NATIVE_LOCK_UNAVAILABLE)));
        menu.addItem(&lock);
        let turnable = source.kind.turns() && !source.reference && source.playable;
        for (title, turns) in [("Rotate 90° Clockwise", 1), ("Rotate 90° Counterclockwise", 3)] {
            let rotate = stable(title, Action::Rotate { turns });
            rotate.setEnabled(turnable);
            menu.addItem(&rotate);
        }
        if let Some(entry) = ui.library.items.get(index).filter(|entry| entry.optimizable) {
            let optimize = stable("Optimize…", Action::Optimize);
            optimize.setEnabled(entry.progress.is_none());
            menu.addItem(&optimize);
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let folders = NSMenu::new(mtm);
        let current = source.folder;
        let unfiled = item("Unfiled", sel!(moveTo:), 0);
        bind_folder_choice(&unfiled, FolderChoice { item: source.id, destination: FolderDestination::Unfiled });
        unfiled.setState(isize::from(current.is_none()));
        folders.addItem(&unfiled);
        folders.addItem(&NSMenuItem::separatorItem(mtm));
        for (position, name) in ui.library.folders.iter().enumerate() {
            let Some(folder) = ui.library.folder_ids.get(position).copied() else { continue };
            let entry = item(name, sel!(moveTo:), 0);
            bind_folder_choice(
                &entry,
                FolderChoice { item: source.id, destination: FolderDestination::Folder(folder) },
            );
            entry.setTitle(&raw(name));
            entry.setEnabled(!ui.library.sealed(position));
            if let Some(image) = ui.library.folder_image(position) {
                entry.setImage(Some(&image));
            }
            lock_mark(&entry, folder_glyph(&ui.library, position), current == Some(position));
            folders.addItem(&entry);
        }
        folders.addItem(&NSMenuItem::separatorItem(mtm));
        let new_folder = item("New Folder…", sel!(moveTo:), 0);
        bind_folder_choice(&new_folder, FolderChoice { item: source.id, destination: FolderDestination::NewFolder });
        folders.addItem(&new_folder);
        let move_to = NSMenuItem::new(mtm);
        move_to.setTitle(&ns("Move to"));
        move_to.setSubmenu(Some(&folders));
        menu.addItem(&move_to);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        for entry in super::playlists::member_menu(mtm, ui, source.id) {
            menu.addItem(&entry);
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&stable("Rename…", Action::Rename));
        let finder = stable("Show in Finder", Action::Finder);
        finder.setEnabled(super::library_actions::finder_available(source.id));
        menu.addItem(&finder);
        if source.reference {
            menu.addItem(&stable("Relink…", Action::Relink));
            let copy = stable("Make Managed Copy…", Action::MakeManagedCopy);
            copy.setEnabled(source.availability == crate::model::Availability::Available);
            menu.addItem(&copy);
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&stable(
            if source.reference { "Remove Reference…" } else { "Remove from Library…" },
            Action::Delete,
        ));
        return Some(menu);
    });
}
