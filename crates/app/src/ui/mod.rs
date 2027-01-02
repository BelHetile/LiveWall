mod actions;
mod artwork;
pub(crate) use artwork::Metrics as ArtworkMetrics;
mod calendar;
mod desks;
mod dialogs;
mod direct_assignment;
mod drop;
mod inspector;
mod knobs;
mod library_actions;
mod menus;
mod monitor_inventory;
mod navigation;
mod pages;
pub(crate) mod palette;
mod player;
mod playlist_editor;
mod playlists;
mod preview_geometry;
mod private_presentation;
mod raster;
mod revisions;
mod settings;
mod sidebar;
mod signin;
mod stage;
mod state;
pub(crate) use state::{PrimaryScopeTicket, ScopeTicket};
pub(crate) mod status_popover;
mod storage_ui;
mod toolbar;
pub(crate) mod updates;
mod view;
mod wall;
mod wall_layout;
mod weights;
mod widgets;
mod windows;
mod workshop;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSApplication, NSApplicationActivationPolicy, NSModalResponseCancel,
    NSSplitViewDidResizeSubviewsNotification, NSSplitViewItem, NSWindow, NSWindowOcclusionState,
};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSNotificationCenter, NSTimer, NSURL};
use proto::{KeyCombo, Request, Response, ResponseBody};
use serde_json::{Value, json};

use crate::app::{self, App};
use crate::i18n::{Arg, text, tr, tr_error, trf};
use crate::model::{ItemId, PlaylistId};
use crate::platform::{cancel_timer, schedule_block};
use crate::ui::actions::Actions;
use crate::ui::inspector::Inspector;
use crate::ui::palette::Look;
use crate::ui::state::{Filter, InspectorPane, Page, Scope, Sort};
use crate::ui::toolbar::Toolbar;
use crate::ui::view::{Library, Thumbs};
use crate::ui::wall::WallView;
use crate::ui::widgets::ns;
#[cfg(feature = "test-support")]
pub use playlist_editor::room as playlist_editor_room;
#[cfg(feature = "test-support")]
pub use settings::waits_after_removal;
#[cfg(feature = "test-support")]
pub use wall::keeps_its_button;
pub use widgets::ask;
#[cfg(feature = "test-support")]
pub use widgets::{add_cancel, add_removal, fill, repaint};

const PROGRESS_TICK: f64 = 0.5;

fn inspector_slide_duration(reduce_motion: bool) -> f64 {
    if reduce_motion { 0.0 } else { 0.34 }
}

fn progress_poll_needed(visible: [bool; 3], busy: impl FnOnce() -> bool) -> bool {
    return visible.contains(&true) && busy();
}

fn visible_monitor_inventory(page: Page) -> monitor_inventory::Inventory {
    if page != Page::Desks {
        return monitor_inventory::Inventory::default();
    }
    app::with(|app| {
        let snapshot = app.display_live_projection();
        let displays = snapshot.capture.map(|capture| capture.displays).unwrap_or_default();
        let live = snapshot.live.unwrap_or_default();
        monitor_inventory::Inventory::new(&displays, &live, app.direct_assignment_destinations())
    })
    .unwrap_or_default()
}
fn window_seen(window: &NSWindow) -> bool {
    return window.isVisible()
        && !window.isMiniaturized()
        && window.occlusionState().contains(NSWindowOcclusionState::Visible);
}

// Import-awaiting, visibility, stale projection, recovery and drag-shelf
// demand are independent native UI lifecycle flags, not alternative modes.
#[allow(clippy::struct_excessive_bools)]
struct Ui {
    library: Library,
    thumbs: Thumbs,
    artwork: artwork::Demand,
    artwork_projection: artwork::Projection,
    artwork_viewport: usize,
    artwork_lifted: bool,
    filter: Filter,
    look: Look,
    selected: Option<usize>,
    actions: Retained<Actions>,
    wall: Retained<WallView>,
    pages: pages::Pages,
    sidebar: sidebar::Sidebar,
    desk_choices: Option<(desks::DeskIntent, Vec<ItemId>)>,
    inspector: Inspector,
    inspector_item: Retained<NSSplitViewItem>,
    inspector_pane: Cell<InspectorPane>,
    toolbar: Toolbar,
    settings: Option<settings::Settings>,
    workshop: Option<workshop::Workshop>,
    sign_in: Option<signin::SignIn>,
    values: Value,
    hotkeys: proto::Hotkeys,
    location: String,
    awaiting: bool,
    pending_reveal: Option<ItemId>,
    // Nothing is drawn for a library that is closed or covered; it catches up when it is seen again.
    seen: bool,
    stale: bool,
    recovery_required: bool,
    ticker: Option<Retained<NSTimer>>,
    countdown_ticker: Option<Retained<NSTimer>>,
    cover_timer: Option<Retained<NSTimer>>,
    cover_serial: u64,
    window: Retained<NSWindow>,
}

// Visible IDs can disappear without transitioning from unlocked to locked:
// a public member's folder may become private while the app is already locked.
fn playlist_projection_lost(
    unlocked: bool,
    previous: impl IntoIterator<Item = PlaylistId>,
    visible: impl IntoIterator<Item = PlaylistId>,
) -> bool {
    if unlocked {
        return false;
    }
    let visible: HashSet<_> = visible.into_iter().collect();
    previous.into_iter().any(|id| !visible.contains(&id))
}

/// Build only when the redacted model projection is replaced. Ambiguous
/// duplicate/over-cap artwork is released before any of its rows can mount.
fn build_artwork_projection(visible: bool, library: &mut Library, thumbs: &mut Thumbs) -> artwork::Projection {
    let (projection, rejected) =
        artwork::Projection::for_window(visible, library.items.iter().map(|item| (item.id, item.image.is_some())));
    for index in rejected {
        if let Some(item) = library.items.get_mut(index) {
            item.image = None;
            thumbs.remove(item.id);
        }
    }
    projection
}

impl Ui {
    fn prepare_privacy_projection(&mut self, library: &Library) -> (bool, bool) {
        let locked_now = self.library.unlocked && !library.unlocked;
        let playlist_lost = playlist_projection_lost(
            library.unlocked,
            self.library.playlists.iter().map(|list| list.id),
            library.playlists.iter().map(|list| list.id),
        );
        if locked_now {
            let protected_titles = self.library.items.iter().filter_map(|item| {
                let folder = self.library.locks.get(item.folder?)?;
                folder.locked.then_some(item.title.as_str())
            });
            let displayed = self.toolbar.search.stringValue().to_string();
            let query = &self.filter.query;
            if private_presentation::protected_query(query, &displayed, protected_titles, state::folded) {
                self.filter.query.clear();
                self.toolbar.search.abortEditing();
                self.toolbar.search.setStringValue(&widgets::raw(""));
            }
        }
        if locked_now || playlist_lost {
            playlists::cancel_sheet(self);
        }
        if playlist_lost {
            self.wall.discard_playlist_projection();
        }
        (locked_now, playlist_lost)
    }

    fn prepare_artwork_projection(&mut self, library: &Library, projection: &artwork::Projection) {
        // Preserve negative results across unrelated redraws; actual source
        // changes can retry. Compare only bounded demanded IDs through both
        // exact redacted projection indexes, never the whole library.
        for id in self.artwork.ids().to_vec() {
            let old = self
                .artwork_projection
                .position(id, |index| self.library.items.get(index).map(|item| item.id))
                .and_then(|index| self.library.items.get(index));
            let new = projection
                .position(id, |index| library.items.get(index).map(|item| item.id))
                .and_then(|index| library.items.get(index));
            if old
                .zip(new)
                .is_none_or(|(old, new)| old.modified != new.modified || old.artwork_source() != new.artwork_source())
            {
                self.artwork.source_changed(id);
            }
        }
        self.artwork.revisit();
        for id in projection.retained_ids() {
            if self.artwork.wants(id) {
                self.artwork.satisfied(id);
            }
        }
    }

    fn prepare_recovery_projection(&mut self, recovery: bool) {
        let entering = !self.recovery_required && recovery;
        let leaving = self.recovery_required && !recovery;
        self.recovery_required = recovery;
        if leaving {
            self.pages.resume_after_recovery();
            self.sidebar.view.setHidden(false);
            self.toolbar.set_add_enabled(true);
        }
        if !entering {
            return;
        }
        // Recovery invalidates all prior intent and artwork. Do not retain a
        // private folder title in an open sheet, or reopen a suspended preview.
        for window in std::iter::once(&*self.window).chain(self.settings.as_ref().map(|settings| &*settings.window)) {
            storage_ui::cancel_for_parent(window);
            while let Some(sheet) = window.attachedSheet() {
                window.endSheet_returnCode(&sheet, NSModalResponseCancel);
                if window.attachedSheet().is_some_and(|other| other == sheet) {
                    sheet.orderOut(None);
                    break;
                }
            }
        }
        self.awaiting = false;
        self.pending_reveal = None;
        self.selected = None;
        self.desk_choices = None;
        self.filter.folder = None;
        self.filter.playlist = None;
        self.filter.kind = None;
        self.filter.scope = Scope::All;
        self.filter.query.clear();
        self.toolbar.search.setStringValue(&widgets::raw(""));
        self.window.setSubtitle(&widgets::raw(""));
        self.close_workshop();
        self.release_artwork();
        self.pages.discard_recovery_projection();
        self.sidebar.view.setHidden(true);
    }

    /// Remap only a still-identifiable visual scope. Losing an explicit
    /// target clears the selected wallpaper before it can be applied to a
    /// different desktop. A queued menu/drag never uses a new ordinal.
    fn prepare_scope_projection(&mut self, next: &view::Library) -> bool {
        let same_primary = self
            .library
            .primary_ticket
            .as_ref()
            .zip(next.primary_ticket.as_ref())
            .is_some_and(|(old, new)| old.display == new.display);
        let remap = |scope| {
            if scope == Scope::All || same_primary {
                state::remap_scope(scope, &self.library.spaces, &next.spaces)
            } else {
                None
            }
        };
        let scope = remap(self.filter.scope);
        let explicit = self.inspector.target.and_then(remap);
        let target_lost = scope.is_none() || (self.inspector.target.is_some() && explicit.is_none());
        if self.library.spaces != next.spaces || self.library.primary_ticket != next.primary_ticket {
            self.desk_choices = None;
        }
        self.filter.scope = scope.unwrap_or(Scope::All);
        self.inspector.target = explicit;
        target_lost
    }

