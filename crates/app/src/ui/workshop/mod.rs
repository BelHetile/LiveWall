mod bridge;
mod details;
mod format;
mod grid;
mod header;
mod menus;
mod popover;
mod preview;
mod sidebar;
mod signin;
pub mod state;
mod window;

pub(crate) use bridge::{
    Command, DownloadChange, Event, Failure, JobSnapshot, LibraryEntry, Secret, SignInEvent,
    UpdateInfo,
};

use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write as _;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibility, NSButton, NSCellImagePosition, NSMenu, NSPopUpButton, NSSearchField,
    NSSegmentedControl,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

use workshop::{Change, Standing};

use crate::ui::workshop::grid::CardModel;
use crate::ui::workshop::popover::Popover;
use crate::ui::workshop::signin::SignInSheet;
use crate::ui::workshop::state::{
    Account, Badge, Phase, Primary, SORTS, SPANS, SignInMethod, State, VIEWS,
};
use crate::ui::workshop::window::Workshop;
use crate::ui::{controls, dialogs, ns, open_url};

const PREFETCH: usize = 12;

type PreviewResult = (String, Result<Vec<u8>, Failure>);

thread_local! {
    static WORKSHOP: RefCell<Option<Workshop>> = const { RefCell::new(None) };
    static INBOX: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static PREVIEWS: RefCell<Vec<PreviewResult>> = const { RefCell::new(Vec::new()) };
    static TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
    static FLUSH_SCHEDULED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn target(mtm: MainThreadMarker) -> Retained<Target> {
    return TARGET.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(existing) = slot.as_ref() {
            return existing.clone();
        }
        let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
        *slot = Some(target.clone());
        return target;
    });
}

fn with_workshop(body: impl FnOnce(&mut Workshop)) {
    WORKSHOP.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut()
            && let Some(workshop) = slot.as_mut()
        {
            body(workshop);
        }
    });
}

fn dispatch(commands: impl IntoIterator<Item = Command>) {
    for command in commands {
        crate::app::post(crate::app::Event::Workshop(command));
    }
}

fn act(body: impl FnOnce(&mut Workshop) -> Vec<Command>) {
    with_workshop(|workshop| {
        let commands = body(workshop);
        dispatch(commands);
        workshop.render();
    });
}

fn main_async(body: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(body);
}

fn schedule_flush() {
    if FLUSH_SCHEDULED.with(|flag| flag.replace(true)) {
        return;
    }
    main_async(|| {
        FLUSH_SCHEDULED.with(|flag| flag.set(false));
        flush();
    });
}

fn flush() {
    let events: Vec<Event> = INBOX.with(|inbox| inbox.borrow_mut().drain(..).collect());
    let previews: Vec<(String, Result<Vec<u8>, Failure>)> =
        PREVIEWS.with(|inbox| inbox.borrow_mut().drain(..).collect());
    if events.is_empty() && previews.is_empty() {
        return;
    }
    with_workshop(|workshop| {
        let mut touched = false;
        for event in events {
            let commands = workshop.state.apply(event);
            dispatch(commands);
            touched = true;
        }
        for (url, result) in previews {
            if workshop.preview.on_result(&url, result) {
                touched = true;
            }
        }
        if touched {
            workshop.render();
        }
    });
}

pub fn on_event(event: Event) {
    INBOX.with(|inbox| inbox.borrow_mut().push(event));
    schedule_flush();
}

pub fn on_preview(url: &str, result: Result<Vec<u8>, Failure>) {
    PREVIEWS.with(|inbox| inbox.borrow_mut().push((url.to_string(), result)));
    schedule_flush();
}

pub fn sync_library(entries: Vec<LibraryEntry>) {
    INBOX.with(|inbox| inbox.borrow_mut().push(Event::Library(entries)));
    schedule_flush();
}

pub fn is_open() -> bool {
    return WORKSHOP.with(|slot| slot.try_borrow().is_ok_and(|slot| slot.is_some()));
}

pub fn notice(message: String) {
    main_async(move || dialogs::notice(&message));
}

pub fn open() {
    main_async(open_now);
}

