//! Compact native status-item surface. It uses existing application commands and
//! only retains the current public thumbnail while the popover is visible.

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSImageScaling, NSImageView, NSLayoutAttribute, NSLineBreakMode, NSMenu,
    NSMenuItem, NSPopUpButton, NSPopover, NSPopoverBehavior, NSPopoverDelegate, NSSlider, NSStackView,
    NSStatusBarButton, NSSwitch, NSTextField, NSView, NSViewController,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSPointInRect, NSRectEdge, NSString};
use proto::{ApplyTarget, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::{Event, post};
use crate::menu::MenuAction;
use crate::model::{ItemId, PlaylistId};
use crate::ui::ScopeTicket;
use crate::ui::widgets::{self, Weight};

const WIDTH: f64 = 440.0;
const MARGIN: f64 = 12.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Thumbnail {
    path: PathBuf,
    stamp: super::view::CacheIdentity,
}

impl Thumbnail {
    pub(crate) fn existing(path: PathBuf) -> Option<Self> {
        let stamp = super::view::cache_identity(&path).ok()?;
        Some(Self { path, stamp })
    }
}

/// Don't even invoke the thumbnail lookup for private items, including while unlocked.
pub(crate) fn public_art(private: bool, lookup: impl FnOnce() -> Option<Thumbnail>) -> Option<Thumbnail> {
    if private { None } else { lookup() }
}

pub(crate) fn visible_playlist_name(unlocked: bool, private: bool, name: &str) -> Option<String> {
    (unlocked || !private).then(|| name.to_string())
}

// Raw stable identities stay internal to the popover. Inaccessible bindings
// carry no UUID, title or member count, even when a choice is stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Binding {
    Unbound,
    Visible(PlaylistId),
    Sealed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Destination {
    pub target: ApplyTarget,
    pub ticket: ScopeTicket,
    pub label: String,
    pub binding: Binding,
    pub inherits_playlist: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlaylistChoice {
    pub id: PlaylistId,
    pub title: String,
    pub revision: u64,
    pub eligible: bool,
    pub timer: bool,
    pub shuffle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AssignChoice {
    pub ticket: ScopeTicket,
    pub previous: Binding,
    pub playlist: Option<PlaylistId>,
    pub revision: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShuffleChoice {
    Legacy { ticket: ScopeTicket, previous: bool },
    Timer { ticket: ScopeTicket, id: PlaylistId, revision: u64, previous: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ItemVolume {
    pub id: ItemId,
    pub percent: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SaveWarning {
    pub text: String,
    pub retry: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "independent visible status and permissions")]
pub(crate) struct State {
    pub title: Option<String>,
    pub status: Option<String>,
    pub destination: String,
    pub playlist: Option<String>,
    pub paused: bool,
    pub muted: bool,
    pub volume_percent: f64,
    pub item_volume: Option<ItemVolume>,
    pub active_target: Option<ApplyTarget>,
    pub destinations: Vec<Destination>,
    pub playlists: Vec<PlaylistChoice>,
    pub legacy_shuffle: bool,
    pub private_unlocked: Option<bool>,
    pub busy: bool,
    pub saving: Option<SaveWarning>,
    pub transport: bool,
    pub pause_allowed: bool,
    pub thumbnail: Option<Thumbnail>,
}

impl State {
    pub(crate) fn recovery(heading: String, warning: String) -> Self {
        Self {
            title: Some(heading),
            status: None,
            destination: String::new(),
            playlist: None,
            paused: true,
            muted: true,
            volume_percent: 0.0,
            item_volume: None,
            active_target: None,
            destinations: Vec::new(),
            playlists: Vec::new(),
            legacy_shuffle: false,
            private_unlocked: None,
            busy: true,
            saving: Some(SaveWarning { text: warning, retry: false }),
            transport: false,
            pause_allowed: false,
            thumbnail: None,
        }
    }
}

fn popover_action(tag: isize) -> Option<MenuAction> {
    MenuAction::from_tag(tag).filter(|action| {
        matches!(
            action,
            MenuAction::TogglePause
                | MenuAction::Next
                | MenuAction::Previous
                | MenuAction::Random
                | MenuAction::ToggleMute
                | MenuAction::OpenLibrary
                | MenuAction::OpenSettings
        )
    })
}

fn volume_patch(value: f64) -> Option<Value> {
    value.is_finite().then(|| json!({ "volume": value.clamp(0.0, 100.0) / 100.0 }))
}

fn desired_destination(
    explicit: Option<&ScopeTicket>,
    active: Option<&ApplyTarget>,
    destinations: &[Destination],
) -> Option<usize> {
    // An explicit Space selection is a bound physical/revision ticket, not
    // a raw Space string. Leave a stale choice visually unmatched until the
    // user explicitly chooses again; never jump to the active or Default row.
    // Explicit logical Default remains independent of physical authority.
    destinations.iter().position(|destination| match explicit {
        Some(ScopeTicket::All { .. }) => destination.target == ApplyTarget::Default,
        Some(ticket) => &destination.ticket == ticket,
        None => Some(&destination.target) == active,
    })
}

fn shuffle_choice(state: &State, target: &Destination) -> Option<ShuffleChoice> {
    if state.busy || target.inherits_playlist {
        return None;
    }
    match target.binding {
        Binding::Unbound => {
            Some(ShuffleChoice::Legacy { ticket: target.ticket.clone(), previous: state.legacy_shuffle })
        }
        Binding::Visible(id) => state.playlists.iter().find(|list| list.id == id && list.timer).map(|list| {
            ShuffleChoice::Timer { ticket: target.ticket.clone(), id, revision: list.revision, previous: list.shuffle }
        }),
        Binding::Sealed => None,
    }
}

fn shuffle_value(choice: &ShuffleChoice) -> bool {
    match choice {
        ShuffleChoice::Legacy { previous, .. } | ShuffleChoice::Timer { previous, .. } => *previous,
    }
}

fn represented<T: for<'de> Deserialize<'de>>(popup: &NSPopUpButton) -> Option<T> {
    let item = popup.selectedItem()?;
    if !item.isEnabled() {
        return None;
    }
    serde_json::from_str(&item.representedObject()?.downcast::<NSString>().ok()?.to_string()).ok()
}

fn item<T: Serialize>(popup: &NSPopUpButton, title: &str, value: Option<&T>, enabled: bool) {
    let Some(menu) = popup.menu() else { return };
    let entry = NSMenuItem::new(popup.mtm());
    entry.setTitle(&widgets::raw(title));
    entry.setEnabled(enabled);
    if let Some(value) = value.and_then(|value| serde_json::to_string(value).ok()) {
        unsafe {
            entry.setRepresentedObject(Some(&widgets::raw(&value)));
        }
    }
    menu.addItem(&entry);
}

fn popup(mtm: MainThreadMarker, action: objc2::runtime::Sel, target: &AnyObject) -> Retained<NSPopUpButton> {
    let popup = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    if let Some(menu) = popup.menu() {
        menu.setAutoenablesItems(false);
    }
    unsafe {
        popup.setTarget(Some(target));
        popup.setAction(Some(action));
    }
    popup.widthAnchor().constraintEqualToConstant(246.0).setActive(true);
    popup
}

struct Content {
    art: Retained<NSImageView>,
    title: Retained<NSTextField>,
    meta: Retained<NSTextField>,
    status: Retained<NSTextField>,
    prev: Retained<NSButton>,
    pause: Retained<NSButton>,
    next: Retained<NSButton>,
    random: Retained<NSButton>,
    mute: Retained<NSButton>,
    volume: Retained<NSSlider>,
    volume_label: Retained<NSTextField>,
    default_caption: Retained<NSTextField>,
    item_caption: Retained<NSTextField>,
    target_caption: Retained<NSTextField>,
    playlist_caption: Retained<NSTextField>,
    item_volume: RefCell<Option<(Option<ItemId>, Retained<NSSlider>)>>,
    item_sound: Retained<NSStackView>,
    item_volume_label: Retained<NSTextField>,
    target: Retained<NSPopUpButton>,
    playlist: Retained<NSPopUpButton>,
    shuffle: RefCell<Option<(Option<ShuffleChoice>, Retained<NSSwitch>)>>,
    shuffle_row: Retained<NSStackView>,
    shuffle_label: Retained<NSTextField>,
    private: RefCell<Option<(bool, Retained<NSButton>)>>,
    admin: Retained<NSStackView>,
    warning: Retained<NSTextField>,
    retry: Retained<NSButton>,
    warning_row: Retained<NSStackView>,
    stack: Retained<NSStackView>,
    selected_target: RefCell<Option<ScopeTicket>>,
    library: Retained<NSButton>,
    settings: Retained<NSButton>,
    menu: Retained<NSButton>,
    updates: Retained<NSButton>,
    last: RefCell<Option<State>>,
}

fn detach(row: &NSStackView, view: &NSView) {
    row.removeArrangedSubview(view);
    view.removeFromSuperview();
}

fn volume_slider(mtm: MainThreadMarker, target: &AnyObject, action: objc2::runtime::Sel) -> Retained<NSSlider> {
    let slider = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(0.0, 0.0, 100.0, Some(target), Some(action), mtm)
    };
    slider.setContinuous(false);
    slider.widthAnchor().constraintEqualToConstant(145.0).setActive(true);
    slider
}

fn button(mtm: MainThreadMarker, title: &str, action: MenuAction, target: &AnyObject) -> Retained<NSButton> {
    let result = widgets::compact(mtm, title, Some(sel!(popoverAction:)), Some(target));
    result.setTag(action as isize);
    result
}

fn mount_content(
    mtm: MainThreadMarker,
    popover: &NSPopover,
    stack: &NSStackView,
    top: &NSStackView,
    rows: &[&NSStackView],
) {
    let body = NSView::new(mtm);
    body.widthAnchor().constraintEqualToConstant(WIDTH).setActive(true);
    body.addSubview(stack);
    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    stack.leadingAnchor().constraintEqualToAnchor_constant(&body.leadingAnchor(), 14.0).setActive(true);
    stack.trailingAnchor().constraintEqualToAnchor_constant(&body.trailingAnchor(), -14.0).setActive(true);
    stack.topAnchor().constraintEqualToAnchor_constant(&body.topAnchor(), MARGIN).setActive(true);
    top.leadingAnchor().constraintEqualToAnchor(&stack.leadingAnchor()).setActive(true);
    top.trailingAnchor().constraintEqualToAnchor(&stack.trailingAnchor()).setActive(true);
    stack.bottomAnchor().constraintEqualToAnchor_constant(&body.bottomAnchor(), -MARGIN).setActive(true);
    for row in rows {
        row.trailingAnchor().constraintLessThanOrEqualToAnchor(&stack.trailingAnchor()).setActive(true);
    }
    let controller = NSViewController::new(mtm);
    controller.setView(&body);
    popover.setContentViewController(Some(&controller));
}

impl Content {
    fn new(mtm: MainThreadMarker, popover: &NSPopover, target: &Target) -> Self {
        let art = NSImageView::new(mtm);
        art.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        art.widthAnchor().constraintEqualToConstant(76.0).setActive(true);
        art.heightAnchor().constraintEqualToConstant(56.0).setActive(true);
        let title = widgets::label(mtm, "", 15.0, &Weight::Semibold, &NSColor::labelColor());
        let meta = widgets::label(mtm, "", 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let status = widgets::label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let text = widgets::stack(mtm, &[&title, &meta, &status], true, 2.0);
        text.setAlignment(NSLayoutAttribute::Leading);
        let top = widgets::stack(mtm, &[&art, &text, &widgets::spacer(mtm)], false, 10.0);
        let prev = button(mtm, "Previous", MenuAction::Previous, target);
        let pause = button(mtm, "Pause", MenuAction::TogglePause, target);
        let next = button(mtm, "Next", MenuAction::Next, target);
        let random = button(mtm, "Random", MenuAction::Random, target);
        let transport = widgets::stack(mtm, &[&prev, &pause, &next, &random], false, 6.0);
        let mute = button(mtm, "Mute", MenuAction::ToggleMute, target);
        let volume = volume_slider(mtm, target, sel!(popoverVolume:));
        let label = |title| widgets::label(mtm, title, 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let volume_label = label("");
        let item_volume_label = label("");
        let default_caption = label("Default Volume");
        let item_caption = label("Current Wallpaper Volume");
        let target_caption = label("Assign playlist to");
        let playlist_caption = label("Playlist");
        let sound = widgets::stack(mtm, &[&default_caption, &volume, &volume_label, &mute], false, 7.0);
        let item_sound = widgets::stack(mtm, &[&item_caption, &item_volume_label], false, 7.0);
        let target_popup = popup(mtm, sel!(popoverDestination:), target);
        let playlist = popup(mtm, sel!(popoverPlaylist:), target);
        let target_row = widgets::stack(mtm, &[&target_caption, &target_popup], false, 8.0);
        let list_row = widgets::stack(mtm, &[&playlist_caption, &playlist], false, 8.0);
        let shuffle_label = label("Shuffle");
        let shuffle_row = widgets::stack(mtm, &[&shuffle_label], false, 8.0);
        let library = button(mtm, "Open library", MenuAction::OpenLibrary, target);
        let settings = button(mtm, "Settings…", MenuAction::OpenSettings, target);
        let menu = widgets::compact(mtm, "Menu…", Some(sel!(popoverMenu:)), Some(target));
        let actions = widgets::stack(mtm, &[&library, &settings, &menu], false, 6.0);
        let updates = widgets::compact(mtm, "Check for Updates…", Some(sel!(popoverCheckUpdates:)), Some(target));
        let admin = widgets::stack(mtm, &[&updates], false, 6.0);
        let warning = label("");
        warning.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        warning.setMaximumNumberOfLines(0);
        warning.setPreferredMaxLayoutWidth(260.0);
        let retry = widgets::compact(mtm, "Retry Save", Some(sel!(popoverRetrySave:)), Some(target));
        let warning_row = widgets::stack(mtm, &[&warning, &retry], false, 8.0);
        warning_row.heightAnchor().constraintGreaterThanOrEqualToConstant(36.0).setActive(true);
        let stack = widgets::stack(
            mtm,
            &[&top, &transport, &target_row, &list_row, &shuffle_row, &sound, &item_sound, &actions, &admin],
            true,
            8.0,
        );
        stack.setAlignment(NSLayoutAttribute::Leading);
        mount_content(
            mtm,
            popover,
            &stack,
            &top,
            &[&transport, &sound, &item_sound, &target_row, &list_row, &actions, &admin],
        );
        Self {
            art,
            title,
            meta,
            status,
            prev,
            pause,
            next,
            random,
            mute,
            volume,
            volume_label,
            default_caption,
            item_caption,
            target_caption,
            playlist_caption,
            item_volume: RefCell::new(None),
            item_sound,
            item_volume_label,
            target: target_popup,
            playlist,
            shuffle: RefCell::new(None),
            shuffle_row,
            shuffle_label,
            private: RefCell::new(None),
            admin,
            warning,
            retry,
            warning_row,
            stack,
            selected_target: RefCell::new(None),
            library,
            settings,
            menu,
            updates,
            last: RefCell::new(None),
        }
    }

    fn update(&self, owner: &Target, popover: &NSPopover, state: &State) {
        let mtm = owner.mtm();
        // Refresh the Sparkle gate on each visible interaction; the click path
        // revalidates it again, including if an automatic check became busy.
        let available = crate::updater::available(mtm);
        self.updates.setEnabled(available && crate::updater::can_check(mtm));
        let title = crate::ui::updates::check_title(mtm, "Check for Updates…");
        self.updates.setTitle(&widgets::ns(title));
        let note = if available { title } else { "Updates are not configured for this build." };
        self.updates.setToolTip(Some(&widgets::ns(note)));
        if self.last.borrow().as_ref() == Some(state) {
            return;
        }
        let title = state.title.clone().unwrap_or_else(|| crate::i18n::tr("No wallpaper"));
        self.title.setStringValue(&widgets::raw(&title));
        self.title.setToolTip(Some(&widgets::raw(&title)));
        let metadata = state
            .playlist
            .as_ref()
            .map_or_else(|| state.destination.clone(), |list| format!("{} · {list}", state.destination));
        self.meta.setStringValue(&widgets::raw(&metadata));
        self.meta.setToolTip(Some(&widgets::raw(&metadata)));
        self.status.setStringValue(&widgets::raw(state.status.as_deref().unwrap_or("")));
        self.status.setToolTip(state.status.as_deref().map(widgets::raw).as_deref());
        for control in [&self.prev, &self.next, &self.random] {
            control.setEnabled(state.transport && !state.busy);
        }
        self.pause.setEnabled(!state.busy && state.pause_allowed);
        self.mute.setEnabled(!state.busy);
        self.volume.setEnabled(!state.busy);
        let value = state.volume_percent.clamp(0.0, 100.0);
        self.volume.setDoubleValue(value);
        self.volume_label.setStringValue(&widgets::raw(&format!("{value:.0}%")));
        self.sync_item_volume(owner, state);
        self.sync_private(owner, state);
        let changed = self.last.borrow().as_ref().is_none_or(|old| {
            old.destinations != state.destinations
                || old.playlists != state.playlists
                || old.active_target != state.active_target
                || old.legacy_shuffle != state.legacy_shuffle
                || old.busy != state.busy
        });
        if changed {
            self.refresh_destination(owner, state);
        }
        let warning_view: &NSView = &self.warning_row;
        let warning_attached =
            self.stack.arrangedSubviews().to_vec().iter().any(|view| std::ptr::eq(&raw const **view, warning_view));
        if let Some(warning) = &state.saving {
            self.warning.setStringValue(&widgets::raw(&warning.text));
            self.warning.setToolTip(Some(&widgets::raw(&warning.text)));
            self.retry.setEnabled(warning.retry);
            self.retry.setHidden(!warning.retry);
            if !warning_attached {
                self.stack.addArrangedSubview(&self.warning_row);
            }
        } else {
            if warning_attached {
                self.stack.removeArrangedSubview(&self.warning_row);
                self.warning_row.removeFromSuperview();
            }
            self.warning.setStringValue(&widgets::raw(""));
            self.warning.setToolTip(None);
        }

        // Only a changed public thumbnail is decoded. Nothing else is fetched,
        // played, preloaded or kept in memory behind a hidden popover.
        let art_changed = self.last.borrow().as_ref().is_none_or(|old| old.thumbnail != state.thumbnail);
        if art_changed {
            let image = state
                .thumbnail
                .as_ref()
                .filter(|thumb| Thumbnail::existing(thumb.path.clone()).as_ref() == Some(*thumb))
                .and_then(|thumb| {
                    let (image, _) = super::view::load_thumbnail(&thumb.path)?;
                    (Thumbnail::existing(thumb.path.clone()).as_ref() == Some(thumb)).then_some(image)
                });
            let artwork = image.or_else(|| widgets::symbol("photo.on.rectangle", 22.0));
            self.art.setImage(artwork.as_deref());
        }
        self.localize(state);
        popover.setContentSize(CGSize::new(WIDTH, self.stack.fittingSize().height + 2.0 * MARGIN));
        self.last.replace(Some(state.clone()));
    }

    fn selected_destination<'a>(&self, state: &'a State) -> Option<&'a Destination> {
        let selected = desired_destination(
            self.selected_target.borrow().as_ref(),
            state.active_target.as_ref(),
            &state.destinations,
        )?;
        state.destinations.get(selected)
    }

    fn refresh_destination(&self, owner: &Target, state: &State) {
        // Preserve only an explicit user choice. An automatic active
        // destination is not retained if its verified authority disappears.
        // Neither case silently substitutes another desktop or default.
        let selected = desired_destination(
            self.selected_target.borrow().as_ref(),
            state.active_target.as_ref(),
            &state.destinations,
        );
        self.target.removeAllItems();
        for target in &state.destinations {
            item(&self.target, &target.label, Some(&target.ticket), true);
        }
        if let Some(index) = selected.and_then(|index| isize::try_from(index).ok()) {
            self.target.selectItemAtIndex(index);
        } else {
            self.target.selectItem(None);
        }
        self.target.setEnabled(!state.destinations.is_empty());
        self.target.setToolTip(Some(&widgets::ns("Displays and desktops with a wallpaper of their own keep it.")));
        self.refresh_playlist(owner, state);
    }

    fn refresh_playlist(&self, owner: &Target, state: &State) {
        self.playlist.removeAllItems();
        let Some(target) = self.selected_destination(state) else {
            self.playlist.setEnabled(false);
            self.sync_shuffle(owner, None, None);
            return;
        };
        if target.binding == Binding::Sealed {
            item::<AssignChoice>(&self.playlist, &crate::i18n::tr("Private playlist (locked)"), None, false);
            self.playlist.selectItemAtIndex(0);
            self.playlist.setEnabled(false);
        } else {
            let choice = |playlist, revision| AssignChoice {
                ticket: target.ticket.clone(),
                previous: target.binding,
                playlist,
                revision,
            };
            let none = choice(None, None);
            let title = if target.inherits_playlist { "No local playlist (uses default)" } else { "No playlist" };
            item(&self.playlist, &crate::i18n::tr(title), Some(&none), !state.busy);
            self.playlist.selectItemAtIndex(0);
            for (index, list) in state.playlists.iter().enumerate() {
                let selected = target.binding == Binding::Visible(list.id);
                let option = choice(Some(list.id), Some(list.revision));
                item(&self.playlist, &list.title, Some(&option), !state.busy && (list.eligible || selected));
                if selected {
                    self.playlist.selectItemAtIndex(isize::try_from(index + 1).unwrap_or(0));
                }
            }
            self.playlist.setEnabled(!state.busy);
        }
        self.sync_shuffle(owner, Some(target), shuffle_choice(state, target).as_ref());
    }

    // Rebind the native control itself, not just its tag, on changes. A delayed
    // mouse-up from the old control can never act on the newly displayed item.
    fn sync_item_volume(&self, owner: &Target, state: &State) {
        let id = state.item_volume.as_ref().map(|item| item.id);
        let replace = self.item_volume.borrow().as_ref().is_none_or(|(bound, _)| *bound != id);
        if replace {
            if let Some((_, old)) = self.item_volume.take() {
                detach(&self.item_sound, &old);
            }
            let slider = volume_slider(owner.mtm(), owner, sel!(popoverItemVolume:));
            self.item_sound.insertArrangedSubview_atIndex(&slider, 1);
            self.item_volume.replace(Some((id, slider)));
        }
        if let Some((_, control)) = self.item_volume.borrow().as_ref() {
            control.setEnabled(!state.busy && id.is_some());
            control.setDoubleValue(state.item_volume.as_ref().map_or(0.0, |item| item.percent));
            control.setToolTip(Some(&widgets::ns(if id.is_some() {
                "Current Wallpaper Volume"
            } else {
                "No visible playable wallpaper with audio."
            })));
        }
        self.item_volume_label.setStringValue(&widgets::raw(
            &state.item_volume.as_ref().map_or_else(|| "—".to_string(), |item| format!("{:.0}%", item.percent)),
        ));
    }

    fn sync_shuffle(&self, owner: &Target, target: Option<&Destination>, choice: Option<&ShuffleChoice>) {
        let replace = self.shuffle.borrow().as_ref().is_none_or(|(bound, _)| bound.as_ref() != choice);
        if replace {
            if let Some((_, old)) = self.shuffle.take() {
                detach(&self.shuffle_row, &old);
            }
            let switch = NSSwitch::new(owner.mtm());
            unsafe {
                switch.setTarget(Some(owner));
                switch.setAction(Some(sel!(popoverShuffle:)));
            }
            self.shuffle_row.addArrangedSubview(&switch);
            self.shuffle.replace(Some((choice.cloned(), switch)));
        }
        let title =
            if matches!(choice, Some(ShuffleChoice::Legacy { .. })) { "Shuffle the Library" } else { "Shuffle" };
        self.shuffle_label.setStringValue(&widgets::ns(title));
        if let Some((_, control)) = self.shuffle.borrow().as_ref() {
            control.setState(if choice.is_some_and(shuffle_value) {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            control.setEnabled(choice.is_some());
            control.setToolTip(Some(&widgets::ns(if target.is_some_and(|target| target.inherits_playlist) {
                "The default playlist is used here. Choose Default Wallpaper to change its order."
            } else if target.is_some_and(|target| target.binding == Binding::Sealed) {
                "Unlock private folders to change this playlist."
            } else if choice.is_none() {
                "Shuffle is available for timer playlists only."
            } else {
                title
            })));
        }
    }

    fn sync_private(&self, owner: &Target, state: &State) {
        let expected = state.private_unlocked;
        let replace = self.private.borrow().as_ref().map(|(bound, _)| *bound) != expected;
        if replace {
            if let Some((_, old)) = self.private.take() {
                detach(&self.admin, &old);
            }
            if let Some(unlocked) = expected {
                let title = if unlocked { "Lock Private Folders" } else { "Unlock Private Folders…" };
                let button = widgets::compact(owner.mtm(), title, Some(sel!(popoverPrivateLock:)), Some(owner));
                self.admin.insertArrangedSubview_atIndex(&button, 0);
                self.private.replace(Some((unlocked, button)));
            }
        }
        if let Some((unlocked, button)) = self.private.borrow().as_ref() {
            button.setTitle(&widgets::ns(if *unlocked { "Lock Private Folders" } else { "Unlock Private Folders…" }));
            button.setEnabled(*unlocked || !state.busy);
        }
    }

    fn localize(&self, state: &State) {
        for (caption, title) in [
            (&self.default_caption, "Default Volume"),
            (&self.item_caption, "Current Wallpaper Volume"),
            (&self.target_caption, "Assign playlist to"),
            (&self.playlist_caption, "Playlist"),
        ] {
            caption.setStringValue(&widgets::ns(title));
            caption.setToolTip(Some(&widgets::ns(title)));
        }
        self.volume.setToolTip(Some(&widgets::ns("Default Volume")));
        for control in [&self.prev, &self.pause, &self.next, &self.random] {
            control.setToolTip(Some(&widgets::ns("For the current desktop of the primary display.")));
        }
        self.retry.setTitle(&widgets::ns("Retry Save"));
        self.prev.setTitle(&widgets::ns("Previous"));
        self.pause.setTitle(&widgets::ns(if state.paused { "Resume" } else { "Pause" }));
        self.next.setTitle(&widgets::ns("Next"));
        self.random.setTitle(&widgets::ns("Random"));
        self.mute.setTitle(&widgets::ns(if state.muted { "Unmute" } else { "Mute" }));
        self.library.setTitle(&widgets::ns("Open library"));
        self.settings.setTitle(&widgets::ns("Settings…"));
        self.menu.setTitle(&widgets::ns("Menu…"));
        self.updates.setTitle(&widgets::ns("Check for Updates…"));
    }

    fn clear(&self) {
        self.art.setImage(None);
        for label in [&self.title, &self.meta, &self.status] {
            label.setStringValue(&widgets::raw(""));
            label.setToolTip(None);
        }
        self.target.removeAllItems();
        self.playlist.removeAllItems();
        self.selected_target.take();
        if let Some((_, old)) = self.item_volume.take() {
            detach(&self.item_sound, &old);
        }
        if let Some((_, old)) = self.shuffle.take() {
            detach(&self.shuffle_row, &old);
        }
        if let Some((_, old)) = self.private.take() {
            detach(&self.admin, &old);
        }
        self.warning.setStringValue(&widgets::raw(""));
        self.warning.setToolTip(None);
        self.last.take();
    }
}

struct Ivars {
    anchor: Retained<NSStatusBarButton>,
    fallback: Retained<NSMenu>,
    popover: Retained<NSPopover>,
    content: RefCell<Option<Content>>,
    /// Tells of clicks in other apps. The popover only closes by itself while this app is the active one.
    outside: RefCell<Option<Retained<AnyObject>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSPopoverDelegate for Target {
        #[unsafe(method(popoverWillClose:))]
        fn will_close(&self, _notification: &NSNotification) {
            if let Some(content) = self.ivars().content.borrow().as_ref() {
                content.clear();
            }
            self.forget_clicks();
        }
    }

    impl Target {
        #[unsafe(method(statusPopoverClick:))]
        fn status_click(&self, _sender: &NSStatusBarButton) {
            let fallback = NSApplication::sharedApplication(self.mtm()).currentEvent().is_some_and(|event| {
                event.r#type() == NSEventType::RightMouseUp || event.modifierFlags().contains(NSEventModifierFlags::Control)
            });
            if fallback {
                self.native_menu();
            } else if self.ivars().popover.isShown() {
                self.ivars().popover.close();
            } else {
                self.open();
            }
        }

        #[unsafe(method(popoverAction:))]
        fn action(&self, button: &NSButton) {
            let Some(action) = popover_action(button.tag()) else { return };
            if !matches!(action, MenuAction::OpenLibrary | MenuAction::OpenSettings) && super::staging_denied() { return; }
            if matches!(action, MenuAction::OpenLibrary | MenuAction::OpenSettings) {
                self.ivars().popover.close();
            }
            post(Event::Menu(action));
        }

        #[unsafe(method(popoverVolume:))]
        fn volume(&self, slider: &NSSlider) {
            let value=slider.doubleValue();
            let prior=self.ivars().content.borrow().as_ref().and_then(|content|content.last.borrow().as_ref().map(|state|(state.volume_percent,state.busy)));
            if let Some((prior,busy))=prior{slider.setDoubleValue(prior);if !busy && let Some(patch)=volume_patch(value){crate::ui::patch(patch);}}
        }

        #[unsafe(method(popoverDestination:))]
        fn destination(&self, sender: &NSPopUpButton) {
            let Some(ticket)=represented::<ScopeTicket>(sender) else{return};
            if let Some(content)=self.ivars().content.borrow().as_ref() {
                let state=content.last.borrow().clone();
                if let Some(state)=state {
                    if let Some(choice)=state.destinations.iter().find(|choice|choice.ticket==ticket) {
                        content.selected_target.replace(Some(choice.ticket.clone()));
                        content.refresh_playlist(self,&state);
                    } else {
                        content.refresh_destination(self,&state);
                    }
                }
            }
        }
        #[unsafe(method(popoverPlaylist:))]
        fn playlist(&self,sender:&NSPopUpButton){
            if super::staging_denied() { return; }
            let Some(choice)=represented::<AssignChoice>(sender) else{return};
            if let Some(content)=self.ivars().content.borrow().as_ref() && let Some(state)=content.last.borrow().as_ref(){content.refresh_playlist(self,state);}
            crate::ui::submit(move|app|Some(app.popover_assign(&choice)));
        }
        #[unsafe(method(popoverShuffle:))]
        fn shuffle(&self,sender:&NSSwitch){
            let desired=sender.state()==NSControlStateValueOn;
            let choice=self.ivars().content.borrow().as_ref().and_then(|content|{
                let control=content.shuffle.borrow();let (choice,bound)=control.as_ref()?;
                if !std::ptr::eq(&raw const **bound,sender){return None;}
                choice.clone()
            });
            if let Some(choice)=choice{
                sender.setState(if shuffle_value(&choice){NSControlStateValueOn}else{NSControlStateValueOff});
                crate::ui::submit(move|app|Some(app.popover_shuffle(choice,desired)));
            }
        }
        #[unsafe(method(popoverItemVolume:))]
        fn item_volume(&self,sender:&NSSlider){
            let value=sender.doubleValue();
            let item=self.ivars().content.borrow().as_ref().and_then(|content|{
                let control=content.item_volume.borrow();let (id,bound)=control.as_ref()?;
                if !std::ptr::eq(&raw const **bound,sender){return None;}
                let state=content.last.borrow();let item=state.as_ref()?.item_volume.as_ref()?;
                (*id==Some(item.id)).then(||item.clone())
            });
            if let Some(item)=item{sender.setDoubleValue(item.percent);crate::ui::submit(move|app|Some(app.popover_item_volume(item.id,value)));}
        }
        #[unsafe(method(popoverPrivateLock:))]
        fn private_lock(&self,sender:&NSButton){
            if super::staging_denied() { return; }
            let expected=self.ivars().content.borrow().as_ref().and_then(|content|{
                let bound=content.private.borrow();let (expected,control)=bound.as_ref()?;
                std::ptr::eq(&raw const **control,sender).then_some(*expected)
            });
            if let Some(expected)=expected{
                self.ivars().popover.close();crate::ui::submit(move|app|Some(app.popover_private_lock(expected)));
            }
        }

        #[unsafe(method(popoverRetrySave:))]
        fn retry_save(&self,_sender:&NSButton){
            crate::ui::submit(|app|Some(app.dispatch(&Request::PersistenceRetry)));
        }

        #[unsafe(method(popoverMenu:))]
        fn menu(&self, _sender: &NSButton) {
            self.native_menu();
        }

        #[unsafe(method(popoverCheckUpdates:))]
        fn updates(&self, _sender: &NSButton) {
            self.ivars().popover.close();
            crate::ui::updates::check(self.mtm());
        }
    }
);

impl Target {
    fn open(&self) {
        let ivars = self.ivars();
        if ivars.anchor.window().is_none() {
            return;
        }
        let Some(state) = crate::app::with(|app| app.status_popover_state(true)) else {
            self.native_menu();
            return;
        };
        if ivars.content.borrow().is_none() {
            ivars.content.replace(Some(Content::new(self.mtm(), &ivars.popover, self)));
        }
        if let Some(content) = ivars.content.borrow().as_ref() {
            content.update(self, &ivars.popover, &state);
        }
        ivars.popover.showRelativeToRect_ofView_preferredEdge(ivars.anchor.bounds(), &ivars.anchor, NSRectEdge::MinY);
        if ivars.popover.isShown() {
            self.watch_clicks();
            // Otherwise Escape goes to the app that is in front.
            if let Some(window) =
                ivars.popover.contentViewController().and_then(|controller| controller.view().window())
            {
                window.makeKeyWindow();
            }
        } else {
            if let Some(content) = ivars.content.borrow().as_ref() {
                content.clear();
            }
            self.native_menu();
        }
    }

    fn watch_clicks(&self) {
        self.forget_clicks();
        let ivars = self.ivars();
        let (popover, anchor) = (ivars.popover.clone(), ivars.anchor.clone());
        let clicked = RcBlock::new(move |_: NonNull<NSEvent>| {
            // A click on the status item closes it anyway.
            let place = NSEvent::mouseLocation();
            if !anchor.window().is_some_and(|window| NSPointInRect(place, window.frame())) {
                popover.close();
            }
        });
        let buttons = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        ivars.outside.replace(NSEvent::addGlobalMonitorForEventsMatchingMask_handler(buttons, &clicked));
    }

    fn forget_clicks(&self) {
        if let Some(monitor) = self.ivars().outside.take() {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }

    fn native_menu(&self) {
        let ivars = self.ivars();
        if ivars.popover.isShown() {
            ivars.popover.close();
        }
        if ivars.anchor.window().is_some() {
            let _ = ivars.fallback.popUpMenuPositioningItem_atLocation_inView(None, CGPoint::ZERO, Some(&ivars.anchor));
        }
    }
}

pub(crate) struct Popover {
    target: Retained<Target>,
}

impl Popover {
    pub(crate) fn attach(mtm: MainThreadMarker, anchor: Retained<NSStatusBarButton>, fallback: &NSMenu) -> Self {
        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        let target = Target::alloc(mtm).set_ivars(Ivars {
            anchor,
            fallback: Retained::from(fallback),
            popover,
            content: RefCell::new(None),
            outside: RefCell::new(None),
        });
        let target: Retained<Target> = unsafe { msg_send![super(target), init] };
        let ivars = target.ivars();
        ivars.popover.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        unsafe {
            ivars.anchor.setTarget(Some(&*target));
            ivars.anchor.setAction(Some(sel!(statusPopoverClick:)));
        }
        let _ = ivars.anchor.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        ivars.anchor.setToolTip(Some(&widgets::ns("LiveWall")));
        Self { target }
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.target.ivars().popover.isShown()
    }

    pub(crate) fn update(&self, state: &State) {
        let relocked = self.target.ivars().content.borrow().as_ref().is_some_and(|content| {
            content
                .last
                .borrow()
                .as_ref()
                .is_some_and(|old| old.private_unlocked == Some(true) && state.private_unlocked != Some(true))
        });
        if relocked {
            self.close();
            return;
        }
        if self.is_visible()
            && let Some(content) = self.target.ivars().content.borrow().as_ref()
        {
            content.update(&self.target, &self.target.ivars().popover, state);
        }
    }

    pub(crate) fn close(&self) {
        let ivars = self.target.ivars();
        if ivars.popover.isShown() {
            ivars.popover.close();
        }
        if let Some(content) = ivars.content.borrow().as_ref() {
            content.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_popover_keeps_only_generic_warning_without_private_metadata_or_actions() {
        let state = State::recovery("Recovery required".into(), "Recovery warning".into());
        assert_eq!(state.title.as_deref(), Some("Recovery required"));
        assert!(state.status.is_none() && state.playlist.is_none());
        assert!(state.thumbnail.is_none() && state.item_volume.is_none() && state.private_unlocked.is_none());
        assert!(state.destinations.is_empty() && state.playlists.is_empty() && state.destination.is_empty());
        assert!(state.active_target.is_none());
        assert!(state.busy && !state.transport && !state.pause_allowed && !state.legacy_shuffle);
        assert_eq!(state.saving, Some(SaveWarning { text: "Recovery warning".into(), retry: false }));
    }

    #[test]
    fn automatic_active_destination_never_becomes_an_implicit_default_when_authority_is_lost() {
        use crate::ui::PrimaryScopeTicket;
        let specific = ApplyTarget::Space { space: "specific-space".into() };
        let authority = |display: u64, observation: u64| PrimaryScopeTicket {
            display: format!("00000000-0000-4000-8000-{display:012x}"),
            observation: serde_json::from_value(serde_json::json!(observation)).unwrap(),
        };
        let destinations = |spaces: &[String], primary: Option<&PrimaryScopeTicket>| {
            [ApplyTarget::Default, specific.clone()]
                .into_iter()
                .filter_map(|target| {
                    let ticket = ScopeTicket::capture_target_bound(&target, spaces, primary)?;
                    Some(Destination {
                        target,
                        ticket,
                        label: String::new(),
                        binding: Binding::Unbound,
                        inherits_playlist: false,
                    })
                })
                .collect::<Vec<_>>()
        };
        let spaces = vec!["specific-space".into()];
        let current = destinations(&spaces, Some(&authority(1, 1)));
        let explicit = Some(&current[1].ticket);
        let default = Some(&current[0].ticket);
        assert_eq!(desired_destination(None, Some(&specific), &current), Some(1));
        assert!(desired_destination(None, None, &current).is_none());
        assert_eq!(desired_destination(None, Some(&ApplyTarget::Default), &current), Some(0));
        assert_eq!(desired_destination(explicit, Some(&ApplyTarget::Default), &current), Some(1));
        for changed in [authority(1, 2), authority(2, 1), authority(1, 3)] {
            let next = destinations(&spaces, Some(&changed));
            assert!(desired_destination(explicit, Some(&specific), &next).is_none());
            assert!(desired_destination(explicit, Some(&ApplyTarget::Default), &next).is_none());
            assert_eq!(desired_destination(default, None, &next), Some(0));
        }
        // An explicitly selected logical Default remains selectable even
        // after topology and qualified current authority are both lost.
        let unknown = destinations(&[], None);
        assert!(desired_destination(explicit, None, &unknown).is_none());
        assert!(desired_destination(None, None, &unknown).is_none());
        assert_eq!(desired_destination(default, None, &unknown), Some(0));
    }

    #[test]
    fn private_art_does_not_read_or_retain_thumbnail_even_when_a_file_exists() {
        assert!(public_art(true, || panic!("private art must not be loaded")).is_none());
        assert!(public_art(false, || None).is_none());
        assert_eq!(visible_playlist_name(false, true, "Private list"), None);
        assert_eq!(visible_playlist_name(true, true, "Unlocked list"), Some("Unlocked list".to_string()));
        assert_eq!(visible_playlist_name(false, false, "Public list"), Some("Public list".to_string()));
    }

    #[test]
    fn shuffle_choices_follow_exact_visible_target_and_timer_revision() {
        let id = PlaylistId::from_u128(17);
        let raw_target = ApplyTarget::Space { space: "qa-space".into() };
        let ticket = ScopeTicket::capture_target(&raw_target, &["qa-space".into(), "other-space".into()]).unwrap();
        let mut target = Destination {
            target: raw_target,
            ticket,
            label: "QA".into(),
            binding: Binding::Visible(id),
            inherits_playlist: false,
        };
        let mut state = State {
            title: None,
            status: None,
            destination: "QA".into(),
            playlist: None,
            paused: false,
            muted: false,
            volume_percent: 100.0,
            item_volume: None,
            active_target: Some(target.target.clone()),
            destinations: vec![target.clone()],
            playlists: vec![PlaylistChoice {
                id,
                title: "QA list".into(),
                revision: 8,
                eligible: true,
                timer: true,
                shuffle: true,
            }],
            legacy_shuffle: false,
            private_unlocked: None,
            busy: false,
            saving: None,
            transport: false,
            pause_allowed: false,
            thumbnail: None,
        };
        assert_eq!(
            shuffle_choice(&state, &target),
            Some(ShuffleChoice::Timer { ticket: target.ticket.clone(), id, revision: 8, previous: true })
        );
        state.playlists[0].timer = false;
        assert!(shuffle_choice(&state, &target).is_none());
        target.binding = Binding::Sealed;
        assert!(shuffle_choice(&state, &target).is_none());
        target.binding = Binding::Unbound;
        target.inherits_playlist = true;
        assert!(shuffle_choice(&state, &target).is_none());
        target.inherits_playlist = false;
        assert_eq!(
            shuffle_choice(&state, &target),
            Some(ShuffleChoice::Legacy { ticket: target.ticket.clone(), previous: false })
        );
        state.busy = true;
        assert!(shuffle_choice(&state, &target).is_none());
    }

    #[test]
    fn playlist_selection_uses_stable_target_and_revision_and_sealed_has_no_identifier() {
        let id = PlaylistId::from_u128(42);
        let spaces = vec!["specific-space".into(), "other-space".into()];
        let target = ApplyTarget::Space { space: "specific-space".into() };
        let choice = AssignChoice {
            ticket: ScopeTicket::capture_target(&target, &spaces).unwrap(),
            previous: Binding::Unbound,
            playlist: Some(id),
            revision: Some(9),
        };
        let restored = serde_json::from_str::<AssignChoice>(&serde_json::to_string(&choice).unwrap()).unwrap();
        assert_eq!(restored, choice);
        assert_eq!(restored.ticket.destination(&spaces), Some((target, false)));
        assert!(restored.ticket.destination(&[spaces[1].clone(), spaces[0].clone()]).is_none());
        assert_eq!(serde_json::to_value(Binding::Sealed).unwrap(), serde_json::json!("Sealed"));
    }

    #[test]
    fn popover_tickets_never_admit_duplicate_or_fallback_space() {
        for (key, spaces) in [("*", vec!["*"]), ("duplicate", vec!["duplicate", "duplicate"])] {
            let spaces: Vec<String> = spaces.into_iter().map(str::to_string).collect();
            let target = ApplyTarget::Space { space: key.into() };
            assert!(ScopeTicket::capture_target(&target, &spaces).is_none());
            let default = ScopeTicket::capture_target(&ApplyTarget::Default, &spaces).unwrap();
            assert!(default.destination(&spaces).is_some());
        }
    }

    #[test]
    fn compact_actions_only_dispatch_existing_transport_and_navigation_commands() {
        for action in [
            MenuAction::TogglePause,
            MenuAction::Next,
            MenuAction::Previous,
            MenuAction::Random,
            MenuAction::ToggleMute,
            MenuAction::OpenLibrary,
            MenuAction::OpenSettings,
        ] {
            assert_eq!(popover_action(action as isize), Some(action));
        }
        for tag in [0, -1, 9, MenuAction::Quit as isize, MenuAction::ToggleLaunchAtLogin as isize] {
            assert_eq!(popover_action(tag), None);
        }
        assert!(volume_patch(f64::NAN).is_none());
        assert_eq!(volume_patch(37.5), Some(json!({"volume":0.375})));
        assert_eq!(volume_patch(-1.0), Some(json!({"volume":0.0})));
        assert_eq!(volume_patch(150.0), Some(json!({"volume":1.0})));
    }
}