    fn reload(&mut self, mtm: MainThreadMarker) {
        // A model mutation while covered can change privacy, ownership or media. No grace for stale snapshots.
        if !self.seen && self.cover_timer.is_some() {
            self.release_artwork();
        }
        let artwork = self.seen;
        let thumbs = &mut self.thumbs;
        let Some((mut library, values, hotkeys, appearance, recovery)) = app::with(|app| {
            let settings = app.settings();
            let recovery = app.persistence_status().recovery_required;
            return (
                view::build(app, thumbs, artwork && !recovery),
                serde_json::to_value(settings).unwrap_or(Value::Null),
                settings.hotkeys.clone(),
                settings.appearance.clone(),
                recovery,
            );
        }) else {
            return;
        };
        let artwork_projection = build_artwork_projection(artwork && !recovery, &mut library, &mut self.thumbs);
        self.prepare_recovery_projection(recovery);
        let selected = self.selected.and_then(|index| self.library.items.get(index)).map(|item| item.id);
        let folder = self.filter.folder.and_then(|index| self.library.folder_ids.get(index)).copied();
        let known: Option<HashSet<ItemId>> =
            self.awaiting.then(|| self.library.items.iter().map(|item| item.id).collect());
        let (locked_now, playlist_lost) = self.prepare_privacy_projection(&library);
        dialogs::cancel_hidden(&library);
        storage_ui::cancel_hidden_sheets(&library);
        cancel_timer(self.countdown_ticker.take());
        self.prepare_artwork_projection(&library, &artwork_projection);
        let target_lost = self.prepare_scope_projection(&library);
        self.library = library;
        self.artwork_projection = artwork_projection;
        self.values = values;
        self.hotkeys = hotkeys;
        self.selected = selected.filter(|_| !target_lost).and_then(|id| self.library.position(id));
        self.filter.folder = folder
            .and_then(|id| self.library.folder_ids.iter().position(|other| *other == id))
            .filter(|index| !self.library.sealed(*index));
        if self.filter.playlist.is_some_and(|id| self.library.playlist(id).is_none()) {
            self.filter.playlist = None;
            self.selected = None;
            self.window.setSubtitle(&widgets::raw(""));
        }
        self.filter.list = appearance.list;
        self.sync_dock(mtm);
        let fresh = known.and_then(|known| self.library.items.iter().position(|item| !known.contains(&item.id)));
        if let Some(index) = fresh {
            self.awaiting = false;
            if self.filter.playlist.is_none() {
                if self.library.items[index].folder != self.filter.folder {
                    self.filter.folder = None;
                }
                self.filter.query.clear();
                self.toolbar.search.setStringValue(&ns(""));
                self.filter.kind = None;
                self.pages.show(Page::Library);
                self.selected = Some(index);
                self.pending_reveal = Some(self.library.items[index].id);
            }
        }
        self.selected = self.visible_selection(self.selected);
        let selection_lost = selected.is_some() && self.selected.is_none();
        let look = Look::new(&appearance);
        let restyle = self.look.differs(&look);
        let styles_changed = self.look.names() != look.names();
        if styles_changed && let Some(settings) = self.settings.take() {
            let position = settings.window.isVisible().then(|| (settings.tab(), settings.scroll_fraction()));
            settings.close();
            settings.window.orderOut(None);
            if let Some((tab, fraction)) = position {
                later(move |ui, mtm| {
                    ui.show_settings(mtm, Some(tab));
                    ui.settings(mtm).restore_scroll(fraction);
                });
            }
        }
        if !self.seen && (locked_now || playlist_lost || self.recovery_required) {
            // Relocking or sealing a formerly visible playlist must immediately
            // discard private artwork and stale controls even when covered.
            self.release_artwork();
            self.cover_miniature(mtm);
            self.wall.reload(&self.library, &self.filter, &[], None, &self.look.colors);
            self.sidebar.sync(&self.library, &self.filter, self.pages.page);
            if playlist_lost {
                self.inspector.refresh(&self.library, &self.filter, &self.look.colors, None, &self.actions);
                self.close_inspector();
            }
        } else if !self.seen && selection_lost {
            self.inspector.release_preview();
            self.pages.stage.clear();
        }
        if restyle {
            self.look = look;
            self.restyle(mtm);
        } else if self.seen {
            self.refresh(mtm);
        } else {
            self.stale = true;
            self.sync_workshop_activity();
        }
        self.sync_auxiliary_views(mtm);
    }

    fn sync_auxiliary_views(&mut self, mtm: MainThreadMarker) {
        if self.settings.as_ref().is_some_and(|settings| settings.window.isVisible()) {
            self.sync_settings();
        }
        self.sync_steam(mtm);
        self.tick();
    }

    fn sync_settings(&self) {
        let Some(settings) = &self.settings else { return };
        settings.sync_look(&self.look);
        settings.sync(&self.values);
        settings.sync_storage();
        settings.sync_runtime();
        settings.sync_steam(&self.library.steam);
        settings.sync_shortcuts(&self.hotkeys);
    }

    fn sync_workshop_activity(&mut self) {
        if let Some(workshop) = &mut self.workshop {
            let active =
                !crate::staging_active() && self.seen && !self.recovery_required && self.pages.page == Page::Workshop;
            if !active {
                workshop.set_active(false);
            }
            workshop.sync_maturity(
                self.values.get("workshop_show_mature_results").and_then(Value::as_bool).unwrap_or(false),
            );
            if active {
                workshop.set_active(true);
                workshop.open_once();
            }
        }
    }

    fn settings_seen(&self) -> bool {
        return self.settings.as_ref().is_some_and(|settings| window_seen(&settings.window));
    }

    fn sync_steam(&mut self, mtm: MainThreadMarker) {
        if crate::staging_active() {
            return;
        }
        self.sync_workshop_activity();
        let show = self.seen || self.settings_seen();
        let steam = &self.library.steam;
        if self.seen
            && self.pages.page == Page::Workshop
            && let Some(workshop) = &mut self.workshop
        {
            workshop.sync(steam);
            workshop.sync_folders(&self.library);
        }
        let code = steam.jobs.iter().find_map(|job| job.code.as_ref());
        self.sign_in = self.sign_in.take().filter(signin::SignIn::is_open);
        match (code, &mut self.sign_in) {
            (Some(code), Some(sheet)) => sheet.show(code),
            (Some(code), None) => {
                self.sign_in =
                    self.front().filter(|_| show).map(|parent| signin::SignIn::open(mtm, &parent, code, &self.actions));
            }
            (None, Some(sheet)) => sheet.close(),
            (None, None) => {}
        }
    }

    /// The windows on the screen, the library first.
    fn open_windows(&self) -> impl Iterator<Item = &Retained<NSWindow>> {
        let settings = self.settings.as_ref().map(|settings| &settings.window);
        return [Some(&self.window), settings].into_iter().flatten().filter(|window| window.isVisible());
    }

    fn front(&self) -> Option<Retained<NSWindow>> {
        return self.open_windows().next().cloned();
    }

    fn show_workshop(&mut self, mtm: MainThreadMarker) {
        if staging_denied() {
            return;
        }
        self.open(mtm);
        self.go(mtm, sidebar::Place::Page(Page::Workshop));
    }

    fn sync_dock(&self, mtm: MainThreadMarker) {
        let allowed = self.values.get("dock_icon").and_then(Value::as_bool).unwrap_or(true);
        if DOCK_ICON.swap(allowed, Ordering::SeqCst) == allowed || self.front().is_none() {
            return;
        }
        show_in_dock(mtm, true);
        if !allowed {
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            for window in self.open_windows() {
                window.makeKeyAndOrderFront(None);
            }
        }
    }

    fn progress(&mut self, mtm: MainThreadMarker) {
        let updated = app::with(|app| {
            if app.persistence_status().recovery_required != self.recovery_required
                || app.is_unlocked() != self.library.unlocked
            {
                return false;
            }
            self.library.poll_progress(app);
            true
        });
        if updated != Some(true) {
            changed();
            return;
        }
        if self.seen && !self.recovery_required {
            self.wall.sync_progress(&self.library);
            self.sidebar.sync_workshop_progress(&self.library.steam);
            self.pages.player.sync_status(&self.library);
            self.wall.calendar_clock();
        }
        if let Some(settings) = self.settings.as_ref().filter(|s| s.window.isVisible()) {
            settings.sync_steam(&self.library.steam);
        }
        self.sync_steam(mtm);
        self.tick();
    }

    fn tick(&mut self) {
        let signing_in = self.front().is_some() && self.sign_in.as_ref().is_some_and(signin::SignIn::is_open);
        let poll = progress_poll_needed([self.seen, self.settings_seen(), signing_in], || {
            !self.library.downloads.is_empty() || self.library.items.iter().any(|item| item.progress.is_some())
        });
        match (poll, self.ticker.is_some()) {
            (true, false) => self.ticker = Some(schedule_block(PROGRESS_TICK, true, || update(Ui::progress))),
            (false, true) => cancel_timer(self.ticker.take()),
            _ => {}
        }
        let visible = self.seen && self.pages.page != Page::Stage && !poll;
        let countdown = countdown_delay(visible, self.library.next_change);
        let calendar = (visible && self.pages.page == Page::Library && self.wall.calendar_visible())
            .then(|| (60.0 - f64::from(jiff::Zoned::now().second()) + 0.05).clamp(0.25, 60.0));
        let delay = match (countdown, calendar) {
            (Some(one), Some(two)) => Some(one.min(two)),
            (one, two) => one.or(two),
        };
        match (delay, self.countdown_ticker.is_some()) {
            (Some(delay), false) => self.countdown_ticker = Some(schedule_block(delay, false, refresh_countdown)),
            (None, true) => cancel_timer(self.countdown_ticker.take()),
            _ => {}
        }
    }