fn open_now() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let existing = WORKSHOP.with(|slot| slot.try_borrow().ok().is_some_and(|s| s.is_some()));
    if existing {
        with_workshop(|workshop| workshop.present());
        return;
    }
    crate::ui::show_in_dock(mtm, true);
    let mut workshop = Workshop::create(mtm);
    workshop.window.setToolbar(Some(&workshop.toolbar.bar));
    let library = crate::app::with(|app| app.workshop_library()).unwrap_or_default();
    workshop.state.apply(Event::Library(library));
    let commands = workshop.state.open();
    dispatch(commands);
    let (jobs, assets) = crate::app::with(|app| app.workshop_snapshot()).unwrap_or_default();
    let commands = workshop.state.restore_jobs(jobs, assets);
    dispatch(commands);
    workshop.render();
    workshop.present();
    WORKSHOP.with(|slot| *slot.borrow_mut() = Some(workshop));
}

pub fn window_closed() {
    let removed = WORKSHOP.with(|slot| slot.borrow_mut().take());
    if let Some(mut workshop) = removed {
        workshop.preview.stop();
        let pending = workshop.preview.pending_urls();
        if !pending.is_empty() {
            crate::app::with(|app| {
                for url in &pending {
                    app.workshop_cancel_preview(url);
                }
            });
        }
        let commands = workshop.state.close_signin();
        dispatch(commands);
        dispatch([Command::CancelBrowsing]);
    }
}

pub fn visibility_changed() {
    with_workshop(Workshop::render);
}

pub fn window_resized() {
    with_workshop(Workshop::render);
}

pub fn scroll_moved() {
    with_workshop(|workshop| {
        let visible = workshop.grid.visible_indices();
        let changed = visible != workshop.last_visible;
        let commands = if workshop.grid.near_bottom() {
            workshop.state.load_more()
        } else {
            Vec::new()
        };
        let loaded = !commands.is_empty();
        if loaded {
            dispatch(commands);
        }
        workshop.grid.sync_footer();
        workshop.grid.sync_hover();
        if changed || loaded {
            workshop.render();
        }
    });
}

pub fn popover_closed() {
    with_workshop(|workshop| {
        if workshop
            .popover
            .as_ref()
            .is_some_and(|popover| !popover.is_shown())
        {
            workshop.popover = None;
            workshop.popover_sig.clear();
        }
    });
}

pub fn signin_dismissed() {
    with_workshop(|workshop| {
        let commands = workshop.state.close_signin();
        if !commands.is_empty() {
            dispatch(commands);
        }
        workshop.render();
    });
}

pub fn escape() {
    with_workshop(|workshop| {
        if workshop.popover.take().is_some() {
            workshop.popover_sig.clear();
        }
        if workshop.state.selected.is_some() {
            workshop.state.close_details();
            workshop.render();
        }
    });
}

pub fn gif_tick() {
    with_workshop(|workshop| {
        if workshop.preview.advance().is_none() {
            return;
        }
        let Some(info) = workshop.state.selected_info() else {
            return;
        };
        let image = workshop.preview.detail(&info.preview);
        workshop.details.show_preview_image(image.as_deref());
    });
}

pub fn search_cancelled() {
    act(|workshop| {
        workshop
            .toolbar
            .search
            .searchField()
            .setStringValue(&ns(""));
        return workshop.state.set_query(String::new());
    });
}

pub fn card_clicked(index: Option<usize>) {
    act(|workshop| {
        let Some(id) = index.and_then(|index| workshop.grid.id_at(index)) else {
            return Vec::new();
        };
        if workshop.inspector.isCollapsed() {
            workshop.inspector.setCollapsed(false);
        }
        return workshop.state.select(id);
    });
}

pub fn card_menu(index: usize) -> Option<Retained<NSMenu>> {
    card_clicked(Some(index));
    return selected_menu(true);
}

fn selected_menu(with_primary: bool) -> Option<Retained<NSMenu>> {
    let mtm = MainThreadMarker::new()?;
    return WORKSHOP.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let workshop = slot.as_ref()?;
        let id = workshop.state.selected?;
        return Some(menus::wallpaper(mtm, &workshop.state, id, with_primary));
    });
}

