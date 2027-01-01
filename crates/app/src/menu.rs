use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuDelegate, NSMenuItem, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObject, NSObjectProtocol, NSSize, NSString};
use serde::Serialize;

use crate::app::{Event, post};
use crate::i18n::Strings;
use crate::ui::status_popover::{Popover, State as PopoverState};

const STATUS_ICON: &[u8] = include_bytes!("../../../resources/status-icon@2x.png");
const STATUS_ICON_POINTS: f64 = 18.0;
const CHECK_UPDATES_TAG: isize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(isize)]
pub enum MenuAction {
    TogglePause = 1,
    Next = 2,
    Previous = 3,
    Random = 4,
    ToggleMute = 5,
    ToggleLaunchAtLogin = 6,
    Quit = 7,
    OpenLibrary = 8,
    OpenSettings = 10,
}

impl MenuAction {
    const ALL: [Self; 9] = [
        Self::OpenLibrary,
        Self::OpenSettings,
        Self::TogglePause,
        Self::Next,
        Self::Previous,
        Self::Random,
        Self::ToggleMute,
        Self::ToggleLaunchAtLogin,
        Self::Quit,
    ];

    fn tag(self) -> isize {
        return self as isize;
    }

    pub(crate) fn from_tag(tag: isize) -> Option<Self> {
        return Self::ALL.into_iter().find(|action| action.tag() == tag);
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    unsafe impl NSMenuDelegate for MenuTarget {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            if let Some(item) = menu.itemWithTag(CHECK_UPDATES_TAG) {
                item.setEnabled(crate::ui::updates::menu_enabled(self.mtm(), &item));
            }
        }
    }

    impl MenuTarget {
        #[unsafe(method(checkForUpdates:))]
        fn check_for_updates(&self, _sender: Option<&AnyObject>) {
            crate::ui::updates::check(self.mtm());
        }