    fn playlist_page(&self) -> bool {
        self.filter.playlist.is_some() && matches!(self.pages.page, Page::Library | Page::Stage)
    }

    fn visible_selection(&self, selected: Option<usize>) -> Option<usize> {
        if self.recovery_required || !matches!(self.pages.page, Page::Library | Page::Stage) {
            return None;
        }
        return self
            .filter
            .visible_selection(&self.library.items, selected)
            .filter(|index| self.filter.admits_playlist(&self.library, self.library.items[*index].id));
    }

    fn refresh(&mut self, mtm: MainThreadMarker) {
        self.sync_workshop_activity();
        if !self.seen {
            self.stale = true;
            return;
        }
        self.stale = false;
        if let Some((status, storage_busy)) = app::with(|app| (app.persistence_status(), app.storage_busy())) {
            if status.recovery_required != self.recovery_required {
                self.reload(mtm);
                return;
            }
            self.pages.sync_persistence(status, storage_busy);
        }
        if self.recovery_required {
            // Only the actual recovery banner remains; no stale metadata,
            // empty-library import invitation, or deferred selection is shown.
            self.pages.hide_for_recovery();
            self.sidebar.sync(&self.library, &self.filter, Page::Library);
            self.sidebar.view.setHidden(true);
            self.toolbar.enable(false, false);
            self.toolbar.set_add_enabled(false);
            self.window.setSubtitle(&widgets::raw(""));
            self.close_inspector();
            return;
        }
        let visible = if matches!(self.pages.page, Page::Library | Page::Stage) {
            self.filter.visible(&self.library)
        } else {
            Vec::new()
        };
        self.selected = self.visible_selection(self.selected).filter(|index| visible.contains(index));
        let theme = &self.look.colors;
        if self.pages.page == Page::Stage && self.selected.is_none() {
            self.pages.show(Page::Library);
        }
        let page = self.pages.page;
        if page != Page::Library {
            self.wall.clear_calendar();
        }
        let inventory = visible_monitor_inventory(page);
        let subtitle = if page == Page::Desks {
            inventory.summary()
        } else if page == Page::Library {
            let summary = state::visible_media_summary(&self.library.items, &visible);
            let name =
                self.filter.playlist.and_then(|id| self.library.playlist(id)).map(|list| list.name.as_str()).or_else(
                    || self.filter.folder.and_then(|index| self.library.folders.get(index)).map(String::as_str),
                );
            if let Some(name) = name { format!("{name} · {summary}") } else { summary }
        } else {
            String::new()
        };
        self.window.setSubtitle(&widgets::raw(&subtitle));
        self.toolbar.sync(mtm, &self.filter, &self.look, &self.actions);
        self.toolbar.enable(page == Page::Library, self.filter.playlist.is_some());
        self.sidebar.sync(&self.library, &self.filter, page);
        self.pages.tint(
            &self.library,
            self.values.pointer("/appearance/tint_window").and_then(Value::as_bool).unwrap_or(true),
        );
        let muted = self.values.get("muted").and_then(Value::as_bool).unwrap_or(true);
        if page != Page::Stage {
            self.pages.player.sync(&self.library, &self.filter, theme, muted, &self.actions);
        }
        // Release the outgoing preview before constructing the Stage player.
        if page == Page::Stage && self.inspector.displayed_item().is_some() {
            self.inspector.release_preview();
        }
        match page {
            Page::Library => objc2::rc::autoreleasepool(|_| {
                self.wall.reload(&self.library, &self.filter, &visible, self.selected, theme);
            }),
            Page::Desks => self.pages.desks.sync(&self.library, &inventory, theme, &self.actions),
            Page::Stage => {
                if let Some(index) = self.selected {
                    self.pages.stage.show(&self.library, &visible, index);
                    self.pages.stage.set_seen(self.seen);
                }
            }
            Page::Workshop => {}
        }
        self.sync_inspector();
        self.fit_inspector();
        self.check_visible_references();
        if let Some(id) = self.pending_reveal.take()
            && page == Page::Library
            && let Some(index) = self.library.position(id)
            && self.selected == Some(index)
        {
            self.wall.reveal(index);
        }
        self.update_artwork_demand();
    }

    fn select(&mut self, index: Option<usize>) {
        let index = self.visible_selection(index);
        if self.selected == index {
            return;
        }
        self.selected = index;
        self.wall.set_selected(index);
        if index.is_some() || self.inspector_item.isCollapsed() || self.inspector_pane.get().opened_by_hand() {
            self.inspector.refresh(&self.library, &self.filter, &self.look.colors, index, &self.actions);
        } else {
            self.inspector.pause();
        }
        self.fit_inspector();
        self.check_visible_references();
        self.update_artwork_demand();
    }

    fn reflow_library_viewport(&mut self) {
        if !self.seen
            || self.recovery_required
            || self.pages.page != Page::Library
            || !self.wall.projection_current(&self.filter)
        {
            return;
        }
        objc2::rc::autoreleasepool(|_| self.wall.reflow(&self.library, &self.filter, &self.look.colors));
        self.check_visible_references();
        self.update_artwork_demand();
    }

    fn check_visible_references(&self) {
        if !self.seen || self.recovery_required {
            return;
        }
        let visible = match self.pages.page {
            Page::Library if self.wall.projection_current(&self.filter) => {
                self.wall.visible_reference_ids(&self.library)
            }
            Page::Stage => self.pages.stage.visible_reference_ids(&self.library),
            Page::Desks => self.library.lock_reference_id().into_iter().collect(),
            _ => return,
        };
        let selected = if matches!(self.pages.page, Page::Library | Page::Stage) {
            self.visible_selection(self.selected)
                .and_then(|index| self.library.items.get(index))
                .filter(|item| item.reference)
                .map(|item| item.id)
        } else {
            None
        };
        let ids = prioritized_reference_ids(selected, visible);
        if !ids.is_empty() {
            app::with(|app| {
                if !app.storage_busy() {
                    app.request_reference_checks(&ids);
                }
            });
        }
    }

    fn artwork_plan(&self) -> (Vec<ItemId>, usize) {
        let page = self.pages.page;
        let item_id = |index: usize| self.library.items.get(index).map(|item| item.id);
        let desktop = self.library.current_wallpaper().and_then(item_id);
        let tint = self.values.pointer("/appearance/tint_window").and_then(Value::as_bool).unwrap_or(true);
        let selected = self.selected.filter(|_| matches!(page, Page::Library | Page::Stage)).and_then(item_id);
        let mut ids = Vec::new();
        ids.extend(selected);
        if page != Page::Stage || tint {
            ids.extend(desktop);
        }
        if page != Page::Stage && self.library.primary_scope_available {
            ids.extend(self.library.next_playlist_item);
        }
        let viewport = match page {
            Page::Library => self.wall.artwork_ids(&self.library, false),
            Page::Stage => self.pages.stage.artwork_ids(false),
            Page::Desks | Page::Workshop => Vec::new(),
        };
        let count = viewport.len();
        ids.extend(viewport);
        match page {
            Page::Library => {
                ids.extend(self.wall.playlist_artwork_ids(&self.library, &self.filter));
                ids.extend(self.wall.artwork_ids(&self.library, true));
            }
            Page::Stage => ids.extend(self.pages.stage.artwork_ids(true)),
            Page::Desks | Page::Workshop => {}
        }
        if page == Page::Desks || self.artwork_lifted {
            ids.extend(self.library.assignments.iter().filter_map(|(_, index)| item_id(*index)));
        }
        let demand = self.artwork_projection.prioritize_available(ids, |index| {
            self.library.items.get(index).map(|item| artwork::RowState {
                id: item.id,
                reference: item.reference,
                availability: item.availability,
            })
        });
        (demand, count)
    }

    fn update_artwork_demand(&mut self) {
        if !self.seen
            || self.recovery_required
            || (self.pages.page == Page::Library && !self.wall.projection_current(&self.filter))
        {
            return;
        }
        let (ids, count) = self.artwork_plan();
        self.artwork_viewport = count;
        if self.artwork.set(ids) {
            self.publish_artwork_demand();
            self.thumbs.retain_demand(&self.artwork);
        }
        // A projection can bring cached artwork even when the wanted vector
        // did not change. Evict actual retained IDs only (at most MAX_ARTWORK),
        // but fail closed if an invariant violation makes an ordinal stale.
        let departed = self.artwork_projection.take_departed(|id| self.artwork.wants(id));
        let mut changed = HashSet::new();
        for id in departed {
            let Some(index) =
                self.artwork_projection.position(id, |index| self.library.items.get(index).map(|item| item.id))
            else {
                self.clear_artwork_demand();
                return;
            };
            self.thumbs.remove(id);
            if self.library.items[index].image.take().is_some() {
                changed.insert(id);
            }
        }
        self.sync_artwork_views(&changed);
        self.schedule_artwork();
    }

    fn publish_artwork_demand(&self) {
        if app::with(|app| app.thumbnail_demand(self.artwork.ids())).is_none() {
            // A native callback may enter during an App borrow. Re-read the
            // current UI, never publish an old captured viewport afterwards.
            later(|ui, _| {
                app::with(|app| app.thumbnail_demand(ui.artwork.ids()));
            });
        }
    }

    fn schedule_artwork(&mut self) {
        // No result comes for a picture that nobody wants any more, but its place is free for those that wait.
        if self.thumbs.take_freed() {
            self.artwork.refill();
        }
        if !self.seen || !self.artwork.ready() || ARTWORK_PENDING.swap(true, Ordering::SeqCst) {
            return;
        }
        DispatchQueue::main().exec_async(artwork_tick);
    }