fn close_popover(workshop: &mut Workshop) {
    if let Some(popover) = workshop.popover.take() {
        popover.close();
    }
    workshop.popover_sig.clear();
}

fn selected_id(workshop: &Workshop) -> Option<u64> {
    return workshop.state.selected;
}

fn change_selected(change: impl FnOnce(Standing) -> Change) {
    act(|workshop| {
        let Some(id) = selected_id(workshop) else {
            return Vec::new();
        };
        let change = change(workshop.state.standing(id));
        return workshop.state.change(id, change);
    });
}

pub(super) fn button(
    title: &NSString,
    target: Option<&AnyObject>,
    action: Option<Sel>,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    return unsafe { NSButton::buttonWithTitle_target_action(title, target, action, mtm) };
}

fn copy_text(text: &str) {
    let pasteboard = objc2_app_kit::NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let kind = unsafe { objc2_app_kit::NSPasteboardTypeString };
    pasteboard.setString_forType(&ns(text), kind);
}

fn reveal_item(item: crate::model::ItemId) {
    if crate::ui::reveal_id(item) {
        crate::ui::reopen();
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    pub(super) struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(searchChanged:))]
        fn search_changed(&self, sender: &NSSearchField) {
            let text = sender.stringValue().to_string();
            act(|workshop| {
                return workshop.state.set_query(text);
            });
        }

        #[unsafe(method(downloadsPressed:))]
        fn downloads_pressed(&self, _sender: &NSButton) {
            with_workshop(|workshop| {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                close_popover(workshop);
                workshop.popover = Some(Popover::new(mtm));
                workshop.render();
                if let Some(popover) = &workshop.popover {
                    popover.present(&workshop.toolbar.downloads);
                }
            });
        }

        #[unsafe(method(accountPressed:))]
        fn account_pressed(&self, sender: &NSButton) {
            let mut name = None;
            with_workshop(|workshop| {
                if workshop.state.account == Account::SignedIn {
                    name = Some(workshop.state.account_name.clone());
                } else {
                    let commands = workshop.state.open_signin();
                    dispatch(commands);
                    workshop.render();
                }
            });
            if let Some(name) = name {
                menus::drop_down(&menus::account(self.mtm(), &name), sender);
            }
        }

        #[unsafe(method(sectionToggled:))]
        fn section_toggled(&self, sender: &NSButton) {
            let tag = sender.tag();
            with_workshop(|workshop| workshop.sidebar.toggle_section(tag));
        }

        #[unsafe(method(filterToggled:))]
        fn filter_toggled(&self, sender: &NSButton) {
            let Some((facet, value)) = sidebar::choice(sender.tag()) else {
                return;
            };
            act(|workshop| {
                return workshop.state.toggle_chip(facet, value);
            });
        }

        #[unsafe(method(facetReset:))]
        fn facet_reset(&self, sender: &NSButton) {
            let Some(facet) = sidebar::facet(sender.tag()) else {
                return;
            };
            act(|workshop| {
                return workshop.state.reset_facet(facet);
            });
        }

        #[unsafe(method(clearPressed:))]
        fn clear_pressed(&self, _sender: &NSButton) {
            act(|workshop| {
                workshop.toolbar.search.searchField().setStringValue(&ns(""));
                return workshop.state.clear_all();
            });
        }

        #[unsafe(method(gridAction:))]
        fn grid_action(&self, _sender: &NSButton) {
            with_workshop(|workshop| {
                let commands = if matches!(workshop.state.results.phase, Phase::Failed(_)) {
                    workshop.state.open()
                } else {
                    workshop.toolbar.search.searchField().setStringValue(&ns(""));
                    workshop.state.clear_all()
                };
                dispatch(commands);
                workshop.render();
            });
        }

        #[unsafe(method(moreRetry:))]
        fn more_retry(&self, _sender: &NSButton) {
            act(|workshop| {
                return workshop.state.retry_more();
            });
        }

        #[unsafe(method(cardDownload:))]
        fn card_download(&self, sender: &NSButton) {
            let id = u64::try_from(sender.tag()).unwrap_or(0);
            act(|workshop| {
                return match workshop.state.badge(id) {
                    Badge::Download | Badge::Update => workshop.state.retry_download(id),
                    _ => Vec::new(),
                };
            });
        }

        #[unsafe(method(detailsAuthor:))]
        fn details_author(&self, _sender: Option<&AnyObject>) {
            act(|workshop| {
                let Some(info) = workshop.state.selected_info() else {
                    return Vec::new();
                };
                workshop
                    .toolbar
                    .search
                    .searchField()
                    .setStringValue(&ns(&info.author));
                return workshop.state.apply_author(&info.author);
            });
        }

        #[unsafe(method(detailsPrimary:))]
        fn details_primary(&self, _sender: Option<&AnyObject>) {
            act(|workshop| {
                let Some(id) = selected_id(workshop) else {
                    return Vec::new();
                };
                return match workshop.state.primary(id) {
                    Primary::Download | Primary::Update => workshop.state.retry_download(id),
                    Primary::Downloading(_) => State::cancel_download(id),
                    Primary::SetWallpaper(item) => State::set_wallpaper(item),
                };
            });
        }

        #[unsafe(method(detailsFavorite:))]
        fn details_favorite(&self, _sender: Option<&AnyObject>) {
            change_selected(|standing| Change::Favorite(!standing.favorite));
        }

        #[unsafe(method(detailsSubscribe:))]
        fn details_subscribe(&self, _sender: Option<&AnyObject>) {
            change_selected(|standing| Change::Subscribe(!standing.subscribed));
        }

        #[unsafe(method(detailsMore:))]
        fn details_more(&self, sender: &NSButton) {
            if let Some(menu) = selected_menu(false) {
                menus::drop_down(&menu, sender);
            }
        }

        #[unsafe(method(detailsRetry:))]
        fn details_retry(&self, _sender: &NSButton) {
            act(|workshop| {
                let Some(id) = selected_id(workshop) else {
                    return Vec::new();
                };
                return workshop.state.retry_details(id);
            });
        }

        #[unsafe(method(detailsTag:))]
        fn details_tag(&self, sender: &NSButton) {
            let tag = sender.tag();
            act(|workshop| {
                let Some(info) = workshop.state.selected_info() else {
                    return Vec::new();
                };
                let Some(value) = usize::try_from(tag).ok().and_then(|index| info.tags.get(index)) else {
                    return Vec::new();
                };
                return workshop.state.apply_tag(value);
            });
        }

        #[unsafe(method(detailsComments:))]
        fn details_comments(&self, _sender: &NSButton) {
            act(|workshop| {
                let Some(id) = selected_id(workshop) else {
                    return Vec::new();
                };
                return workshop.state.toggle_comments(id);
            });
        }

        #[unsafe(method(commentsRetry:))]
        fn comments_retry(&self, _sender: &NSButton) {
            act(|workshop| {
                let Some(id) = selected_id(workshop) else {
                    return Vec::new();
                };
                return workshop.state.retry_comments(id);
            });
        }

        #[unsafe(method(commentsMore:))]
        fn comments_more(&self, _sender: &NSButton) {
            act(|workshop| {
                let Some(id) = selected_id(workshop) else {
                    return Vec::new();
                };
                return workshop.state.load_more_comments(id);
            });
        }

        #[unsafe(method(viewPicked:))]
        fn view_picked(&self, sender: &NSPopUpButton) {
            let tag = sender.selectedTag();
            act(|workshop| {
                let Some(view) = usize::try_from(tag).ok().and_then(|index| VIEWS.get(index)).copied() else {
                    return Vec::new();
                };
                return workshop.state.set_view(view);
            });
        }

        #[unsafe(method(sortPicked:))]
        fn sort_picked(&self, sender: &NSPopUpButton) {
            let tag = sender.selectedTag();
            act(|workshop| {
                let Some(sort) = usize::try_from(tag).ok().and_then(|index| SORTS.get(index)).copied() else {
                    return Vec::new();
                };
                return workshop.state.set_sort(sort);
            });
        }

        #[unsafe(method(spanPicked:))]
        fn span_picked(&self, sender: &NSPopUpButton) {
            let tag = sender.selectedTag();
            act(|workshop| {
                let Some(span) = usize::try_from(tag).ok().and_then(|index| SPANS.get(index)).copied() else {
                    return Vec::new();
                };
                return workshop.state.set_span(span);
            });
        }

        #[unsafe(method(downloadShow:))]
        fn download_show(&self, sender: &NSButton) {
            let id = u64::try_from(sender.tag()).unwrap_or(0);
            let item = WORKSHOP.with(|slot| {
                let slot = slot.borrow();
                let workshop = slot.as_ref()?;
                return workshop.state.entry(id).map(|entry| entry.item);
            });
            with_workshop(close_popover);
            if let Some(item) = item {
                reveal_item(item);
            }
        }

        #[unsafe(method(downloadRetry:))]
        fn download_retry(&self, sender: &NSButton) {
            let id = u64::try_from(sender.tag()).unwrap_or(0);
            act(|workshop| {
                return workshop.state.retry_download(id);
            });
        }

        #[unsafe(method(downloadCancel:))]
        fn download_cancel(&self, sender: &NSButton) {
            let id = u64::try_from(sender.tag()).unwrap_or(0);
            act(|_| State::cancel_download(id));
        }

        #[unsafe(method(assetsCancel:))]
        fn assets_cancel(&self, _sender: &NSButton) {
            act(|_| State::cancel_assets());
        }

        #[unsafe(method(assetsRetry:))]
        fn assets_retry(&self, _sender: &NSButton) {
            act(|workshop| {
                return workshop.state.retry_assets();
            });
        }

        #[unsafe(method(checkUpdates:))]
        fn check_updates(&self, _sender: &NSButton) {
            act(|workshop| {
                return workshop.state.check_updates();
            });
        }

        #[unsafe(method(accountProfile:))]
        fn account_profile(&self, _sender: Option<&AnyObject>) {
            open_url("https://steamcommunity.com/my/profile");
        }

        #[unsafe(method(signOut:))]
        fn sign_out(&self, _sender: Option<&AnyObject>) {
            act(|workshop| {
                return workshop.state.sign_out();
            });
        }

        #[unsafe(method(rateUp:))]
        fn rate_up(&self, _sender: Option<&AnyObject>) {
            change_selected(|_| Change::Vote(true));
        }

        #[unsafe(method(rateDown:))]
        fn rate_down(&self, _sender: Option<&AnyObject>) {
            change_selected(|_| Change::Vote(false));
        }

        #[unsafe(method(openSteam:))]
        fn open_steam(&self, _sender: Option<&AnyObject>) {
            let id = WORKSHOP.with(|slot| slot.borrow().as_ref().and_then(|workshop| workshop.state.selected));
            if let Some(id) = id {
                open_url(&format!(
                    "https://steamcommunity.com/sharedfiles/filedetails/?id={id}"
                ));
            }
        }

        #[unsafe(method(copyLink:))]
        fn copy_link(&self, _sender: Option<&AnyObject>) {
            let id = WORKSHOP.with(|slot| slot.borrow().as_ref().and_then(|workshop| workshop.state.selected));
            if let Some(id) = id {
                copy_text(&format!(
                    "https://steamcommunity.com/sharedfiles/filedetails/?id={id}"
                ));
            }
        }

        #[unsafe(method(signInMethod:))]
        fn sign_in_method(&self, sender: &NSSegmentedControl) {
            let index = sender.selectedSegment();
            with_workshop(|workshop| {
                let commands = if index == 0 {
                    workshop.state.qr_again()
                } else {
                    workshop.state.switch_method(SignInMethod::Password);
                    Vec::new()
                };
                dispatch(commands);
                workshop.render();
            });
        }

        #[unsafe(method(signInQrAgain:))]
        fn sign_in_qr_again(&self, _sender: &NSButton) {
            act(|workshop| {
                return workshop.state.qr_again();
            });
        }

        #[unsafe(method(signInSubmitPassword:))]
        fn sign_in_submit_password(&self, _sender: &AnyObject) {
            with_workshop(|workshop| {
                let Some(sheet) = workshop.signin.as_ref() else {
                    return;
                };
                let (account, password) = sheet.credentials();
                let commands = workshop.state.submit_password(&account, &password);
                dispatch(commands);
                if let Some(sheet) = workshop.signin.as_ref() {
                    sheet.clear_password();
                }
                workshop.render();
            });
        }

        #[unsafe(method(signInSubmitGuard:))]
        fn sign_in_submit_guard(&self, _sender: &AnyObject) {
            with_workshop(|workshop| {
                let Some(sheet) = workshop.signin.as_ref() else {
                    return;
                };
                let code = sheet.guard_code();
                let commands = workshop.state.submit_guard(&code);
                dispatch(commands);
                if let Some(sheet) = workshop.signin.as_ref() {
                    sheet.clear_guard();
                }
                workshop.render();
            });
        }

        #[unsafe(method(signInClose:))]
        fn sign_in_close(&self, _sender: &NSButton) {
            act(|workshop| {
                return workshop.state.close_signin();
            });
        }
    }
);