        #[unsafe(method(menuAction:))]
        fn menu_action(&self, sender: Option<&NSMenuItem>) {
            if let Some(action) = sender.and_then(|item| MenuAction::from_tag(item.tag())) {
                post(Event::Menu(action));
            }
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        return unsafe { msg_send![super(this), init] };
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuState {
    pub title: Option<String>,
    pub paused: bool,
    pub status: Option<String>,
    pub muted: bool,
    pub launch_at_login: bool,
}

pub struct Menu {
    status_item: Retained<NSStatusItem>,
    root: Retained<NSMenu>,
    popover: Option<Popover>,
    labels: std::cell::RefCell<Option<(MenuState, crate::model::Language, &'static str)>>,
    _target: Retained<MenuTarget>,
    title: Retained<NSMenuItem>,
    library: Retained<NSMenuItem>,
    settings: Retained<NSMenuItem>,
    pause: Retained<NSMenuItem>,
    next: Retained<NSMenuItem>,
    previous: Retained<NSMenuItem>,
    random: Retained<NSMenuItem>,
    mute: Retained<NSMenuItem>,
    login: Retained<NSMenuItem>,
    updates: Retained<NSMenuItem>,
    quit: Retained<NSMenuItem>,
}

impl Menu {
    pub fn install(mtm: MainThreadMarker, state: &MenuState, strings: &Strings) -> Self {
        let status_item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        set_status_icon(&status_item, mtm);

        let target = MenuTarget::new(mtm);
        let root = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("LiveWall"));
        root.setAutoenablesItems(false);
        root.setDelegate(Some(ProtocolObject::from_ref(&*target)));

        let title = make_item(mtm, "", None, &target);
        title.setEnabled(false);
        root.addItem(&title);
        let library = make_item(mtm, "", Some(MenuAction::OpenLibrary), &target);
        root.addItem(&library);
        let settings = make_item(mtm, "", Some(MenuAction::OpenSettings), &target);
        root.addItem(&settings);
        root.addItem(&NSMenuItem::separatorItem(mtm));
        let pause = make_item(mtm, "", Some(MenuAction::TogglePause), &target);
        let next = make_item(mtm, "", Some(MenuAction::Next), &target);
        let previous = make_item(mtm, "", Some(MenuAction::Previous), &target);
        let random = make_item(mtm, "", Some(MenuAction::Random), &target);
        let mute = make_item(mtm, "", Some(MenuAction::ToggleMute), &target);
        root.addItem(&pause);
        root.addItem(&next);
        root.addItem(&previous);
        root.addItem(&random);
        root.addItem(&mute);
        root.addItem(&NSMenuItem::separatorItem(mtm));
        let login = make_item(mtm, "", Some(MenuAction::ToggleLaunchAtLogin), &target);
        root.addItem(&login);
        root.addItem(&NSMenuItem::separatorItem(mtm));
        let updates = make_item(mtm, "", None, &target);
        updates.setTag(CHECK_UPDATES_TAG);
        unsafe {
            updates.setTarget(Some(AsRef::<AnyObject>::as_ref(&*target)));
            updates.setAction(Some(sel!(checkForUpdates:)));
        }
        updates.setEnabled(crate::ui::updates::menu_enabled(mtm, &updates));
        root.addItem(&updates);
        let quit = make_quit_item(mtm, &target);
        root.addItem(&quit);

        let popover = status_item.button(mtm).map(|button| Popover::attach(mtm, button, &root));
        if popover.is_none() {
            status_item.setMenu(Some(&root));
        }

        let menu = Self {
            status_item,
            root,
            popover,
            labels: std::cell::RefCell::default(),
            _target: target,
            title,
            library,
            settings,
            pause,
            next,
            previous,
            random,
            mute,
            login,
            updates,
            quit,
        };
        menu.update(state, strings);
        return menu;
    }

    pub fn update(&self, state: &MenuState, strings: &Strings) {
        let updates = crate::ui::updates::check_title(self.root.mtm(), "Check for Updates…");
        let language = crate::i18n::active();
        if self
            .labels
            .borrow()
            .as_ref()
            .is_some_and(|(previous, lang, offer)| previous == state && *lang == language && *offer == updates)
        {
            return;
        }
        self.labels.replace(Some((state.clone(), language, updates)));
        let title = state.title.clone().unwrap_or_else(|| strings.get("No wallpaper"));
        self.title.setTitle(&NSString::from_str(&title));
        self.title.setSubtitle(state.status.as_deref().map(NSString::from_str).as_deref());
        self.library.setTitle(&NSString::from_str(&strings.get("Open library")));
        self.settings.setTitle(&NSString::from_str(&strings.get("Settings…")));
        self.pause.setTitle(&NSString::from_str(&if state.paused {
            strings.get("Resume")
        } else {
            strings.get("Pause")
        }));
        self.next.setTitle(&NSString::from_str(&strings.get("Next")));
        self.previous.setTitle(&NSString::from_str(&strings.get("Previous")));
        self.random.setTitle(&NSString::from_str(&strings.get("Random")));
        self.mute.setTitle(&NSString::from_str(&if state.muted { strings.get("Unmute") } else { strings.get("Mute") }));
        self.login.setTitle(&NSString::from_str(&strings.get("Launch at login")));
        self.login.setState(if state.launch_at_login { NSControlStateValueOn } else { NSControlStateValueOff });
        self.updates.setTitle(&NSString::from_str(&strings.get(updates)));
        self.quit.setTitle(&NSString::from_str(&strings.get("Quit LiveWall")));
    }

    pub(crate) fn update_popover(&self, build: impl FnOnce() -> PopoverState) {
        with_visible(self.popover.as_ref(), Popover::is_visible, |popover| popover.update(&build()));
    }

    pub fn report(&self) -> MenuReport {
        self.updates.setEnabled(crate::ui::updates::menu_enabled(self.root.mtm(), &self.updates));
        let mut items = Vec::new();
        for item in &self.root.itemArray().to_vec() {
            if item.isSeparatorItem() {
                continue;
            }
            items.push(MenuItemReport {
                title: item.title().to_string(),
                enabled: item.isEnabled(),
                checked: item.state() == NSControlStateValueOn,
            });
        }
        return MenuReport { items };
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        if let Some(popover) = &self.popover {
            popover.close();
        }
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
    }
}

#[derive(Serialize)]
pub struct MenuReport {
    pub items: Vec<MenuItemReport>,
}

#[derive(Serialize)]
pub struct MenuItemReport {
    pub title: String,
    pub enabled: bool,
    pub checked: bool,
}

fn make_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<MenuAction>,
    target: &MenuTarget,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            None,
            &NSString::from_str(""),
        )
    };
    if let Some(action) = action {
        item.setTag(action.tag());
        unsafe {
            item.setTarget(Some(AsRef::<AnyObject>::as_ref(target)));
            item.setAction(Some(sel!(menuAction:)));
        }
    }
    return item;
}

fn make_quit_item(mtm: MainThreadMarker, target: &MenuTarget) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(""),
            Some(sel!(menuAction:)),
            &NSString::from_str("q"),
        )
    };
    item.setTag(MenuAction::Quit.tag());
    unsafe { item.setTarget(Some(AsRef::<AnyObject>::as_ref(target))) };
    return item;
}

fn set_status_icon(status_item: &NSStatusItem, mtm: MainThreadMarker) {
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(STATUS_ICON)) else {
        return;
    };
    image.setSize(NSSize::new(STATUS_ICON_POINTS, STATUS_ICON_POINTS));
    image.setTemplate(true);
    if let Some(button) = status_item.button(mtm) {
        button.setImage(Some(&image));
    }
}

fn with_visible<T>(surface: Option<&T>, visible: impl FnOnce(&T) -> bool, update: impl FnOnce(&T)) {
    if let Some(surface) = surface
        && visible(surface)
    {
        update(surface);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_and_unmounted_popovers_never_build_the_library_projection() {
        let mut builds = 0;
        for surface in [None, Some(&false), Some(&true), Some(&false)] {
            with_visible(surface, |open| *open, |_| builds += 1);
        }
        assert_eq!(builds, 1);
    }

    #[test]
    fn updater_menu_tag_cannot_dispatch_a_wallpaper_action() {
        assert_eq!(MenuAction::from_tag(CHECK_UPDATES_TAG), None);
    }
}