    fn hydrate_artwork(&mut self) {
        if !self.seen || self.recovery_required {
            return;
        }
        let batch = self.artwork.take_batch();
        if batch.is_empty() {
            return;
        }
        let mut changed = HashSet::new();
        let mut invalid_projection = false;
        let hydrated = app::with(|app| {
            if app.storage_busy() {
                for id in &batch {
                    self.artwork.defer(*id);
                }
                return;
            }
            // App::with holds the live model borrow for this entire batch.
            // Index only requested UUIDs; never reuse the redacted UI ordinal
            // or carry a live row lookup across an App mutation.
            let live = artwork::BatchPositions::from_rows(&batch, app.library().items.iter().map(|item| item.id));
            for id in &batch {
                if !self.artwork.wants(*id) {
                    continue;
                }
                let Some(index) =
                    self.artwork_projection.position(*id, |index| self.library.items.get(index).map(|item| item.id))
                else {
                    // Never read/cache another row after a stale ordinal. A
                    // normal fresh projection can resume after this release.
                    invalid_projection = true;
                    break;
                };
                let projected = &mut self.library.items[index];
                // Recheck the live visible model and source revision before
                // reading a cache, even if a stale viewport callback survived.
                let item = live
                    .position(*id)
                    .and_then(|at| app.library().items.get(at).map(|item| (at, item)))
                    .filter(|(_, item)| item.id == *id && (app.is_unlocked() || !app.library().is_private(item)))
                    .filter(|(_, item)| {
                        projected.artwork_source() == crate::media::thumb::ArtworkSource::from_item(item)
                    });
                let read = if let Some((at, item)) = item {
                    self.thumbs.read(app, item, at)
                } else {
                    self.thumbs.remove(*id);
                    view::ThumbRead::Unavailable
                };
                let image = match read {
                    view::ThumbRead::Image(image) => Some(image),
                    view::ThumbRead::Pending => None,
                    view::ThumbRead::Deferred => {
                        self.artwork.defer(*id);
                        None
                    }
                    view::ThumbRead::Unavailable => {
                        self.artwork.failed(*id);
                        None
                    }
                };
                if !self.artwork_projection.record_image(*id, image.is_some()) {
                    // A bookkeeping invariant failure is not a permanent
                    // decode failure. Release artwork without publishing it.
                    invalid_projection = true;
                    break;
                }
                if projected.image.as_ref().map(Retained::as_ptr) != image.as_ref().map(Retained::as_ptr) {
                    projected.image = image;
                    changed.insert(*id);
                }
            }
        });
        if invalid_projection {
            self.clear_artwork_demand();
            return;
        }
        if hydrated.is_none() {
            // A nested native modal can temporarily hold the App borrow. A
            // single coalesced delayed retry avoids spinning its dispatch queue.
            self.artwork.revisit();
            if !ARTWORK_PENDING.swap(true, Ordering::SeqCst) {
                let _ = schedule_block(0.08, false, artwork_tick);
            }
            return;
        }
        self.sync_artwork_views(&changed);
        self.schedule_artwork();
    }

    fn sync_artwork_views(&mut self, changed: &HashSet<ItemId>) {
        if changed.is_empty() || !self.seen {
            return;
        }
        self.pages.tint(
            &self.library,
            self.values.pointer("/appearance/tint_window").and_then(Value::as_bool).unwrap_or(true),
        );
        if self.pages.page != Page::Stage {
            self.pages.player.sync_artwork(&self.library);
        }
        match self.pages.page {
            Page::Library => {
                self.wall.sync_artwork(&self.library, &self.filter, changed);
                if let Some(item) = self
                    .selected
                    .and_then(|index| self.library.items.get(index))
                    .filter(|item| changed.contains(&item.id))
                {
                    self.inspector.sync_thumbnail(item);
                }
            }
            Page::Stage => self.pages.stage.sync_artwork(&self.library, self.selected, changed),
            Page::Desks => self.pages.desks.sync_artwork(&self.library),
            Page::Workshop => {}
        }
        self.pages.shelf.sync_artwork(&self.library);
    }

    fn clear_artwork_demand(&mut self) {
        self.artwork.clear();
        self.artwork_projection.clear_retained();
        self.artwork_viewport = 0;
        self.artwork_lifted = false;
        self.publish_artwork_demand();
        self.pages.release_artwork();
        self.thumbs.release_artwork();
        self.library.release_artwork();
        self.inspector.release_thumbnail_artwork();
        self.stale = true;
    }

    fn inspector_seen(&self) -> bool {
        return self.seen && self.pages.page == Page::Library && !self.inspector_pane.get().closed_by_hand();
    }

    fn sync_inspector(&mut self) {
        let inspected = self.selected.filter(|_| self.pages.page == Page::Library);
        self.inspector.set_seen(self.inspector_seen());
        self.inspector.refresh(&self.library, &self.filter, &self.look.colors, inspected, &self.actions);
    }

    /// Somebody may have opened or closed it by hand. What nobody sees does not play.
    fn inspector_moved(&mut self, _mtm: MainThreadMarker) {
        if self.recovery_required {
            return;
        }
        let closed = self.inspector_pane.get().closed_by_hand();
        self.fit_inspector();
        if self.inspector_pane.get().closed_by_hand() != closed {
            self.sync_inspector();
        }
    }

    fn close_inspector(&self) {
        let mut pane = self.inspector_pane.get();
        pane.close();
        self.inspector_pane.set(pane);
        self.inspector_item.setCollapsed(true);
    }

    fn fit_inspector(&self) {
        let now = self.inspector_item.isCollapsed();
        let mut pane = self.inspector_pane.get();
        let collapsed = pane.fit(now, self.pages.page == Page::Library, self.selected.is_none());
        self.inspector_pane.set(pane);
        if now == collapsed {
            return;
        }
        let item = self.inspector_item.clone();
        let duration = inspector_slide_duration(
            objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion(),
        );
        let changes = RcBlock::new(move |context: NonNull<objc2_app_kit::NSAnimationContext>| {
            let context = unsafe { context.as_ref() };
            context.setDuration(duration);
            context.setTimingFunction(Some(&objc2_quartz_core::CAMediaTimingFunction::functionWithName(unsafe {
                objc2_quartz_core::kCAMediaTimingFunctionEaseInEaseOut
            })));
            // Changed without the animator, the pane makes the window wider every time, until it ends far off the screen.
            item.animator().setCollapsed(collapsed);
        });
        let done = RcBlock::new(|| {
            later(|ui, _| {
                if ui.seen && ui.selected.is_none() {
                    ui.inspector.refresh(&ui.library, &ui.filter, &ui.look.colors, None, &ui.actions);
                }
            });
        });
        objc2_app_kit::NSAnimationContext::runAnimationGroup_completionHandler(&changes, Some(&done));
    }

    fn settings(&mut self, mtm: MainThreadMarker) -> &settings::Settings {
        return self.settings.get_or_insert_with(|| {
            let settings = settings::Settings::new(mtm, &self.look, &self.location, &self.actions);
            settings.window.setDelegate(Some(ProtocolObject::from_ref(&*self.actions)));
            return settings;
        });
    }

    fn hide(&mut self, mtm: MainThreadMarker) {
        self.end_sheets();
        self.close_workshop();
        self.window.close();
        self.closed(mtm);
    }

    fn release_artwork(&mut self) {
        cancel_timer(self.cover_timer.take());
        self.cover_serial = self.cover_serial.wrapping_add(1);
        self.inspector.release_preview();
        self.clear_artwork_demand();
    }

    fn closed(&mut self, mtm: MainThreadMarker) {
        self.set_seen(mtm, false);
        self.release_artwork();
        self.thumbs.weights.recheck();
        // The settings may still be open.
        show_in_dock(mtm, self.front().is_some());
        self.tick();
    }

    fn close_workshop(&self) {
        if let Some(sheet) = &self.sign_in {
            sheet.close();
        }
    }

    fn end_sheets(&self) {
        storage_ui::cancel_for_parent(&self.window);
        if let Some(settings) = &self.settings {
            settings.close();
        }
        while let Some(sheet) = self.window.attachedSheet() {
            self.window.endSheet(&sheet);
            if self.window.attachedSheet().is_some_and(|other| other == sheet) {
                sheet.orderOut(None);
                return;
            }
        }
    }

    fn show_settings(&mut self, mtm: MainThreadMarker, tab: Option<isize>) {
        self.open(mtm);
        self.settings(mtm);
        self.sync_settings();
        let window = self.window.clone();
        self.settings(mtm).show(&window, tab);
        self.tick();
    }

    fn restyle(&mut self, mtm: MainThreadMarker) {
        windows::set_appearance(mtm, self.look.mode);
        self.pages.paint(&self.look.colors);
        self.sidebar.paint(&self.look.colors);
        self.inspector.restyle(&self.look.colors);
        self.refresh(mtm);
    }

    /// The system has changed between light and dark while a window is open.
    fn recolor(&mut self, mtm: MainThreadMarker) {
        widgets::repaint(mtm);
        self.pages.paint(&self.look.colors);
        if self.seen {
            self.refresh(mtm);
        }
    }

    fn watch(&mut self, mtm: MainThreadMarker) {
        if !self.window.isMiniaturized() && self.window.miniwindowImage().is_some() {
            self.window.setMiniwindowImage(None);
        }
        self.set_seen(mtm, window_seen(&self.window));
    }

    // The Dock keeps the picture of a minimized window, with the private wallpapers that were in it.
    fn cover_miniature(&self, mtm: MainThreadMarker) {
        if self.window.isMiniaturized() {
            let icon = NSApplication::sharedApplication(mtm).applicationIconImage();
            self.window.setMiniwindowImage(icon.as_deref());
        }
    }