impl Workshop {
    pub(super) fn present(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        crate::ui::show_in_dock(mtm, true);
        if self.window.isMiniaturized() {
            self.window.deminiaturize(None);
        }
        if crate::dev::isolated() {
            self.window.orderFrontRegardless();
        } else {
            self.window.makeKeyAndOrderFront(None);
            objc2_app_kit::NSApplication::sharedApplication(mtm).activate();
        }
    }

    pub(super) fn render(&mut self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        self.sidebar.show(&self.state.filters);
        self.header.show(&self.state);
        self.render_toolbar();

        let state = &self.state;
        let mut cards: Vec<CardModel> = Vec::with_capacity(state.results.items.len());
        for item in &state.results.items {
            let info = state.info(item.id);
            let badge = state.badge(item.id);
            let (text, keep, accent, green, clickable) = match badge {
                Badge::Download => (crate::i18n::tr("Download"), false, false, false, true),
                Badge::Update => (crate::i18n::tr("Update"), true, true, false, true),
                Badge::InLibrary => (crate::i18n::tr("In Library"), true, false, true, false),
                Badge::Progress(percent) => (format!("{percent}%"), true, false, false, false),
            };
            let meta = info.as_ref().map_or_else(String::new, |info| {
                format::meta(info.kind, info.subscriptions)
            });
            cards.push(CardModel {
                id: item.id,
                title: info
                    .as_ref()
                    .map_or_else(|| item.title.clone(), |info| info.title.clone()),
                meta,
                preview: info.map(|info| info.preview).unwrap_or_default(),
                badge: text,
                keep,
                accent,
                green,
                clickable,
                selected: state.selected == Some(item.id),
            });
        }
        let mut needed: HashSet<String> = HashSet::new();
        let selected_info = state.selected_info();
        if let Some(info) = &selected_info
            && !info.preview.is_empty()
        {
            needed.insert(info.preview.clone());
        }
        let narrow = state.filters.any_changed() || !state.filters.text.is_empty();
        self.grid.reload(cards, &state.results.phase, narrow);
        let visible = self.grid.visible_indices();
        let first = visible.iter().min().copied().unwrap_or(0);
        let last = visible.iter().max().copied().unwrap_or(0);
        for index in first..=last + PREFETCH {
            let url = self.grid.preview_url_at(index).unwrap_or_default();
            if !url.is_empty() {
                self.preview.card(&url);
                needed.insert(url);
            }
        }
        self.grid.fill_visible();
        self.last_visible = visible;

        let mut popover_images = String::new();
        if self.popover.as_ref().is_some() {
            for row in self.state.popover_rows() {
                if row.preview.is_empty() {
                    continue;
                }
                let loaded = self.preview.card(&row.preview).is_some();
                popover_images.push(if loaded { '1' } else { '0' });
                needed.insert(row.preview);
            }
        }

        self.preview.retain(&needed);
        self.preview
            .select(selected_info.as_ref().map(|info| info.preview.as_str()));
        let details_visible = self.window.isVisible()
            && self
                .window
                .occlusionState()
                .contains(objc2_app_kit::NSWindowOcclusionState::Visible);
        self.preview
            .set_playing(details_visible && self.details.preview_visible());

        let details_sig = self.details_signature();
        if details_sig != self.details_sig {
            self.details_sig = details_sig;
            let reset = self.last_selected != self.state.selected;
            self.last_selected = self.state.selected;
            self.details.render(&self.state, &mut self.preview, reset);
        }
        if let Some(info) = &selected_info {
            let image = self.preview.detail(&info.preview);
            self.details.show_preview_image(image.as_deref());
            self.details.show_primary(&self.state.primary(info.id));
            let download = self.state.downloads.row(info.id);
            self.details
                .show_failure(download.and_then(|row| row.stage.failure()));
            self.details
                .show_standing(self.state.standing(info.id), self.state.can_change(info.id));
        }

        if let Some(popover) = &mut self.popover {
            let sig = popover::signature(&self.state) + &popover_images;
            if sig == self.popover_sig {
                popover.update(&self.state);
            } else {
                self.popover_sig = sig;
                popover.render(mtm, &self.state, &mut self.preview);
            }
        }

        self.render_signin();

        if self.window.isVisible() && self.grid.near_bottom() {
            let commands = self.state.load_more();
            dispatch(commands);
        }
    }