    fn set_seen(&mut self, mtm: MainThreadMarker, seen: bool) {
        let changed = std::mem::replace(&mut self.seen, seen) != seen;
        if seen {
            cancel_timer(self.cover_timer.take());
            self.cover_serial = self.cover_serial.wrapping_add(1);
        }
        self.sync_workshop_activity();
        if seen && (changed || self.stale) {
            // Fetch fresh art and state before any visible drawing. The hidden
            // snapshot has no media; it is only for commands and privacy.
            self.reload(mtm);
            if self.pages.page == Page::Workshop
                && let Some(workshop) = &mut self.workshop
            {
                workshop.open_once();
            }
        }
        self.inspector.set_seen(self.inspector_seen());
        if seen {
            self.pages.stage.set_seen(self.pages.page == Page::Stage);
        } else if changed {
            // Never retain private projections, Workshop caches or over-budget imagery behind another window.
            if self.window.isVisible()
                && !self.recovery_required
                && !self.library.has_locked
                && matches!(self.pages.page, Page::Library | Page::Stage)
                && self.thumbs.allow_cover_cache()
            {
                self.artwork.clear();
                self.publish_artwork_demand();
                self.pages.stage.cover();
                let serial = self.cover_serial;
                self.cover_timer = Some(schedule_block(2.0, false, move || {
                    deliver(move |ui| {
                        if !ui.seen && ui.cover_serial == serial {
                            cancel_timer(ui.cover_timer.take());
                            ui.inspector.expire_cover();
                            ui.clear_artwork_demand();
                        }
                    });
                }));
            } else {
                self.release_artwork();
            }
        }
        if seen {
            sync_inspector(self);
        }
        self.tick();
    }

    #[allow(deprecated)]
    fn open(&mut self, mtm: MainThreadMarker) {
        self.set_seen(mtm, true);
        show_in_dock(mtm, true);
        if self.window.isMiniaturized() {
            self.window.deminiaturize(None);
        }
        self.window.makeKeyAndOrderFront(None);
        self.sync_steam(mtm);
        self.focus_page();
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        cancel_timer(self.ticker.take());
        cancel_timer(self.countdown_ticker.take());
        cancel_timer(self.cover_timer.take());
        self.pages.stage.clear();
    }
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    // The menus do not keep what they call, and they are there without the library window.
    static ACTIONS: RefCell<Option<Retained<Actions>>> = const { RefCell::new(None) };
}

static PENDING: AtomicBool = AtomicBool::new(false);
static ARTWORK_PENDING: AtomicBool = AtomicBool::new(false);
static REFERENCE_REFILL_PENDING: AtomicBool = AtomicBool::new(false);

fn update(change: impl FnOnce(&mut Ui, MainThreadMarker)) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    UI.with(|ui| {
        if let Ok(mut ui) = ui.try_borrow_mut()
            && let Some(ui) = ui.as_mut()
        {
            change(ui, mtm);
        }
    });
}

fn commit(change: impl FnOnce(&mut Ui)) {
    update(|ui, _| {
        change(ui);
        // The views refresh outside this AppKit callback, but actions must not target a hidden item in between.
        ui.selected = ui.visible_selection(ui.selected);
    });
    DispatchQueue::main().exec_async(|| update(Ui::refresh));
}

fn busy() -> bool {
    return UI.with(|ui| ui.try_borrow_mut().is_err());
}

#[derive(Debug, PartialEq, Eq)]
enum PendingUiTick {
    Idle,
    Retry,
    Run,
}

fn pending_ui_tick(pending: &AtomicBool, blocked: bool) -> PendingUiTick {
    if blocked {
        if pending.load(Ordering::SeqCst) { PendingUiTick::Retry } else { PendingUiTick::Idle }
    } else if pending.swap(false, Ordering::SeqCst) {
        PendingUiTick::Run
    } else {
        PendingUiTick::Idle
    }
}

// A nested native callback can hold the UI borrow. Keep one coalesced wake
// pending until it can run against the current projection, without spinning.
fn coalesced_ui_tick(pending: &'static AtomicBool, change: fn(&mut Ui, MainThreadMarker)) {
    match pending_ui_tick(pending, busy()) {
        PendingUiTick::Idle => {}
        PendingUiTick::Retry => {
            let _ = schedule_block(0.08, false, move || coalesced_ui_tick(pending, change));
        }
        PendingUiTick::Run => update(change),
    }
}

// Keep one completion until no nested AppKit action holds the UI. Never present an alert while it is borrowed.
fn after_ui_available(work: impl FnOnce() + Send + 'static) {
    fn ready(work: impl FnOnce() + 'static) {
        if busy() {
            let work = RefCell::new(Some(work));
            let _ = schedule_block(0.08, false, move || {
                if let Some(work) = work.take() {
                    ready(work);
                }
            });
        } else {
            work();
        }
    }
    DispatchQueue::main().exec_async(move || ready(work));
}

fn deliver(change: impl FnOnce(&mut Ui) + Send + 'static) {
    after_ui_available(move || update(|ui, _| change(ui)));
}

fn later(change: impl FnOnce(&mut Ui, MainThreadMarker) + Send + 'static) {
    DispatchQueue::main().exec_async(|| update(change));
}

/// Like `later`, for what has to work although nobody has opened the library yet.
fn opening(change: impl FnOnce(&mut Ui, MainThreadMarker) + Send + 'static) {
    DispatchQueue::main().exec_async(|| with_window(change));
}

fn with_window(change: impl FnOnce(&mut Ui, MainThreadMarker) + 'static) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if build(mtm) {
        update(change);
        return;
    }
    let change = RefCell::new(Some(change));
    let _ = schedule_block(0.08, false, move || {
        if let Some(change) = change.take() {
            with_window(change);
        }
    });
}

fn submit(work: impl FnOnce(&mut App) -> Option<Response> + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        if let Some(response) = app::with(|app| {
            let epoch = app.persistence_epoch();
            work(app).map(|response| app.persistence_reply_since(epoch, response))
        })
        .flatten()
        {
            report(&response);
        }
    });
}

static DOCK_ICON: AtomicBool = AtomicBool::new(true);

pub fn wants_dock(window_open: bool, allowed: bool) -> bool {
    return window_open && allowed;
}

pub fn show_in_dock(mtm: MainThreadMarker, visible: bool) {
    let policy = if wants_dock(visible, DOCK_ICON.load(Ordering::SeqCst)) {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    };
    let application = NSApplication::sharedApplication(mtm);
    if application.activationPolicy() != policy {
        let _ = application.setActivationPolicy(policy);
    }
}

pub fn dismiss_sheets() {
    update(|ui, _| ui.end_sheets());
}

pub fn av1_notice(titles: &[String], converting: bool) {
    let visible = UI.with_borrow(|ui| ui.as_ref().is_some_and(|ui| ui.window.isVisible()));
    if !visible {
        return;
    }
    let names = titles.iter().map(|title| trf("“%@”", &[text(title)])).collect::<Vec<_>>().join(", ");
    let next = if converting {
        "LiveWall converts it to HEVC; it plays once the conversion finishes."
    } else {
        "Click Optimize to convert it to HEVC."
    };
    let message = format!("{} {}", trf("This Mac’s chip can’t decode AV1 video: %@.", &[text(names)]), tr(next));
    queue_notice(message);
}

pub fn download_failed(reason: &str) {
    changed();
    let visible = UI.with_borrow(|ui| ui.as_ref().is_some_and(|ui| ui.window.isVisible()));
    if visible {
        queue_notice(trf("Couldn’t download the video: %@", &[text(tr_error(reason))]));
    }
}

pub fn workshop_failed(reason: &str) {
    changed();
    if UI.with_borrow(|ui| ui.as_ref().and_then(Ui::front)).is_some() {
        queue_notice(trf("Couldn’t download the wallpaper: %@", &[text(tr_error(reason))]));
    }
}

/// A wallpaper was chosen for the Lock Screen, but that keeps one of macOS.
pub fn offer_replacement() {
    DispatchQueue::main().exec_async(dialogs::offer_replacement);
}

pub fn file_failed(reason: &str) {
    tracing::warn!(%reason, "cannot copy a file for a wallpaper");
    if UI.with_borrow(|ui| ui.as_ref().and_then(Ui::front)).is_some() {
        queue_notice(trf("Couldn’t copy the file: %@", &[text(tr_error(reason))]));
    }
}

fn prioritized_reference_ids(selected: Option<ItemId>, visible: impl IntoIterator<Item = ItemId>) -> Vec<ItemId> {
    let mut known = HashSet::new();
    selected.into_iter().chain(visible).filter(|id| known.insert(*id)).take(48).collect()
}

fn countdown_delay(visible: bool, next: Option<f64>) -> Option<f64> {
    let next = next.filter(|seconds| visible && seconds.is_finite() && *seconds >= 0.0)?;
    let remainder = next % 60.0;
    // The label rounds up to whole minutes, so refresh at its next boundary.
    Some(if next < 0.2 {
        0.25
    } else if remainder < 0.05 {
        60.0
    } else {
        (remainder + 0.05).clamp(0.25, 60.0)
    })
}

fn replace_next_preview(
    displayed: &mut Option<ItemId>,
    actual: Option<ItemId>,
    visible: impl FnOnce(ItemId) -> bool,
) -> bool {
    let next = actual.filter(|id| visible(*id));
    let changed = *displayed != next;
    *displayed = next;
    changed
}

fn refresh_countdown() {
    update(|ui, _| {
        ui.countdown_ticker.take();
        if ui.seen && ui.pages.page == Page::Library {
            ui.wall.calendar_clock();
        }
        if ui.seen
            && let Some((next, waiting, preview)) =
                app::with(|app| (app.next_change(), app.playlist_waiting_video(), app.playlist_next_preview()))
        {
            let transport = ui.library.transport_available();
            ui.library.next_change = next.filter(|_| transport);
            ui.library.waiting_playlist_video = waiting && transport;
            ui.pages.player.sync_status(&ui.library);
            let visible = &ui.library.items;
            if replace_next_preview(&mut ui.library.next_playlist_item, preview.filter(|_| transport), |id| {
                visible.iter().any(|item| item.id == id)
            }) {
                // A calendar boundary may leave the current wallpaper unchanged.
                // Update only the next artwork, not the entire Library.
                ui.pages.player.sync_next(&ui.library);
                ui.update_artwork_demand();
            }
        }
        ui.tick();
    });
}

fn artwork_tick() {
    if busy() {
        let _ = schedule_block(0.08, false, artwork_tick);
        return;
    }
    ARTWORK_PENDING.store(false, Ordering::SeqCst);
    update(|ui, _| ui.hydrate_artwork());
}

// A worker slot became free, even if its item/source was unchanged.
// Refill only the currently visible reference demand; a real availability
// change has a separate coalesced projection refresh from App.
pub(crate) fn reference_slot_available() {
    if REFERENCE_REFILL_PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    DispatchQueue::main().exec_async(|| {
        coalesced_ui_tick(&REFERENCE_REFILL_PENDING, |ui, _| ui.check_visible_references());
    });
}

pub(crate) fn thumbnail_finished(
    request: crate::media::thumb::RenderRequest,
    completion: crate::media::thumb::Completion,
) {
    use crate::media::thumb::Completion;
    later(move |ui, _| {
        if !ui.seen || ui.recovery_required {
            return;
        }
        let id = request.id;
        let row = ui
            .artwork_projection
            .position(id, |i| ui.library.items.get(i).map(|row| row.id))
            .and_then(|i| ui.library.items.get(i));
        match row {
            Some(row) if row.image.is_none() && row.artwork_source().eligible() => {
                if row.artwork_source() == request.source() {
                    ui.artwork.completed(id, completion == Completion::Recheck);
                } else {
                    // A read of the current source may have seen the old UUID's
                    // worker still occupying its slot. Wake it without clearing
                    // a real failure recorded for that current revision.
                    ui.artwork.released(id, completion != Completion::Restricted);
                }
            }
            _ => ui.artwork.released(id, false),
        }
        ui.schedule_artwork();
    });
}

pub(crate) fn artwork_metrics() -> ArtworkMetrics {
    UI.with(|slot| {
        let Ok(ui) = slot.try_borrow() else { return ArtworkMetrics::default() };
        let Some(ui) = ui.as_ref() else { return ArtworkMetrics::default() };
        let mut metrics = ArtworkMetrics {
            visible: ui.seen,
            tiles: ui.wall.tile_count(),
            viewport: ui.artwork_viewport,
            demanded: ui.artwork.ids().len(),
            ..ArtworkMetrics::default()
        };
        ui.thumbs.metrics(&mut metrics);
        metrics
    })
}

pub fn changed() {
    if !PENDING.swap(true, Ordering::SeqCst) {
        DispatchQueue::main().exec_async(|| {
            if let Some(mtm) = MainThreadMarker::new().filter(|_| !built()) {
                sync_look(mtm);
            }
            coalesced_ui_tick(&PENDING, Ui::reload);
        });
    }
}

fn selected_id() -> Option<ItemId> {
    return UI.with_borrow(|ui| {
        let ui = ui.as_ref()?;
        return ui.selected.and_then(|index| ui.library.items.get(index)).map(|item| item.id);
    });
}

fn sync_inspector(ui: &Ui) {
    if let Some(item) = ui.selected.and_then(|index| ui.library.items.get(index)) {
        ui.inspector.sync(item);
    }
}

fn patch(value: Value) {
    let request = Request::SettingsSet { patch: value };
    submit(move |app| Some(app.dispatch(&request)));
}

fn send(request: &Request) {
    if let Some(response) = app::with(|app| app.dispatch(request)) {
        report(&response);
    }
}