    fn render_toolbar(&self) {
        let busy = self
            .state
            .downloads
            .rows
            .iter()
            .filter(|row| row.busy())
            .count();
        let downloads = &self.toolbar.downloads;
        let (icon, title, position) = if busy > 0 {
            (
                "arrow.down.circle.fill",
                busy.to_string(),
                NSCellImagePosition::ImageLeading,
            )
        } else {
            (
                "arrow.down.circle",
                String::new(),
                NSCellImagePosition::ImageOnly,
            )
        };
        downloads.setImage(controls::symbol(icon).as_deref());
        downloads.setTitle(&ns(&title));
        downloads.setImagePosition(position);
        let account = &self.toolbar.account;
        let (title, tip, position) = if self.state.account == Account::SignedOut {
            let title = crate::i18n::tr("Sign In");
            (title.clone(), title, NSCellImagePosition::ImageLeading)
        } else {
            let tip = if self.state.account_name.is_empty() {
                crate::i18n::tr("Account")
            } else {
                self.state.account_name.clone()
            };
            (String::new(), tip, NSCellImagePosition::ImageOnly)
        };
        account.setTitle(&ns(&title));
        account.setImagePosition(position);
        account.setToolTip(Some(&ns(&tip)));
        account.setAccessibilityLabel(Some(&ns(&tip)));
    }

    fn details_signature(&self) -> String {
        let Some(info) = self.state.selected_info() else {
            return String::new();
        };
        let mut sig = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            info.id,
            info.title,
            info.author,
            info.preview,
            info.tags.len(),
            info.description.len(),
            info.comments
        );
        for tag in &info.tags {
            sig.push('|');
            sig.push_str(tag);
            sig.push_str(
                if state::FACETS
                    .iter()
                    .any(|facet| self.state.filters.has(*facet, tag))
                {
                    "+"
                } else {
                    "-"
                },
            );
        }
        if let Some(detail) = self.state.details.get(&info.id) {
            write!(
                sig,
                "|{}|{}|{:?}|{}|{:?}|{}",
                detail.loading,
                detail
                    .failed
                    .as_ref()
                    .map(Failure::text)
                    .unwrap_or_default(),
                detail.comments.phase,
                detail.comments.items.len(),
                detail.comments.total,
                detail.comments_open
            )
            .expect("writing to a string");
            for comment in &detail.comments.items {
                write!(sig, "|{}:{}", comment.id, comment.text.len()).expect("writing to a string");
            }
        }
        write!(sig, "|{:?}", self.state.account).expect("writing to a string");
        return sig;
    }

    fn render_signin(&mut self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        match self.state.signin.as_ref() {
            Some(signin) => {
                if self.signin.is_none() {
                    let sheet = SignInSheet::new(mtm, &self.window);
                    sheet.present(&self.window);
                    self.signin = Some(sheet);
                    self.signin_sig.clear();
                }
                let sig = format!("{:?}{:?}{:?}", signin.method, signin.step, signin.failure);
                if sig != self.signin_sig {
                    self.signin_sig = sig;
                    if let Some(sheet) = &self.signin {
                        sheet.sync(signin);
                    }
                }
            }
            None => {
                if let Some(sheet) = self.signin.take() {
                    sheet.close();
                    self.signin_sig.clear();
                }
            }
        }
    }
}