// Delayed replies/alerts must not resurrect old private paths or consent
// after recovery invalidates their intent. Read the actual App latch, not
// the potentially stale window projection.
#[derive(Clone, Copy)]
enum NoticeState {
    Normal,
    Recovery(&'static str),
    Unavailable,
}

impl NoticeState {
    fn allows(self, message: &str) -> bool {
        match self {
            Self::Normal => true,
            Self::Recovery(warning) => warning == message,
            Self::Unavailable => false,
        }
    }
}

fn current_notice_state() -> NoticeState {
    app::with(|app| {
        let status = app.persistence_status();
        if status.recovery_required {
            NoticeState::Recovery(status.error.unwrap_or(
                "It is not certain that the change was saved. Quit and reopen LiveWall. Your files are still there.",
            ))
        } else {
            NoticeState::Normal
        }
    })
    .unwrap_or(NoticeState::Unavailable)
}

const STAGING_DENIED: &str = "This action is unavailable in the isolated update test.";

fn staging_denied() -> bool {
    if !crate::staging_active() {
        return false;
    }
    queue_notice(STAGING_DENIED.to_owned());
    true
}

pub(crate) fn queue_notice(message: String) {
    after_ui_available(move || {
        if current_notice_state().allows(&message) {
            dialogs::present_notice(&message);
        } else {
            changed();
        }
    });
}

/// A few names for a message, however many there are.
fn few(names: &[impl AsRef<str>]) -> String {
    let more = if names.len() > 5 { ", …" } else { "" };
    names.iter().take(5).map(AsRef::as_ref).collect::<Vec<_>>().join(", ") + more
}

pub(crate) fn missing_files_after_move(ids: Vec<crate::model::ItemId>) {
    DispatchQueue::main().exec_async(move || {
        if !matches!(current_notice_state(), NoticeState::Normal)
            || !UI.with_borrow(|ui| ui.as_ref().is_some_and(|ui| ui.window.isVisible()))
        {
            return;
        }
        let ids: HashSet<_> = ids.into_iter().collect();
        // Recompute visibility now, not when the operation began. Never carry private titles across a lock.
        let titles = app::with(|app| {
            app.library()
                .items
                .iter()
                .filter(|item| ids.contains(&item.id) && (!app.library().is_private(item) || app.is_unlocked()))
                .map(|item| item.title.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
        if !titles.is_empty() {
            dialogs::notice(&trf(
                "Files not found. Library entries were moved without their files: %@",
                &[text(few(&titles))],
            ));
        }
    });
}

fn report(response: &Response) {
    match &response.body {
        ResponseBody::Err(body) => {
            queue_notice(body.message.clone());
        }
        ResponseBody::Ok { data }
            if data.get("not-found").and_then(Value::as_array).is_some_and(|ids| !ids.is_empty()) =>
        {
            queue_notice("Some of these wallpapers are no longer in the library.".into());
        }
        ResponseBody::Ok { data }
            if ["retained-media", "retained-cache"]
                .iter()
                .any(|key| data.get(*key).and_then(Value::as_u64).is_some_and(|count| count > 0)) =>
        {
            queue_notice("Removed from the library, but some of the files could not be deleted.".into());
        }
        ResponseBody::Ok { .. } => {}
    }
}

pub fn focus() {
    // Resigning the field editor synchronously commits its value through another AppKit callback.
    let target = UI.with(|slot| slot.try_borrow().ok()?.as_ref().map(|ui| (ui.window.clone(), ui.wall.clone())));
    if let Some((window, wall)) = target {
        window.makeFirstResponder(Some(&wall));
    }
}

pub fn select(index: Option<usize>) {
    update(|ui, _| ui.select(index));
}

pub fn reveal(index: usize) {
    update(|ui, _| {
        ui.select(Some(index));
        ui.wall.reveal(index);
    });
}

pub fn find_in_library(index: usize) {
    update(|ui, mtm| ui.find_item(mtm, index));
}

pub fn pick_theme(index: usize) {
    later(move |ui, _| {
        if let Some((name, _)) = ui.look.themes.get(index) {
            patch(json!({ "appearance": { "theme": name } }));
        }
    });
}

pub fn toggle_play() {
    update(|ui, _| {
        ui.inspector.toggle_play();
        sync_inspector(ui);
    });
}

pub fn frame(count: isize) {
    update(|ui, _| {
        ui.inspector.frame(count);
        sync_inspector(ui);
    });
}

pub fn rebind(bind: settings::Bind, combo: Option<String>) -> Result<(), String> {
    if crate::staging_active() {
        return Err(STAGING_DENIED.to_owned());
    }
    let response = match bind {
        settings::Bind::Playlist(_) => return Err(tr("The playlist changed. Try again.")),
        settings::Bind::Action(action) => app::with(|app| app.set_hotkey(action, combo)),
        settings::Bind::Item(item) => {
            let scope = UI
                .with(|ui| {
                    ui.try_borrow().ok().and_then(|ui| {
                        let ui = ui.as_ref()?;
                        (ui.inspector.displayed_item() == Some(item)).then(|| ui.inspector.scope())
                    })
                })
                .ok_or_else(|| tr("The wallpaper changed or is no longer available. Try again."))?;
            app::with(|app| app.set_item_hotkey(item, combo.as_deref(), scope))
        }
    }
    .ok_or_else(|| "LiveWall is busy".to_string())?;
    return match response.body {
        ResponseBody::Ok { data } => {
            if let Some(moved) = data.get("moved").and_then(Value::as_str) {
                let moved = moved.to_string();
                DispatchQueue::main().exec_async(move || dialogs::notice(&moved));
            }
            Ok(())
        }
        ResponseBody::Err(body) => Err(body.message),
    };
}

/// Whether a playlist may have this shortcut. It is saved later, with the rest of the dialog.
pub fn playlist_shortcut(list: Option<PlaylistId>, combo: &str) -> Result<KeyCombo, String> {
    let checked = app::with(|app| app.playlist_shortcut(list, combo)).ok_or_else(|| "LiveWall is busy".to_string())?;
    return checked.map_err(|response| match response.body {
        ResponseBody::Err(body) => body.message,
        ResponseBody::Ok { .. } => String::new(),
    });
}

pub fn recording(on: bool) {
    // Older retries may not reverse a newer focus transition.
    static EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    fn apply(on: bool, serial: u64) {
        if EPOCH.load(Ordering::SeqCst) != serial {
            return;
        }
        if app::with(|app| app.record_hotkey(on)).is_none() {
            if UI.with(|ui| ui.try_borrow().is_ok_and(|slot| slot.is_some())) {
                let _ = schedule_block(0.08, false, move || apply(on, serial));
            }
            return;
        }
        if !on {
            deliver(|ui| {
                if let Some(settings) = &ui.settings {
                    settings.sync_shortcuts(&ui.hotkeys);
                }
                sync_inspector(ui);
            });
        }
    }
    if crate::staging_active() {
        return;
    }
    let serial = EPOCH.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
    after_ui_available(move || apply(on, serial));
}

pub fn reply(request: &Request, response: &Response, serial: Option<u64>) {
    let (request, response) = (request.clone(), response.clone());
    DispatchQueue::main().exec_async(move || {
        let notice = current_notice_state();
        if !matches!(notice, NoticeState::Normal) {
            if request.allowed_during_privacy_recovery()
                && let ResponseBody::Err(body) = &response.body
                && notice.allows(&body.message)
            {
                dialogs::notice(&body.message);
            } else {
                changed();
            }
            return;
        }
        if storage_ui::handle_reply(&request, &response) {
            return;
        }
        if matches!(request, Request::WorkshopSearch { .. }) {
            update(|ui, mtm| {
                if let Some(workshop) = &mut ui.workshop {
                    workshop.answer(
                        mtm,
                        (serial, &request),
                        &response,
                        &ui.library.steam,
                        &ui.look.colors,
                        &ui.actions,
                    );
                }
            });
            return;
        }
        if matches!(request, Request::LibraryAdd { .. }) {
            update(|ui, _| ui.awaiting = false);
        }
        if let Request::WorkshopDownload { item, .. } = &request {
            update(|ui, _| {
                if let Some(workshop) = &mut ui.workshop {
                    workshop.settle(item, Some(&response), &ui.library.steam);
                }
            });
        }
        match &response.body {
            ResponseBody::Err(body) if body.code == proto::ErrorCode::ConsentRequired => {
                dialogs::consent_sheet(&request);
            }
            ResponseBody::Err(body) => dialogs::notice(&body.message),
            ResponseBody::Ok { data } if matches!(request, Request::LibraryAdd { .. }) => {
                if let Some(message) = refusal(data) {
                    dialogs::notice(&message);
                }
            }
            ResponseBody::Ok { data } if data.get("existing") == Some(&Value::Bool(true)) => {
                dialogs::notice("This wallpaper is already in the library.");
            }
            ResponseBody::Ok { .. } => {}
        }
    });
}

fn refused(report: &Value) -> Vec<(&str, &str)> {
    let results = report.get("results").and_then(Value::as_array);
    return results
        .into_iter()
        .flatten()
        .filter_map(|result| Some((result.get("path")?.as_str()?, result.get("reason")?.as_str()?)))
        .collect();
}

fn refusal(report: &Value) -> Option<String> {
    const SHOWN: usize = 5;
    let refused = refused(report);
    let mut lines: Vec<_> = refused
        .iter()
        .take(SHOWN)
        .map(|(path, reason)| {
            let name =
                std::path::Path::new(path).file_name().map_or_else(|| (*path).into(), std::ffi::OsStr::to_string_lossy);
            // A reason may be a sentence of its own.
            trf("Couldn’t add “%@”: %@.", &[text(name), text(tr_error(reason).trim_end_matches('.'))])
        })
        .collect();
    if let Some(others) = refused.len().checked_sub(SHOWN).filter(|others| *others > 0) {
        lines.push(trf("Other files skipped: %ld.", &[Arg::Int(i64::try_from(others).unwrap_or(i64::MAX))]));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub fn open_urls(urls: &[Retained<NSURL>]) {
    if staging_denied() {
        return;
    }
    drop::open(urls);
    reopen();
}

fn env(name: &str) -> Option<String> {
    return std::env::var(name).ok().filter(|value| !value.is_empty());
}

fn initial_filter(library: &Library) -> Filter {
    let scope =
        match env("LW_UI_SCOPE").and_then(|value| value.parse::<usize>().ok()).and_then(|number| number.checked_sub(1))
        {
            Some(space) if space < library.desktops => Scope::Space(space),
            _ => Scope::All,
        };
    let folder = env("LW_UI_FOLDER").and_then(|name| library.folders.iter().position(|folder| *folder == name));
    let space = match scope {
        Scope::All => library.current,
        Scope::Space(space) => space,
    };
    return Filter {
        scope,
        folder,
        playlist: folder.is_none().then(|| library.effective_playlist(space)).flatten(),
        sort: Sort::NameAscending,
        kind: None,
        query: env("LW_UI_SEARCH").unwrap_or_default(),
        list: false,
    };
}

fn launched_as_login_item() -> bool {
    let key_prop_data = u32::from_be_bytes(*b"prdt");
    let login_item = u32::from_be_bytes(*b"lgit");
    let manager = NSAppleEventManager::sharedAppleEventManager();
    let Some(event) = manager.currentAppleEvent() else {
        return false;
    };
    let descriptor: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { objc2::msg_send![&*event, paramDescriptorForKeyword: key_prop_data] };
    return descriptor.is_some_and(|descriptor| descriptor.enumCodeValue() == login_item);
}

/// Whether the library window is there, open or closed.
fn built() -> bool {
    UI.with(|slot| slot.try_borrow().map_or(true, |slot| slot.is_some()))
}

fn library_open() -> bool {
    UI.with(|slot| slot.try_borrow().map_or(true, |slot| slot.as_ref().is_some_and(|ui| ui.window.isVisible())))
}

fn actions(mtm: MainThreadMarker) -> Retained<Actions> {
    ACTIONS.with_borrow_mut(|slot| slot.get_or_insert_with(|| Actions::new(mtm)).clone())
}

/// What the settings say about the whole app, which its menus and messages follow without a window too.
fn sync_look(mtm: MainThreadMarker) -> bool {
    app::with(|app| (app.settings().dock_icon, Look::mode(&app.settings().appearance)))
        .map(|(dock, mode)| {
            DOCK_ICON.store(dock, Ordering::SeqCst);
            windows::set_appearance(mtm, mode);
        })
        .is_some()
}

fn set_menu(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&menus::main_menu(mtm, &actions(mtm))));
}

/// What has to be there from the start. The library window is not: it takes more memory than all the rest, and
/// `LiveWall` mostly runs for the wallpaper alone.
pub fn install(mtm: MainThreadMarker) -> Result<(), String> {
    windows::application_icon(mtm);
    windows::end_typing_on_click();
    if !sync_look(mtm) {
        return Err("LiveWall engine is not installed".to_string());
    }
    set_menu(mtm);
    Ok(())
}

/// Makes the library window when it is needed for the first time. `false` if the app is busy for a moment.
fn build(mtm: MainThreadMarker) -> bool {
    if built() {
        return true;
    }
    let mut thumbs = Thumbs::default();
    let Some((mut library, values, hotkeys, appearance, location, recovery_required)) = app::with(|app| {
        let settings = app.settings();
        let home = std::env::home_dir().unwrap_or_default();
        let location = app
            .paths()
            .library_file()
            .parent()
            .map(|dir| dir.to_string_lossy().into_owned())
            .map(|text| match text.strip_prefix(&*home.to_string_lossy()) {
                Some(rest) if !home.as_os_str().is_empty() => format!("~{rest}"),
                _ => text,
            })
            .unwrap_or_default();
        return (
            view::build(app, &mut thumbs, false),
            serde_json::to_value(settings).unwrap_or(Value::Null),
            settings.hotkeys.clone(),
            settings.appearance.clone(),
            location,
            app.persistence_status().recovery_required,
        );
    }) else {
        return false;
    };
    DOCK_ICON.store(values.get("dock_icon").and_then(Value::as_bool).unwrap_or(true), Ordering::SeqCst);
    let look = Look::new(&appearance);
    windows::set_appearance(mtm, look.mode);
    let mut filter = initial_filter(&library);
    filter.list = appearance.list;

    let actions = actions(mtm);
    let pages = pages::Pages::new(mtm, &look.colors, &actions);
    let sidebar = sidebar::Sidebar::new(mtm, &look.colors, &actions);
    let wall = pages.wall.clone();
    let inspector = Inspector::new(mtm, &look.colors);
    let windows::Panes { split, inspector: inspector_item } =
        windows::panes(mtm, &sidebar.view, &pages.view, &inspector);

    let window = windows::main_window(mtm, &split);
    window.setDelegate(Some(ProtocolObject::from_ref(&*actions)));
    let toolbar = Toolbar::new(mtm, &actions);
    toolbar.search.setStringValue(&widgets::raw(&filter.query));
    window.setToolbar(Some(&toolbar.bar));
    toolbar.keep_toggles_visible();
    window.center();

    let selected = env("LW_UI_SELECT").and_then(|title| library.items.iter().position(|item| item.title == title));
    let selected = filter.visible_selection(&library.items, selected).filter(|_| !recovery_required);
    inspector_item.setCollapsed(selected.is_none());
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &actions,
            sel!(panesMoved:),
            Some(NSSplitViewDidResizeSubviewsNotification),
            Some(&split.splitView()),
        );
    }

    let artwork_projection = build_artwork_projection(false, &mut library, &mut thumbs);
    let mut ui = Ui {
        library,
        thumbs,
        artwork: artwork::Demand::default(),
        artwork_projection,
        artwork_viewport: 0,
        artwork_lifted: false,
        filter,
        look,
        selected,
        actions,
        wall,
        pages,
        sidebar,
        desk_choices: None,
        inspector,
        inspector_item,
        inspector_pane: Cell::new(InspectorPane::new(selected.is_none())),
        toolbar,
        settings: None,
        workshop: None,
        sign_in: None,
        values,
        hotkeys,
        location,
        awaiting: false,
        pending_reveal: None,
        seen: false,
        stale: true,
        recovery_required,
        ticker: None,
        countdown_ticker: None,
        cover_timer: None,
        cover_serial: 0,
        window,
    };
    ui.tick();
    UI.with_borrow_mut(|slot| *slot = Some(ui));
    true
}

pub fn launched() {
    let login = launched_as_login_item();
    let open = !login && app::with(|app| app.settings().open_library_at_launch).unwrap_or(true);
    let settings_tab = env("LW_UI_SETTINGS").and_then(|tab| tab.parse::<isize>().ok());
    if (open || settings_tab.is_some()) && MainThreadMarker::new().is_some_and(build) {
        update(|ui, mtm| {
            ui.open(mtm);
            if let Some(index) = ui.selected {
                ui.wall.reveal(index);
            }
            if let Some(tab) = settings_tab {
                ui.show_settings(mtm, Some(tab));
            }
        });
    }
    if let Some(path) = env("LW_UI_WINDOW_FILE") {
        let number = UI.with_borrow(|ui| ui.as_ref().map_or(0, |ui| ui.window.windowNumber()));
        if let Err(error) = std::fs::write(&path, number.to_string()) {
            tracing::warn!(%error, %path, "cannot write window number");
        }
    }
}

/// Something the user has to know about the start, once the windows are there.
pub fn tell(notice: &crate::Notice) {
    dialogs::tell(&notice.words(crate::i18n::table(crate::i18n::active())));
}

pub fn relocalize() {
    after_ui_available(|| {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        set_menu(mtm);
        let Some(mut old) = UI.take() else {
            return;
        };
        let visible = old.window.isVisible();
        let frame = old.window.frame();
        let settings_position = old
            .settings
            .as_ref()
            .filter(|settings| settings.window.isVisible())
            .map(|settings| (settings.tab(), settings.scroll_fraction()));
        let selected = old.selected.and_then(|index| old.library.items.get(index)).map(|item| item.id);
        let folder = old.filter.folder.and_then(|index| old.library.folder_ids.get(index)).copied();
        let playlist = old.filter.playlist;
        let (scope, sort, kind, query) = (old.filter.scope, old.filter.sort, old.filter.kind, old.filter.query.clone());
        let workshop = old.workshop.as_ref().map(workshop::Workshop::snapshot);
        old.end_sheets();
        let page = old.pages.page;
        let inspector_pane = old.inspector_pane.get();
        old.close_workshop();
        if let Some(settings) = &old.settings {
            settings.window.orderOut(None);
        }
        old.inspector.release_preview();
        old.clear_artwork_demand();
        old.window.orderOut(None);
        drop(old);
        with_window(move |ui, mtm| {
            ui.window.setFrame_display(frame, false);
            ui.filter.scope = scope;
            ui.filter.sort = sort;
            ui.filter.kind = kind;
            ui.filter.query.clone_from(&query);
            ui.toolbar.search.setStringValue(&widgets::raw(&query));
            ui.filter.folder = folder.and_then(|id| ui.library.folder_ids.iter().position(|other| *other == id));
            ui.filter.playlist = playlist.filter(|id| ui.library.playlist(*id).is_some());
            ui.selected = selected.and_then(|id| ui.library.position(id));
            ui.inspector_pane.set(inspector_pane);
            ui.inspector_item.setCollapsed(inspector_pane.collapsed());
            if let Some(snapshot) = workshop {
                ui.restore_workshop(mtm, snapshot);
            }
            ui.refresh(mtm);
            if visible {
                ui.open(mtm);
            }
            if page == Page::Stage {
                if let Some(index) = ui.selected {
                    ui.stage(mtm, index);
                }
            } else if page != Page::Library {
                ui.go(mtm, sidebar::Place::Page(page));
            }
            if let Some((tab, fraction)) = settings_position {
                ui.show_settings(mtm, Some(tab));
                ui.settings(mtm).restore_scroll(fraction);
            }
        });
    });
}

pub fn reopen() {
    opening(Ui::open);
    DispatchQueue::main().exec_async(became_active);
}

/// The user has come back to `LiveWall`.
pub fn became_active() {
    // The window comes to the front first.
    DispatchQueue::main().exec_async(|| {
        if let Some(mtm) = MainThreadMarker::new() {
            updates::show_offer(mtm);
        }
    });
}

fn window_open() -> bool {
    UI.with(|slot| slot.try_borrow().is_ok_and(|slot| slot.as_ref().is_some_and(|ui| ui.front().is_some())))
}

pub(crate) fn open_settings() {
    opening(|ui, mtm| ui.show_settings(mtm, None));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_slide_respects_reduce_motion() {
        assert_eq!(inspector_slide_duration(true).to_bits(), 0.0_f64.to_bits());
        assert!(inspector_slide_duration(false) > 0.0);
    }

    #[test]
    fn a_playlist_can_become_hidden_while_global_privacy_is_already_locked() {
        let a = uuid::Uuid::from_u128(1);
        let b = uuid::Uuid::from_u128(2);
        let replacement = uuid::Uuid::from_u128(3);
        assert!(playlist_projection_lost(false, [a, b], [b, replacement]));
        assert!(playlist_projection_lost(false, [a, b], [b]));
        assert!(!playlist_projection_lost(false, [a, b], [b, a]));
        assert!(!playlist_projection_lost(true, [a, b], [b]));
    }

    #[test]
    fn next_preview_updates_on_held_calendar_boundary_and_clears_hidden_id() {
        let a = ItemId::new_v4();
        let b = ItemId::new_v4();
        let mut displayed = Some(a);
        assert!(replace_next_preview(&mut displayed, Some(b), |_| true));
        assert_eq!(displayed, Some(b));
        assert!(!replace_next_preview(&mut displayed, Some(b), |_| true));
        assert!(replace_next_preview(&mut displayed, Some(b), |_| false));
        assert_eq!(displayed, None);
        assert!(!replace_next_preview(&mut displayed, None, |_| true));
    }

    #[test]
    fn coalesced_ui_tick_keeps_one_wake_while_busy_and_delivers_once() {
        let pending = AtomicBool::new(false);
        assert_eq!(pending_ui_tick(&pending, true), PendingUiTick::Idle);
        assert!(!pending.swap(true, Ordering::SeqCst));
        for _ in 0..10 {
            assert_eq!(pending_ui_tick(&pending, true), PendingUiTick::Retry);
            // New viewport/worker notifications coalesce into the retained wake.
            assert!(pending.swap(true, Ordering::SeqCst));
        }
        assert_eq!(pending_ui_tick(&pending, false), PendingUiTick::Run);
        assert_eq!(pending_ui_tick(&pending, false), PendingUiTick::Idle);
        assert!(!pending.swap(true, Ordering::SeqCst));
        assert_eq!(pending_ui_tick(&pending, false), PendingUiTick::Run);
        assert!(!pending.load(Ordering::SeqCst));
    }

    #[test]
    fn viewport_reference_checks_are_selected_first_deduplicated_and_bounded() {
        let selected = ItemId::from_u128(99);
        let visible = (0..1000).map(ItemId::from_u128);
        let ids = prioritized_reference_ids(Some(selected), visible);
        assert_eq!(ids.len(), 48);
        assert_eq!(ids[0], selected);
        assert_eq!(ids.iter().copied().collect::<HashSet<_>>().len(), ids.len());
        assert_eq!(prioritized_reference_ids(None, []), Vec::<ItemId>::new());
    }

    #[test]
    fn countdown_refresh_only_when_visible_and_at_real_minute_boundaries() {
        assert_eq!(countdown_delay(false, Some(90.0)), None);
        assert_eq!(countdown_delay(true, None), None);
        assert_eq!(countdown_delay(true, Some(f64::NAN)), None);
        assert_eq!(countdown_delay(true, Some(120.0)), Some(60.0));
        assert_eq!(countdown_delay(true, Some(0.01)), Some(0.25));
        assert!((countdown_delay(true, Some(90.0)).unwrap() - 30.05).abs() < 0.001);
    }

    #[test]
    fn progress_poll_only_when_a_user_can_observe_it() {
        for busy in [false, true] {
            for library in [false, true] {
                for settings in [false, true] {
                    for sign_in in [false, true] {
                        assert_eq!(
                            progress_poll_needed([library, settings, sign_in], || busy),
                            busy && (library || settings || sign_in)
                        );
                    }
                }
            }
        }
        assert!(!progress_poll_needed([false; 3], || panic!("hidden UI must not scan the items")));
    }

    #[test]
    fn dock_icon_only_while_the_library_is_open_and_allowed() {
        assert!(wants_dock(true, true));
        assert!(!wants_dock(true, false), "menu bar only, even with the library open");
        assert!(!wants_dock(false, true));
        assert!(!wants_dock(false, false));
    }

    #[test]
    fn refused_files_are_named_with_a_reason() {
        let report = json!({ "added": 1, "skipped": 2, "results": [
            { "path": "/a/good.mp4", "status": "imported", "reason": null },
            { "path": "/a/notes.txt", "status": "skipped", "reason": "unsupported format" },
            { "path": "/a/song.mp3", "status": "skipped", "reason": "unsupported format" },
        ] });
        let reason = "unsupported format";
        assert_eq!(refused(&report), [("/a/notes.txt", reason), ("/a/song.mp3", reason)]);
        assert!(refusal(&report).is_some_and(|message| message.contains("notes.txt")
            && message.contains("song.mp3")
            && !message.contains("/a/")));
        let many: Vec<_> = (0..40).map(|n| json!({ "path": format!("/a/{n}.txt"), "reason": reason })).collect();
        let message = refusal(&json!({ "results": many })).unwrap();
        assert_eq!(message.lines().count(), 6);
        assert!(message.ends_with("35."), "{message}");
        assert_eq!(refusal(&json!({ "results": [{ "path": "/a.mp4", "reason": null }] })), None);
    }

    #[test]
    fn the_dock_switch_patches_its_setting() {
        for on in [true, false] {
            match settings::change(settings::DOCK, &settings::Input::Flag(on)) {
                Some(settings::Change::Patch(patch)) => {
                    assert_eq!(patch, json!({ "dock_icon": on }));
                }
                _ => panic!("the Dock switch must patch dock_icon"),
            }
        }
    }
}

#[cfg(test)]
mod recovery_notice_tests {
    use super::*;

    #[test]
    fn delayed_private_notice_is_never_displayed_after_recovery_or_lost_authority() {
        let stale = "A previously authorized wallpaper title";
        let warning = "Recovery warning";
        assert!(NoticeState::Normal.allows(stale));
        assert!(!NoticeState::Recovery(warning).allows(stale));
        assert!(NoticeState::Recovery(warning).allows(warning));
        assert!(!NoticeState::Unavailable.allows(warning));
    }
}
