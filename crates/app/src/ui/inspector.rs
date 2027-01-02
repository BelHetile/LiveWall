pub(super) mod input;
mod lock;
pub(super) mod slider_value;

use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSControl, NSControlSize, NSEvent, NSLayoutAttribute, NSLineBreakMode, NSMenu, NSMenuItem,
    NSPopUpButton, NSScrollView, NSSegmentSwitchTracking, NSSegmentedControl, NSSlider, NSStackView,
    NSStackViewGravity, NSTextAlignment, NSView,
};
use objc2_av_foundation::{AVLayerVideoGravityResize, AVPlayerLayer, AVPlayerLooper, AVQueuePlayer};
use objc2_core_foundation::{CGFloat, CGRect};
use objc2_core_media::kCMTimeZero;
use objc2_foundation::{NSArray, NSString, NSTimer};
use objc2_quartz_core::{CALayer, kCAGravityResize};

use proto::{FillMode, Geometry};
use scene::project::{Project, Property};
use serde_json::Value;

use crate::engine::video::{moment, preview_asset, repeat};
use crate::geometry::{self, Size};
use crate::i18n::{text, tr, tr_error, trf};
use crate::model::{ItemId, ItemKind, SPEEDS};
use crate::platform::{cancel_timer, schedule_block};
use crate::ui::drop::DropView;
use crate::ui::knobs::Knobs;
use crate::ui::palette::Theme;
use crate::ui::preview_geometry::{Crop, local_playback_allowed, screen_size, source_matches};
use crate::ui::settings::{Bind, RecorderView};
use crate::ui::state::{Filter, FolderChoice, FolderDestination, Scope, TAG_RESET, folder_glyph, frame_rate, markers};
use crate::ui::toolbar::scope_menu;
use crate::ui::view::{Item, Library, Problem, Steam};
use crate::ui::wall::{TILE_ASPECT, duration, kind_name, resolution};
use crate::ui::widgets::{self, NumberField, Units, Weight};

fn retint_controls(view: &NSView, theme: &Theme) {
    for subview in view.subviews() {
        if let Some(slider) = subview.downcast_ref::<NSSlider>() {
            slider.setTrackFillColor(Some(&theme.accent));
        } else if let Some(modes) = subview.downcast_ref::<NSSegmentedControl>() {
            modes.setSelectedSegmentBezelColor(Some(&theme.accent));
        } else if let Some(button) = subview.downcast_ref::<NSButton>() {
            if button.bezelColor().is_some() {
                widgets::prominent(button, theme);
            }
        } else if let Some(line) = subview.downcast_ref::<objc2_app_kit::NSBox>()
            && line.frame().size.height <= 1.0
        {
            line.setFillColor(&theme.hairline);
        }
        retint_controls(&subview, theme);
    }
}

const WIDTH: CGFloat = 340.0;
const INSET: CGFloat = 20.0;
const PANEL_MARGIN: CGFloat = 8.0;
const PANEL_RADIUS: CGFloat = 18.0;
const PANEL_TINT: CGFloat = 0.35;
const VOLUME_WIDTH: CGFloat = 108.0;
const SLIDER_WIDTH: CGFloat = 138.0;
const VALUE_WIDTH: CGFloat = 50.0;
pub const VOLUME: isize = 1;
pub const SPEED: isize = 2;
pub const HORIZONTAL: isize = 3;
pub const VERTICAL: isize = 4;
pub const ZOOM: isize = 5;
pub const SCRUB: isize = 6;
pub const ROTATE_LEFT: isize = 7;
const ROTATE_RIGHT: isize = 8;
pub const FRAME_TO_LOCK: &str = "Set This Frame as Lock Screen";
const MODES: [&str; 5] = ["Fill", "Fit", "Stretch", "Center", "Custom"];
pub const FILLS: [FillMode; 5] = [FillMode::Fill, FillMode::Fit, FillMode::Stretch, FillMode::Center, FillMode::Custom];

#[allow(clippy::struct_excessive_bools)]
#[derive(PartialEq, Eq)]
struct Shown {
    id: ItemId,
    path: PathBuf,
    source: Option<crate::model::SourceFingerprint>,
    managed: Option<super::preview_geometry::SourceStamp>,
    source_available: bool,
    availability: crate::model::Availability,
    reference: bool,
    progress: bool,
    playable: bool,
    optimizable: bool,
    problem: Option<Problem>,
    fetching: bool,
}

fn shown_key(library: &Library, selected: Option<usize>) -> Option<Shown> {
    let item = library.items.get(selected?)?;
    let fetching = item.problem.is_some() && library.steam.fetches_files().is_some();
    let source_available = source_matches(item);
    Some(Shown {
        id: item.id,
        path: item.path.clone(),
        source: item.source_fingerprint,
        managed: (source_available && !item.reference)
            .then(|| super::preview_geometry::managed_stamp(&item.path))
            .flatten(),
        source_available,
        availability: item.availability,
        reference: item.reference,
        progress: item.progress.is_some(),
        playable: item.playable,
        optimizable: item.optimizable,
        problem: item.problem.clone(),
        fetching,
    })
}

type Offset = (Retained<NSSlider>, Retained<NumberField>);
type Clock = (Retained<NSSlider>, Retained<NumberField>, f64);

// A seek that takes longer has been lost.
const SEEK_LIMIT: Duration = Duration::from_secs(1);

struct PreviewIvars {
    media: Retained<CALayer>,
    clip: Retained<CALayer>,
    crop: Cell<Crop>,
    video: bool,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PreviewIvars]
    struct PreviewView;

    impl PreviewView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if self.ivars().video { crate::ui::toggle_play(); }
        }

        #[unsafe(method(layout))]
        fn layout(&self) {
            let () = unsafe { msg_send![super(self), layout] };
            self.redraw();
        }
    }
);

impl PreviewView {
    fn redraw(&self) {
        let ivars = self.ivars();
        ivars.crop.get().apply(&ivars.clip, &ivars.media, self.bounds().size);
    }

    fn sync(&self, item: &Item) {
        let ivars = self.ivars();
        ivars.crop.set(Crop::from_item(item, screen_size(self.mtm())));
        let available = source_matches(item);
        ivars.media.setHidden(!available);
        if !ivars.video && available {
            unsafe {
                if let Some(image) = &item.image {
                    ivars.media.setContents(Some(image));
                } else {
                    ivars.media.setContents(None);
                }
            }
        }
        self.redraw();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    View,
    Scene,
    Lock,
}

impl Tab {
    fn index(self) -> isize {
        match self {
            Self::View => 0,
            Self::Scene => 1,
            Self::Lock => 2,
        }
    }
}

struct TabViews {
    selector: Retained<NSSegmentedControl>,
    preview: Retained<NSView>,
    transport: Retained<NSStackView>,
    view: Retained<NSStackView>,
    scene: Retained<NSStackView>,
    reset_author: Retained<NSButton>,
    timed: bool,
    author: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct ProjectRevision {
    id: ItemId,
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    document: Option<std::time::SystemTime>,
    language: &'static str,
}

impl ProjectRevision {
    fn capture(item: &Item) -> Self {
        let document = item.path.join(scene::bundle::PROJECT).metadata().and_then(|meta| meta.modified()).ok();
        Self {
            id: item.id,
            path: item.path.clone(),
            modified: item.changed_at(),
            document,
            language: crate::i18n::code(),
        }
    }
}

type FolderRows = (
    Option<usize>,
    PathBuf,
    crate::model::Language,
    Vec<(crate::model::FolderId, String, Option<String>, Option<&'static str>, bool)>,
);
struct Controls {
    marker_revision: super::revisions::Revision<Vec<super::state::Marker>>,
    destination_revision: super::revisions::Revision<(super::toolbar::ScopeKey, bool)>,
    folder_revision: super::revisions::Revision<FolderRows>,
    title: Retained<objc2_app_kit::NSTextField>,
    meta: Retained<objc2_app_kit::NSTextField>,
    more: Retained<objc2_app_kit::NSTextField>,
    play: Retained<NSButton>,
    listen: Retained<NSButton>,
    time: Retained<NumberField>,
    mute: Retained<NSButton>,
    volume: Retained<NSSlider>,
    volume_value: Retained<NumberField>,
    speed: Retained<NSSlider>,
    speed_value: Retained<NumberField>,
    modes: Retained<NSSegmentedControl>,
    offsets: [Offset; 3],
    markers: Retained<NSStackView>,
    destination: Retained<NSPopUpButton>,
    both: Retained<NSButton>,
    folder: Retained<NSPopUpButton>,
    reset: Retained<NSButton>,
    recorder: Retained<RecorderView>,
    scope: Retained<NSPopUpButton>,
    scoped: Cell<Option<ItemId>>,
}

pub struct Inspector {
    pub view: Retained<NSView>,
    scroll: Retained<NSScrollView>,
    pub target: Option<Scope>,
    canvas: Retained<objc2_app_kit::NSBox>,
    panel: Retained<NSView>,
    content: Retained<NSStackView>,
    shown: Option<Shown>,
    player: Option<(Retained<AVQueuePlayer>, Retained<AVPlayerLooper>)>,
    timer: Option<Retained<NSTimer>>,
    clock: Option<Clock>,
    seeking: Cell<Option<Instant>>,
    wanted: Cell<Option<f64>>,
    playing: bool,
    seen: bool,
    listening: Option<ItemId>,
    controls: Option<Controls>,
    project: Option<(ProjectRevision, Project)>,
    knobs: Option<Knobs>,
    tab: Tab,
    tabs: Option<TabViews>,
    preview_view: Option<Retained<PreviewView>>,
    lock_panel: Option<lock::Panel>,
}

impl Drop for Inspector {
    fn drop(&mut self) {
        cancel_timer(self.timer.take());
        if let Some((player, _)) = &self.player {
            unsafe { player.pause() };
        }
    }
}

impl Inspector {
    pub fn new(mtm: MainThreadMarker, theme: &Theme) -> Self {
        let scroll = Retained::into_super(widgets::OverlayScroll::new(mtm));
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(true);
        let content = widgets::stack(mtm, &[], true, 14.0);
        content.setAlignment(NSLayoutAttribute::Leading);
        content.setEdgeInsets(widgets::insets(10.0, inset(), 20.0, inset()));
        content.setWantsLayer(true);
        let document = widgets::Flipped::new(mtm);
        document.setTranslatesAutoresizingMaskIntoConstraints(false);
        document.addSubview(&content);
        widgets::pin(&content, &document, 0.0);
        scroll.setDocumentView(Some(&document));
        let clip = scroll.contentView();
        document.leadingAnchor().constraintEqualToAnchor(&clip.leadingAnchor()).setActive(true);
        document.trailingAnchor().constraintEqualToAnchor(&clip.trailingAnchor()).setActive(true);
        document.topAnchor().constraintEqualToAnchor(&clip.topAnchor()).setActive(true);
        let view: Retained<NSView> = Retained::into_super(DropView::new(mtm));
        let canvas = widgets::card(mtm, &theme.canvas, 0.0);
        view.addSubview(&canvas);
        widgets::pin(&canvas, &view, 0.0);
        let panel = widgets::surface(mtm, &scroll, panel_radius(), &theme.chrome, Some(&panel_tint(theme)));
        view.addSubview(&panel);
        float_panel(&panel, &view);
        return Self {
            view,
            scroll,
            target: None,
            canvas,
            panel,
            content,
            shown: None,
            player: None,
            timer: None,
            clock: None,
            seeking: Cell::new(None),
            wanted: Cell::new(None),
            playing: true,
            seen: false,
            listening: None,
            controls: None,
            project: None,
            knobs: None,
            tab: Tab::View,
            tabs: None,
            preview_view: None,
            lock_panel: None,
        };
    }

    pub fn width() -> CGFloat {
        return WIDTH;
    }

    pub fn restyle(&mut self, theme: &Theme) {
        self.canvas.setFillColor(&theme.canvas);
        widgets::retint(&self.panel, &theme.chrome, Some(&panel_tint(theme)));
        if let Some(controls) = &self.controls {
            controls.marker_revision.clear();
        }
        retint_controls(&self.content, theme);
    }

    pub fn refresh(
        &mut self,
        library: &Library,
        filter: &Filter,
        theme: &Theme,
        selected: Option<usize>,
        target: &AnyObject,
    ) {
        let mtm = self.scroll.mtm();
        let key = shown_key(library, selected);
        let rebuilt = key != self.shown || (selected.is_some() && self.controls.is_none());
        if rebuilt {
            self.show(library, theme, selected, target);
        } else if let Some(item) = selected.and_then(|index| library.items.get(index))
            && item.kind.has_settings()
            && source_matches(item)
            && !self.knobs_fit(item)
        {
            self.rebuild_author(item, theme, target);
        }
        let (Some(index), Some(controls)) = (selected, &self.controls) else {
            return;
        };
        let marks = markers(library, index, filter.scope);
        controls.marker_revision.changed(marks.clone(), || {
            let views: Vec<_> = marks.iter().map(|marker| widgets::chip(mtm, marker, theme)).collect();
            let refs: Vec<&NSView> = views.iter().map(|view| &**view).collect();
            controls.markers.setViews_inGravity(&NSArray::from_slice(&refs), NSStackViewGravity::Leading);
            if rebuilt {
                controls.markers.setHidden(refs.is_empty());
            } else {
                widgets::reveal(&controls.markers, !refs.is_empty());
            }
        });
        let scope = self.target.unwrap_or(filter.scope);
        controls.destination_revision.changed(
            (super::toolbar::scope_key(library, scope), self.target.is_some()),
            || {
                let title = trf("On %@", &[text(scope.title())]);
                let menu = scope_menu(mtm, library, scope, &title, sel!(target:), target);
                if self.target.is_some() {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    menu.addItem(&widgets::menu_item(
                        mtm,
                        "Match Toolbar",
                        sel!(target:),
                        Some(target),
                        TAG_RESET,
                        None,
                    ));
                }
                controls.destination.setMenu(Some(&menu));
            },
        );
        widgets::alpha(&controls.destination, if self.target.is_some() { 1.0 } else { 0.85 });
        let folders = library
            .folder_ids
            .iter()
            .copied()
            .zip(&library.folders)
            .enumerate()
            .map(|(i, (id, name))| {
                (id, name.clone(), library.icons.get(i).cloned().flatten(), folder_glyph(library, i), library.sealed(i))
            })
            .collect();
        controls.folder_revision.changed(
            (library.items[index].folder, library.icons_dir.clone(), crate::i18n::active(), folders),
            || {
                fill_folders(&controls.folder, library, &library.items[index]);
            },
        );
        self.sync(&library.items[index]);
        self.sync_lock(library, &library.items[index]);
    }

    fn knobs_fit(&self, item: &Item) -> bool {
        let revision = ProjectRevision::capture(item);
        let Some(((_, project), knobs)) =
            self.project.as_ref().filter(|(key, _)| *key == revision).zip(self.knobs.as_ref())
        else {
            return false;
        };
        return knobs.fits(project, &item.properties);
    }

    fn project(&mut self, item: &Item) -> &Project {
        let revision = ProjectRevision::capture(item);
        if self.project.as_ref().is_none_or(|(key, _)| *key != revision) {
            let mut project = scene::bundle::cover(&item.path).unwrap_or_default().project;
            project.translate(revision.language);
            self.project = Some((revision, project));
        }
        return self.project.as_ref().map(|(_, project)| project).expect("loaded above");
    }

    pub fn property(&self, sender: &NSControl) -> Option<(ItemId, String, Value)> {
        if !self.seen || self.tab != Tab::Scene {
            return None;
        }
        let (name, value) = self.knobs.as_ref()?.read(sender)?;
        return Some((self.project.as_ref()?.0.id, name, value));
    }

    pub fn wanted(&self, sender: &NSButton) -> Option<(ItemId, &Property)> {
        if !self.seen || self.tab != Tab::Scene {
            return None;
        }
        return Some((self.project.as_ref()?.0.id, self.knobs.as_ref()?.property(sender)?));
    }

    pub fn displayed_item(&self) -> Option<ItemId> {
        self.controls.as_ref()?;
        return self.shown.as_ref().map(|shown| shown.id);
    }

    pub fn folder_control_item(&self, sender: &NSPopUpButton) -> Option<ItemId> {
        if self.tab != Tab::View || !self.seen {
            return None;
        }
        let control = &self.controls.as_ref()?.folder;
        if !std::ptr::eq(sender, &raw const **control) {
            return None;
        }
        return self.displayed_item();
    }

    pub fn view_button_item(&self, sender: &NSButton) -> Option<ItemId> {
        if self.tab != Tab::View
            || !self.seen
            || sender.isHiddenOrHasHiddenAncestor()
            || !sender.isDescendantOf(&self.content)
        {
            return None;
        }
        self.displayed_item()
    }

    pub fn adjustment_item(&self, sender: &NSControl) -> Option<ItemId> {
        if !self.seen || self.tab == Tab::Lock || (self.tab != Tab::View && sender.tag() != SCRUB) {
            return None;
        }
        let controls = self.controls.as_ref()?;
        let pair: (&NSControl, &NSControl) = match sender.tag() {
            VOLUME => (&controls.volume, &controls.volume_value),
            SPEED => (&controls.speed, &controls.speed_value),
            HORIZONTAL => (&controls.offsets[0].0, &controls.offsets[0].1),
            VERTICAL => (&controls.offsets[1].0, &controls.offsets[1].1),
            ZOOM => (&controls.offsets[2].0, &controls.offsets[2].1),
            SCRUB => {
                let (scrub, time, _) = self.clock.as_ref()?;
                (scrub, time)
            }
            _ => return None,
        };
        if !std::ptr::eq(sender, pair.0) && !std::ptr::eq(sender, pair.1) {
            return None;
        }
        return self.displayed_item();
    }

    fn leave_knobs(&mut self) {
        if self.knobs.take().is_some_and(|knobs| knobs.choosing_color()) {
            widgets::close_color_panel(self.scroll.mtm());
        }
    }

    fn clear(&mut self) {
        self.leave_knobs();
        self.tabs = None;
        self.preview_view = None;
        self.lock_panel.take();
        self.project = None;
        let views = self.content.arrangedSubviews();
        for view in (0..views.count()).map(|position| views.objectAtIndex(position)) {
            self.content.removeArrangedSubview(&view);
            view.removeFromSuperview();
        }
        cancel_timer(self.timer.take());
        self.clock = None;
        self.seeking.take();
        self.wanted.take();
        if let Some((player, _)) = self.player.take() {
            unsafe { player.pause() };
        }
        self.controls = None;
        self.playing = true;
        self.set_listening(None);
    }

    /// Closing the library releases the AV player, its looper and retained preview controls.
    /// Merely covering it still permits explicitly selected Listen playback.
    pub fn release_preview(&mut self) {
        self.set_seen(false);
        self.clear();
        self.shown = None;
        self.project = None;
    }

    pub fn expire_cover(&mut self) {
        if self.listening.is_none() {
            self.release_preview();
        }
    }

    pub fn release_thumbnail_artwork(&self) {
        if let Some(view) = &self.preview_view
            && !view.ivars().video
        {
            unsafe { view.ivars().media.setContents(None) };
        }
    }

    pub fn sync_thumbnail(&self, item: &Item) {
        if self.seen
            && self.displayed_item() == Some(item.id)
            && let Some(view) = &self.preview_view
        {
            view.sync(item);
        }
    }

    pub fn toggle_listen(&mut self, item: &Item) {
        if !local_playback_allowed() {
            return;
        }
        if self.tab == Tab::Lock || !self.seen || self.displayed_item() != Some(item.id) || self.player.is_none() {
            return;
        }
        self.set_listening(if self.listening.is_some() { None } else { Some(item.id) });
        self.sync(item);
    }

    // The preview rests while its window is closed or covered, unless somebody listens to it.
    pub fn set_seen(&mut self, seen: bool) {
        if std::mem::replace(&mut self.seen, seen) == seen {
            return;
        }
        cancel_timer(self.timer.take());
        if seen && self.tab != Tab::Lock {
            self.start_clock();
        } else if let Some(panel) = &mut self.lock_panel {
            panel.release();
        }
        if let Some((player, _)) = &self.player {
            unsafe {
                if self.playing && self.awake() && local_playback_allowed() {
                    player.play();
                } else {
                    player.pause();
                }
            }
        }
    }

    fn awake(&self) -> bool {
        return (self.seen && self.tab != Tab::Lock) || self.listening.is_some();
    }

    fn set_listening(&mut self, item: Option<ItemId>) {
        if self.listening == item {
            return;
        }
        self.listening = item;
        super::submit(move |app| {
            app.set_previewing(item);
            return None;
        });
    }

    #[allow(clippy::too_many_lines)]
    fn show(&mut self, library: &Library, theme: &Theme, selected: Option<usize>, target: &AnyObject) {
        let mtm = self.scroll.mtm();
        widgets::fade(&self.content);
        self.clear();
        self.shown = shown_key(library, selected);
        self.target = None;
        let Some(index) = selected else {
            self.empty(mtm);
            return;
        };
        let item = &library.items[index];
        let available = source_matches(item);
        let (own, page) = (item.kind.has_settings() && available, item.kind == ItemKind::Web);
        if self.tab == Tab::Scene && !own {
            self.tab = Tab::View;
        }

        let preview = self.preview(mtm, item);
        let video = self.player.is_some();
        if video {
            unsafe { preview.setMenu(Some(&frame_menu(mtm, target))) };
        }
        let play = widgets::icon_button(mtm, "pause.fill", sel!(play:), target);
        let scrub = slider(mtm, 0.0, 0.0, item.duration.max(0.01), SCRUB, theme, target);
        let time = field(mtm, SCRUB, target);
        let length = widgets::label(
            mtm,
            &format!("/ {}", duration(item.duration)),
            11.0,
            &Weight::Regular,
            &NSColor::tertiaryLabelColor(),
        );
        length.setFont(Some(&widgets::digits()));
        length.setContentCompressionResistancePriority_forOrientation(
            1000.0,
            objc2_app_kit::NSLayoutConstraintOrientation::Horizontal,
        );
        let listen = widgets::icon_button(mtm, "headphones", sel!(listen:), target);
        let transport = widgets::stack(mtm, &[&play, &scrub, &time, &length, &listen], false, 8.0);
        transport.setCustomSpacing_afterView(4.0, &time);
        transport.setHidden(!video);

        let title = widgets::raw_label(mtm, &item.title, 15.0, &Weight::Semibold, &NSColor::labelColor());
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        title.setToolTip(Some(&widgets::raw(&item.title)));
        let (primary, secondary) = facts(item);
        let meta = widgets::raw_label(mtm, &primary, 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let more = widgets::raw_label(mtm, &secondary, 11.0, &Weight::Regular, &NSColor::tertiaryLabelColor());
        let marker_stack = widgets::stack(mtm, &[], false, 5.0);
        let header = widgets::stack(mtm, &[&title, &meta, &more, &marker_stack], true, 2.0);
        header.setAlignment(NSLayoutAttribute::Leading);
        header.setCustomSpacing_afterView(4.0, &title);
        header.setCustomSpacing_afterView(8.0, &more);
        for view in [&*title, &*meta, &*more] {
            view.trailingAnchor().constraintLessThanOrEqualToAnchor(&header.trailingAnchor()).setActive(true);
        }

        let (actions, destination, both) = actions(mtm, theme, video, item, target);
        let (playback, mute, volume, volume_value, speed, speed_value) =
            playback(mtm, theme, (video || item.sound, !page), target);
        let (placement, modes, offsets) = placement(mtm, theme, target);
        let (shortcut, recorder, hotkey_scope) = shortcut(mtm, item.id, target);
        let (library_row, folder) = library_row(mtm, target);
        for tag in [ROTATE_LEFT, ROTATE_RIGHT] {
            if let Some(button) = library_row.viewWithTag(tag) {
                button.setHidden(!item.kind.turns() || item.reference);
                if let Some(button) = button.downcast_ref::<NSButton>() {
                    button.setEnabled(available && item.playable);
                }
            }
        }
        let reset = reset_button(mtm, target);

        let labels = ["View", "Settings", "Lock Screen"].map(widgets::ns);
        let selector = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_retained_slice(&labels),
                NSSegmentSwitchTracking::SelectOne,
                Some(target),
                Some(sel!(inspectorTab:)),
                mtm,
            )
        };
        selector.setSegmentDistribution(objc2_app_kit::NSSegmentDistribution::FillEqually);
        selector.setEnabled_forSegment(own, 1);
        selector.setSelectedSegment(self.tab.index());

        let mut view_sections = vec![widgets::view(&actions)];
        if video || own {
            view_sections.push(widgets::divider(mtm, theme));
            view_sections.push(widgets::view(&playback));
        }
        // A web page fills the desktop and keeps its own time.
        if !page && available {
            view_sections.push(widgets::divider(mtm, theme));
            view_sections.push(widgets::view(&placement));
        }
        view_sections.extend([
            widgets::divider(mtm, theme),
            widgets::view(&shortcut),
            widgets::divider(mtm, theme),
            widgets::view(&library_row),
            widgets::view(&reset),
        ]);
        if let Some(storage) = super::storage_ui::storage_buttons(mtm, item, target) {
            view_sections.push(storage);
        }
        let children: Vec<&NSView> = view_sections.iter().map(|view| &**view).collect();
        let view_group = aligned_group(mtm, &children);
        let scene_group = aligned_group(mtm, &[]);
        let reset_author = widgets::button(
            mtm,
            "Reset Wallpaper Settings",
            Some("arrow.counterclockwise"),
            sel!(resetAuthor:),
            target,
        );
        let lock_panel = lock::Panel::new(mtm, theme, target);

        let mut sections =
            vec![widgets::view(&selector), preview.clone(), widgets::view(&transport), widgets::view(&header)];
        sections.extend(item.problem.as_ref().map(|problem| notice(mtm, problem, &library.steam, target)));
        sections.extend([widgets::view(&view_group), widgets::view(&scene_group), widgets::view(&lock_panel.view)]);
        for view in &sections {
            self.content.addArrangedSubview(view);
            view.leadingAnchor()
                .constraintEqualToAnchor_constant(&self.content.leadingAnchor(), inset())
                .setActive(true);
            view.trailingAnchor()
                .constraintEqualToAnchor_constant(&self.content.trailingAnchor(), -inset())
                .setActive(true);
        }
        self.content.setCustomSpacing_afterView(4.0, &preview);
        self.content.setCustomSpacing_afterView(8.0, &transport);
        preview.heightAnchor().constraintEqualToAnchor_multiplier(&preview.widthAnchor(), TILE_ASPECT).setActive(true);
        self.tabs = Some(TabViews {
            selector,
            preview,
            transport,
            view: view_group,
            scene: scene_group,
            reset_author,
            timed: video,
            author: own,
        });
        self.lock_panel = Some(lock_panel);
        if own {
            self.rebuild_author(item, theme, target);
        }
        self.clock = video.then(|| ((&*scrub).into(), (&*time).into(), item.duration));
        self.apply_tab();
        time.show(0.0);
        self.controls = Some(Controls {
            marker_revision: super::revisions::Revision::default(),
            destination_revision: super::revisions::Revision::default(),
            folder_revision: super::revisions::Revision::default(),
            title,
            meta,
            more,
            play,
            listen,
            time,
            mute,
            volume,
            volume_value,
            speed,
            speed_value,
            modes,
            offsets,
            markers: marker_stack,
            destination,
            both,
            folder,
            reset,
            recorder,
            scope: hotkey_scope,
            scoped: Cell::new(None),
        });
    }

    fn rebuild_author(&mut self, item: &Item, theme: &Theme, target: &AnyObject) {
        let mtm = self.scroll.mtm();
        let Some(tabs) = &self.tabs else { return };
        let group = tabs.scene.clone();
        let reset = tabs.reset_author.clone();
        self.leave_knobs();
        for view in group.arrangedSubviews() {
            group.removeArrangedSubview(&view);
            view.removeFromSuperview();
        }
        let (knobs, section) = Knobs::new(mtm, self.project(item), &item.properties, theme, target);
        self.knobs = Some(knobs);
        if let Some(section) = section {
            add_group(&group, &section);
            add_group(&group, &reset);
        } else {
            let note = widgets::label(
                mtm,
                "This wallpaper has no settings of its own",
                12.0,
                &Weight::Regular,
                &NSColor::secondaryLabelColor(),
            );
            add_group(&group, &note);
        }
        reset.setEnabled(!item.properties.is_empty());
    }

    fn apply_tab(&mut self) {
        let Some(tabs) = &self.tabs else { return };
        tabs.selector.setSelectedSegment(self.tab.index());
        tabs.preview.setHidden(self.tab == Tab::Lock);
        tabs.transport.setHidden(self.tab == Tab::Lock || !tabs.timed);
        tabs.view.setHidden(self.tab != Tab::View);
        tabs.scene.setHidden(self.tab != Tab::Scene);
        if let Some(panel) = &mut self.lock_panel {
            panel.view.setHidden(self.tab != Tab::Lock);
            if self.tab != Tab::Lock {
                panel.release();
            }
        }
        cancel_timer(self.timer.take());
        if self.tab == Tab::Lock {
            self.set_listening(None);
            self.pause();
        } else if self.seen && local_playback_allowed() {
            self.start_clock();
            if self.playing
                && let Some((player, _)) = &self.player
            {
                unsafe { player.play() };
            }
        }
    }

    pub fn switch_tab(&mut self, sender: &NSSegmentedControl, library: &Library, item: &Item) {
        let Some(tabs) = &self.tabs else { return };
        if !self.seen || self.displayed_item() != Some(item.id) || !std::ptr::eq(sender, &raw const *tabs.selector) {
            return;
        }
        let tab = match sender.selectedSegment() {
            0 => Tab::View,
            1 if tabs.author => Tab::Scene,
            2 => Tab::Lock,
            _ => self.tab,
        };
        if tab != self.tab {
            self.tab = tab;
            self.apply_tab();
            self.sync(item);
            self.sync_lock(library, item);
        }
    }

    fn sync_lock(&mut self, library: &Library, item: &Item) {
        let time = self.time();
        if let Some(panel) = &mut self.lock_panel {
            panel.sync(library, item, self.seen && self.tab == Tab::Lock, time);
        }
    }

    pub fn lock_scrub(&mut self, sender: &NSSlider) {
        if let Some(panel) = &mut self.lock_panel {
            panel.scrub(sender);
        }
    }

    pub fn lock_sample(&mut self, sender: &NSButton) {
        if let Some(panel) = &mut self.lock_panel {
            panel.sample(sender);
        }
    }

    pub fn request_lock_frame(&mut self, generation: ItemId, time: f64) {
        if let Some(panel) = &mut self.lock_panel {
            panel.begin_candidate(generation, time);
        }
    }

    fn gif_frames_ready(&mut self, delivery: lock::GifDelivery) {
        if let Some(panel) = &mut self.lock_panel {
            panel.ready_gif(delivery);
        }
    }

    fn lock_frame_ready(&mut self, delivery: lock::Delivery) {
        if let Some(panel) = &mut self.lock_panel {
            panel.ready(delivery);
        }
    }

    pub fn choose_lock_other(&mut self, sender: &NSButton, window: &objc2_app_kit::NSWindow) {
        if let Some(panel) = &mut self.lock_panel {
            panel.choose_other(sender, window);
        }
    }

    fn finish_lock_other(&mut self, token: ItemId) -> bool {
        self.lock_panel.as_mut().is_some_and(|panel| panel.finish_other(token))
    }

    fn mark_lock_import(&self) {
        if let Some(panel) = &self.lock_panel {
            panel.mark_import();
        }
    }

    pub fn lock_is_apply(&self, sender: &NSButton) -> bool {
        self.lock_panel.as_ref().is_some_and(|panel| panel.is_apply(sender))
    }

    pub fn lock_scene_time(&mut self, sender: &objc2_app_kit::NSTextField) {
        if let Some(panel) = &mut self.lock_panel {
            panel.scene_time_changed(sender);
        }
    }

    pub fn lock_scene_generate(&mut self, sender: &NSButton) {
        if let Some(panel) = &mut self.lock_panel {
            panel.generate_scene(sender);
        }
    }

    fn scene_frame_ready(&mut self, delivery: lock::SceneDelivery) {
        if let Some(panel) = &mut self.lock_panel {
            panel.ready_scene(delivery);
        }
    }

    pub fn lock_choice(&self, sender: &NSButton) -> Option<lock::Choice> {
        self.lock_panel.as_ref()?.choice(sender)
    }

    pub fn lock_follows(&self, sender: &NSButton) -> bool {
        self.lock_panel.as_ref().is_some_and(|panel| panel.may_follow(sender))
    }

    pub fn author_reset_item(&self, sender: &NSButton) -> Option<ItemId> {
        let tabs = self.tabs.as_ref()?;
        if self.tab != Tab::Scene || !self.seen || !std::ptr::eq(sender, &raw const *tabs.reset_author) {
            return None;
        }
        self.displayed_item()
    }

    pub fn view_reset_item(&self, sender: &NSButton) -> Option<ItemId> {
        let controls = self.controls.as_ref()?;
        if self.tab != Tab::View || !self.seen || !std::ptr::eq(sender, &raw const *controls.reset) {
            return None;
        }
        self.displayed_item()
    }

    pub fn both_item(&self, sender: &NSButton) -> Option<ItemId> {
        let controls = self.controls.as_ref()?;
        if self.tab != Tab::View
            || !self.seen
            || !sender.isEnabled()
            || !std::ptr::eq(sender, &raw const *controls.both)
        {
            return None;
        }
        self.displayed_item()
    }

    pub fn fill_item(&self, sender: &NSSegmentedControl) -> Option<ItemId> {
        let controls = self.controls.as_ref()?;
        if self.tab != Tab::View || !self.seen || !std::ptr::eq(sender, &raw const *controls.modes) {
            return None;
        }
        self.displayed_item()
    }

    pub fn scope(&self) -> proto::HotkeyScope {
        return self.controls.as_ref().map_or_else(proto::HotkeyScope::default, |controls| {
            return scope_at(controls.scope.indexOfSelectedItem());
        });
    }

    fn start_clock(&mut self) {
        let Some(((player, _), (scrub, time, length))) = self.player.as_ref().zip(self.clock.clone()) else {
            return;
        };
        let player = player.clone();
        self.timer = Some(schedule_block(0.25, true, move || {
            let seconds = unsafe { player.currentTime().seconds() };
            if let Some(seconds) = lock::valid_time(seconds, length).filter(|_| !time.editing()) {
                scrub.setDoubleValue(seconds);
                time.show(seconds);
            }
        }));
    }

    pub fn sync(&self, item: &Item) {
        let Some(controls) = &self.controls else {
            return;
        };
        if let Some(view) = &self.preview_view {
            view.sync(item);
        }
        let (primary, secondary) = facts(item);
        controls.title.setStringValue(&widgets::raw(&item.title));
        controls.title.setToolTip(Some(&widgets::raw(&item.title)));
        controls.meta.setStringValue(&widgets::raw(&primary));
        controls.more.setStringValue(&widgets::raw(&secondary));
        if let Some(tabs) = &self.tabs {
            tabs.reset_author.setEnabled(!item.properties.is_empty());
        }
        if let Some(knobs) = &self.knobs {
            knobs.sync(&item.properties);
        }
        let settings = &item.settings;
        let silent = settings.muted || settings.volume <= 0.0;
        let [sound, playback] = input::transport_labels(silent, self.playing);
        widgets::set_icon(&controls.mute, sound);
        widgets::set_icon(&controls.play, playback);
        let listening = self.listening.is_some();
        let tint = if listening { NSColor::controlAccentColor() } else { NSColor::secondaryLabelColor() };
        controls.listen.setContentTintColor(Some(&tint));
        controls.listen.setToolTip(Some(&widgets::ns(if listening {
            "Stop listening; the desktop plays its own sound again"
        } else {
            "Listen to the preview; the desktop copy is muted meanwhile"
        })));
        let volume = if settings.muted { 0.0 } else { settings.volume * 100.0 };
        controls.volume.setDoubleValue(volume);
        controls.volume_value.show(volume);
        controls.speed.setDoubleValue(settings.speed);
        controls.speed_value.show(settings.speed);
        controls.modes.setSelectedSegment(fill_index(settings.mode));
        let shifts = matches!(settings.mode, FillMode::Fill | FillMode::Center | FillMode::Custom);
        let (width, height) = reach(item);
        let values = [
            (settings.x * width, width, shifts && width > 0.0),
            (settings.y * height, height, shifts && height > 0.0),
            (settings.zoom, 0.0, settings.mode == FillMode::Custom),
        ];
        for ((control, value_field), (value, span, enabled)) in controls.offsets.iter().zip(values) {
            if control.tag() != ZOOM {
                let span = if span > 0.0 { span } else { 1.0 };
                control.setMinValue(-span);
                control.setMaxValue(span);
            }
            control.setDoubleValue(value);
            control.setEnabled(enabled);
            value_field.show(value);
            value_field.setEnabled(enabled);
            widgets::alpha(value_field, if enabled { 1.0 } else { 0.4 });
        }
        controls.recorder.rebind_to(Bind::Item(item.id));
        controls.recorder.show(item.hotkey.as_ref());
        let tip = match &item.hotkey_problem {
            Some(problem) => widgets::raw(&trf("Not active: %@", &[text(tr(problem))])),
            None => widgets::ns(super::settings::RECORDER_HINT),
        };
        controls.recorder.setToolTip(Some(&tip));
        // Without a shortcut the choice is saved nowhere. It waits here for the next one.
        let another = controls.scoped.replace(Some(item.id)) != Some(item.id);
        if another || item.hotkey.is_some() {
            controls.scope.selectItemAtIndex(scope_index(item.hotkey_scope));
        }
        let available = source_matches(item);
        controls.reset.setEnabled(item.changed && available);
        controls.both.setEnabled(!crate::staging_active() && available && item.playable);
        widgets::alpha(&controls.reset, if item.changed && available { 1.0 } else { 0.45 });
        if let Some((player, _)) = &self.player {
            #[allow(clippy::cast_possible_truncation)]
            unsafe {
                player.setVolume(if settings.volume > 0.0 { settings.volume as f32 } else { 1.0 });
                player.setMuted(!listening);
                if self.playing && self.awake() && available {
                    player.setRate(settings.speed as f32);
                } else if !available {
                    player.pause();
                }
            }
        }
    }

    pub fn pause(&self) {
        if let Some((player, _)) = &self.player {
            unsafe { player.pause() };
        }
    }

    pub fn toggle_play(&mut self) {
        if !local_playback_allowed() {
            return;
        }
        if self.tab == Tab::Lock || !self.seen || self.player.is_none() {
            return;
        }
        self.playing = !self.playing;
        if let Some((player, _)) = &self.player {
            unsafe {
                if self.playing {
                    player.play();
                } else {
                    player.pause();
                }
            }
        }
    }

    pub fn frame(&mut self, count: isize) {
        if self.tab == Tab::Lock || !self.seen || !local_playback_allowed() {
            return;
        }
        let Some((player, _)) = &self.player else {
            return;
        };
        self.playing = false;
        unsafe {
            player.pause();
            if let Some(item) = player.currentItem() {
                item.stepByCount(count);
            }
        }
    }

    pub fn time(&self) -> Option<f64> {
        let (player, _) = self.player.as_ref()?;
        let item = unsafe { player.currentItem() }?;
        let seconds = unsafe { item.currentTime().seconds() };
        let length = unsafe { item.duration().seconds() };
        return lock::valid_time(seconds, length).or_else(|| seconds.is_finite().then_some(seconds));
    }

    pub fn seek(&self, seconds: f64) {
        if !local_playback_allowed() {
            return;
        }
        let length = self.clock.as_ref().map_or(0.0, |(_, _, length)| *length);
        let seconds = lock::valid_time(seconds, length).unwrap_or(0.0);
        if let Some(controls) = &self.controls {
            controls.time.show(seconds);
        }
        self.wanted.set(Some(seconds));
        if self.seeking.get().is_none_or(|since| since.elapsed() > SEEK_LIMIT) {
            self.seek_on();
        }
    }

    /// The player finishes one seek before the next one begins. A new one would cancel it, and while the slider is moved
    /// no picture would come at all.
    fn seek_on(&self) {
        let next = self.player.as_ref().zip(self.wanted.take()).and_then(|((player, _), seconds)| {
            let asset = unsafe { player.currentItem()?.asset() };
            return Some((player, moment(&asset, seconds)));
        });
        self.seeking.set(next.is_some().then(Instant::now));
        let Some((player, moment)) = next else { return };
        let done = RcBlock::new(|_finished: Bool| crate::ui::deliver(|ui| ui.inspector.seek_on()));
        unsafe {
            player.seekToTime_toleranceBefore_toleranceAfter_completionHandler(moment, kCMTimeZero, kCMTimeZero, &done);
        }
    }

    fn empty(&self, mtm: MainThreadMarker) {
        let icon = widgets::symbol_view(mtm, "sparkles.rectangle.stack", 30.0, &NSColor::tertiaryLabelColor());
        let title = widgets::label(mtm, "No Selection", 15.0, &Weight::Semibold, &NSColor::secondaryLabelColor());
        let hint = widgets::label(
            mtm,
            "Select a wallpaper to preview it and change how it plays.",
            12.0,
            &Weight::Regular,
            &NSColor::tertiaryLabelColor(),
        );
        hint.setMaximumNumberOfLines(2);
        hint.setAlignment(NSTextAlignment::Center);
        let stack = widgets::stack(mtm, &[&icon, &title, &hint], true, 8.0);
        stack.setAlignment(NSLayoutAttribute::CenterX);
        self.content.addArrangedSubview(&stack);
        stack.leadingAnchor().constraintEqualToAnchor(&self.content.leadingAnchor()).setActive(true);
        stack.trailingAnchor().constraintEqualToAnchor(&self.content.trailingAnchor()).setActive(true);
        stack.topAnchor().constraintEqualToAnchor_constant(&self.content.topAnchor(), 200.0).setActive(true);
    }

    fn preview(&mut self, mtm: MainThreadMarker, item: &Item) -> Retained<NSView> {
        let layer: Retained<CALayer> = if local_playback_allowed()
            && item.kind == ItemKind::Video
            && item.playable
            && source_matches(item)
            && let Some(asset) = preview_asset(&item.path)
        {
            let player = unsafe { AVQueuePlayer::new(mtm) };
            let looper = repeat(&player, &asset, mtm);
            unsafe { player.setMuted(true) };
            if self.seen && self.tab != Tab::Lock {
                unsafe { player.play() };
            }
            let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&player)) };
            if let Some(gravity) = unsafe { AVLayerVideoGravityResize } {
                unsafe { layer.setVideoGravity(gravity) };
            }
            self.player = Some((player, looper));
            Retained::into_super(layer)
        } else {
            let layer = CALayer::new();
            if let Some(image) = &item.image {
                unsafe { layer.setContents(Some(image)) };
            }
            layer.setContentsGravity(unsafe { kCAGravityResize });
            layer
        };
        let clip = CALayer::new();
        clip.setMasksToBounds(true);
        clip.addSublayer(&layer);
        let view = PreviewView::alloc(mtm).set_ivars(PreviewIvars {
            media: layer,
            clip,
            crop: Cell::new(Crop::from_item(item, screen_size(mtm))),
            video: self.player.is_some(),
        });
        let view: Retained<PreviewView> = unsafe { msg_send![super(view), init] };
        view.setWantsLayer(true);
        if let Some(host) = view.layer() {
            host.setCornerRadius(12.0);
            host.setMasksToBounds(true);
            host.setBorderWidth(0.5);
            widgets::border(mtm, &host, &NSColor::separatorColor());
            host.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::blackColor())));
            host.addSublayer(&view.ivars().clip);
        }
        view.redraw();
        self.preview_view = Some(view.clone());
        return Retained::into_super(view);
    }
}

fn add_group(group: &NSStackView, view: &NSView) {
    group.addArrangedSubview(view);
    view.leadingAnchor().constraintEqualToAnchor(&group.leadingAnchor()).setActive(true);
    view.trailingAnchor().constraintEqualToAnchor(&group.trailingAnchor()).setActive(true);
}

fn aligned_group(mtm: MainThreadMarker, views: &[&NSView]) -> Retained<NSStackView> {
    let group = widgets::stack(mtm, &[], true, 12.0);
    group.setAlignment(NSLayoutAttribute::Leading);
    for view in views {
        add_group(&group, view);
    }
    group
}

fn frame_menu(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.addItem(&widgets::menu_item(mtm, FRAME_TO_LOCK, sel!(lockFrame:), Some(target), 0, None));
    return menu;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MainAction {
    Apply,
    Optimize,
    Optimizing,
    Unavailable,
}

// Availability, intrinsic playback support, conversion support and active
// conversion are independent states of the underlying media.
#[allow(clippy::fn_params_excessive_bools)]
fn main_action(available: bool, playable: bool, optimizable: bool, optimizing: bool) -> MainAction {
    if !available {
        MainAction::Unavailable
    } else if playable {
        MainAction::Apply
    } else if optimizing {
        MainAction::Optimizing
    } else if optimizable {
        MainAction::Optimize
    } else {
        MainAction::Unavailable
    }
}

fn actions(
    mtm: MainThreadMarker,
    theme: &Theme,
    video: bool,
    item: &Item,
    target: &AnyObject,
) -> (Retained<NSStackView>, Retained<NSPopUpButton>, Retained<NSButton>) {
    let available = source_matches(item);
    let primary = main_action(available, item.playable, item.optimizable && !item.reference, item.progress.is_some());
    let (title, icon, action) = match primary {
        MainAction::Apply => ("Set as Wallpaper", "photo.on.rectangle", sel!(setWallpaper:)),
        MainAction::Optimize => ("Optimize", "wand.and.sparkles", sel!(optimize:)),
        MainAction::Optimizing => ("Optimizing…", "wand.and.sparkles", sel!(optimize:)),
        MainAction::Unavailable => ("Unavailable", "exclamationmark.triangle", sel!(setWallpaper:)),
    };
    let wallpaper = widgets::button(mtm, title, Some(icon), action, target);
    widgets::prominent(&wallpaper, theme);
    wallpaper.setKeyEquivalent(&widgets::ns("\r"));
    wallpaper.setEnabled(matches!(primary, MainAction::Apply | MainAction::Optimize));
    if primary == MainAction::Unavailable {
        wallpaper.setToolTip(Some(&widgets::ns("Wallpaper media is unavailable.")));
    }
    let lock = widgets::button(mtm, "Lock Screen", Some("lock"), sel!(setLock:), target);
    lock.setEnabled(available && item.playable);
    lock.setToolTip(Some(&widgets::ns(match primary {
        MainAction::Apply => "Set as Lock Screen",
        MainAction::Optimize | MainAction::Optimizing => "Optimize this wallpaper first.",
        MainAction::Unavailable => "Wallpaper media is unavailable.",
    })));
    lock.setAttributedTitle(&widgets::styled(
        "Lock Screen",
        &widgets::font(12.0, &Weight::Regular),
        &NSColor::secondaryLabelColor(),
    ));
    lock.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    lock.setContentCompressionResistancePriority_forOrientation(
        750.0,
        objc2_app_kit::NSLayoutConstraintOrientation::Horizontal,
    );
    wallpaper.setContentHuggingPriority_forOrientation(1.0, objc2_app_kit::NSLayoutConstraintOrientation::Horizontal);
    let vertical =
        wallpaper.fittingSize().width + lock.fittingSize().width + 8.0 > WIDTH - 2.0 * (INSET + PANEL_MARGIN);
    let buttons = widgets::stack(mtm, &[&wallpaper, &lock], vertical, 8.0);
    buttons.setDistribution(objc2_app_kit::NSStackViewDistribution::Fill);
    if vertical {
        for button in [&wallpaper, &lock] {
            button.widthAnchor().constraintEqualToAnchor(&buttons.widthAnchor()).setActive(true);
        }
    }
    lock.heightAnchor().constraintEqualToAnchor(&wallpaper.heightAnchor()).setActive(true);
    let destination = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, true);
    widgets::secondary(&destination);
    destination.setEnabled(available && item.playable);
    destination.setToolTip(Some(&widgets::ns("Choose a specific desktop")));
    let both = widgets::button(mtm, "Set as Wallpaper and Lock Screen", Some("link"), sel!(setBoth:), target);
    both.setEnabled(!crate::staging_active() && available && item.playable);
    let stack = widgets::stack(mtm, &[&buttons, &destination, &both], true, 8.0);
    stack.setAlignment(NSLayoutAttribute::Leading);
    buttons.leadingAnchor().constraintEqualToAnchor(&stack.leadingAnchor()).setActive(true);
    buttons.trailingAnchor().constraintEqualToAnchor(&stack.trailingAnchor()).setActive(true);
    destination.leadingAnchor().constraintEqualToAnchor(&stack.leadingAnchor()).setActive(true);
    destination.trailingAnchor().constraintEqualToAnchor(&wallpaper.trailingAnchor()).setActive(true);
    if video {
        let frame = widgets::button(mtm, "This Frame", None, sel!(lockFrame:), target);
        widgets::secondary(&frame);
        frame.setAttributedTitle(&widgets::styled(
            "This Frame",
            &widgets::font(12.0, &Weight::Regular),
            &NSColor::secondaryLabelColor(),
        ));
        frame.setToolTip(Some(&widgets::ns(FRAME_TO_LOCK)));
        frame.setImage(widgets::symbol("film", 11.0).as_deref());
        frame.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
        frame.setTranslatesAutoresizingMaskIntoConstraints(false);
        if vertical {
            stack.addArrangedSubview(&frame);
        } else {
            stack.addSubview(&frame);
            frame.leadingAnchor().constraintEqualToAnchor(&lock.leadingAnchor()).setActive(true);
            frame.trailingAnchor().constraintEqualToAnchor(&lock.trailingAnchor()).setActive(true);
            frame.centerYAnchor().constraintEqualToAnchor(&destination.centerYAnchor()).setActive(true);
        }
    }
    return (stack, destination, both);
}

type Playback = (
    Retained<NSStackView>,
    Retained<NSButton>,
    Retained<NSSlider>,
    Retained<NumberField>,
    Retained<NSSlider>,
    Retained<NumberField>,
);

fn notice(mtm: MainThreadMarker, problem: &Problem, steam: &Steam, target: &AnyObject) -> Retained<NSView> {
    let message = match problem {
        Problem::NoFiles if steam.fetches_files().is_some() => {
            tr("Downloading the Wallpaper Engine files this scene needs…")
        }
        Problem::NoFiles => tr("This scene needs files from Wallpaper Engine. Until then its preview is shown."),
        Problem::NotOptimized(reason) => trf("Couldn’t optimize this wallpaper: %@", &[text(tr_error(reason))]),
        Problem::Failed(reason) => trf("This wallpaper can’t be shown: %@", &[text(tr_error(reason))]),
    };
    let label = widgets::raw_label(mtm, &message, 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
    label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    label.setMaximumNumberOfLines(4);
    label.setPreferredMaxLayoutWidth(WIDTH - INSET * 2.0);
    let stack = widgets::stack(mtm, &[&label], true, 8.0);
    stack.setAlignment(NSLayoutAttribute::Leading);
    if *problem == Problem::NoFiles && steam.fetches_files().is_none() {
        let get = widgets::compact(mtm, "Download Files", Some(sel!(sceneFiles:)), Some(target));
        let choose = widgets::compact(mtm, "Choose Folder…", Some(sel!(chooseSceneFiles:)), Some(target));
        stack.addArrangedSubview(&widgets::stack(mtm, &[&get, &choose], false, 8.0));
    }
    return widgets::view(&stack);
}

fn playback(mtm: MainThreadMarker, theme: &Theme, (sound, pace): (bool, bool), target: &AnyObject) -> Playback {
    let mute = widgets::icon_button(mtm, "speaker.wave.2.fill", sel!(mute:), target);
    let volume = slider(mtm, 0.0, 0.0, 100.0, VOLUME, theme, target);
    volume.widthAnchor().constraintEqualToConstant(VOLUME_WIDTH).setActive(true);
    let volume_value = field(mtm, VOLUME, target);
    let volume_box = widgets::stack(mtm, &[&mute, &volume, &volume_value], false, 6.0);
    let speed = slider(mtm, 1.0, 0.25, 2.0, SPEED, theme, target);
    speed.widthAnchor().constraintEqualToConstant(SLIDER_WIDTH).setActive(true);
    let speed_value = field(mtm, SPEED, target);
    let speed_box = widgets::stack(mtm, &[&speed, &speed_value], false, 6.0);
    let volume_row = widgets::row(mtm, "Volume", &volume_box);
    let speed_row = widgets::row(mtm, "Speed", &speed_box);
    let section = widgets::section(mtm, "Playback", &[&volume_row, &speed_row]);
    volume_row.setHidden(!sound);
    speed_row.setHidden(!pace);
    return (section, mute, volume, volume_value, speed, speed_value);
}

fn placement(
    mtm: MainThreadMarker,
    theme: &Theme,
    target: &AnyObject,
) -> (Retained<NSStackView>, Retained<NSSegmentedControl>, [Offset; 3]) {
    let labels: Vec<Retained<NSString>> = MODES.iter().map(|text| widgets::ns(text)).collect();
    let modes = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&labels),
            NSSegmentSwitchTracking::SelectOne,
            Some(target),
            Some(sel!(fill:)),
            mtm,
        )
    };
    modes.setSelectedSegmentBezelColor(Some(&theme.accent));
    modes.setSegmentDistribution(objc2_app_kit::NSSegmentDistribution::FillEqually);
    modes.setFont(Some(&widgets::font(11.0, &Weight::Regular)));
    modes.setControlSize(NSControlSize::Small);
    let offsets = [
        (slider(mtm, 0.0, -100.0, 100.0, HORIZONTAL, theme, target), field(mtm, HORIZONTAL, target)),
        (slider(mtm, 0.0, -100.0, 100.0, VERTICAL, theme, target), field(mtm, VERTICAL, target)),
        (slider(mtm, 1.0, 1.0, 4.0, ZOOM, theme, target), field(mtm, ZOOM, target)),
    ];
    let rows: Vec<Retained<NSStackView>> = ["Horizontal", "Vertical", "Scale"]
        .iter()
        .zip(&offsets)
        .map(|(name, (control, value))| {
            control.widthAnchor().constraintEqualToConstant(SLIDER_WIDTH).setActive(true);
            return widgets::row(mtm, name, &widgets::stack(mtm, &[control, value], false, 6.0));
        })
        .collect();
    let gap = NSView::new(mtm);
    gap.heightAnchor().constraintEqualToConstant(2.0).setActive(true);
    let mut views: Vec<&NSView> = vec![&modes, &gap];
    views.extend(rows.iter().map(|row| &***row));
    let section = widgets::section(mtm, "Placement", &views);
    return (section, modes, offsets);
}

const SCOPES: [(proto::HotkeyScope, &str); 3] = [
    (proto::HotkeyScope::Desktop, "Desktop"),
    (proto::HotkeyScope::Lock, "Lock Screen"),
    (proto::HotkeyScope::Both, "Desktop and Lock Screen"),
];

fn scope_index(scope: proto::HotkeyScope) -> isize {
    return SCOPES
        .iter()
        .position(|(candidate, _)| *candidate == scope)
        .and_then(|index| isize::try_from(index).ok())
        .unwrap_or(0);
}

pub fn scope_at(index: isize) -> proto::HotkeyScope {
    return usize::try_from(index)
        .ok()
        .and_then(|index| SCOPES.get(index))
        .map_or_else(proto::HotkeyScope::default, |(scope, _)| *scope);
}

fn shortcut(
    mtm: MainThreadMarker,
    item: ItemId,
    target: &AnyObject,
) -> (Retained<NSStackView>, Retained<RecorderView>, Retained<NSPopUpButton>) {
    let recorder = RecorderView::new(mtm, Bind::Item(item));
    let scope = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    let titles: Vec<Retained<NSString>> = SCOPES.iter().map(|(_, title)| widgets::ns(title)).collect();
    scope.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
    scope.setControlSize(NSControlSize::Small);
    scope.setFont(Some(&widgets::font(12.0, &Weight::Regular)));
    unsafe {
        scope.setTarget(Some(target));
        scope.setAction(Some(sel!(hotkeyScope:)));
    }
    let key_row = widgets::row(mtm, "Keys", &recorder);
    let scope_row = widgets::row(mtm, "Switches", &scope);
    let section = widgets::section(mtm, "Shortcut", &[&key_row, &scope_row]);
    return (section, recorder, scope);
}

fn reset_button(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSButton> {
    let reset = widgets::button(mtm, "", Some("arrow.counterclockwise"), sel!(resetView:), target);
    let font = widgets::font(12.0, &Weight::Regular);
    reset.setAttributedTitle(&widgets::styled("Reset to Defaults", &font, &NSColor::systemRedColor()));
    reset.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
    reset.setContentTintColor(Some(&NSColor::systemRedColor()));
    reset.setToolTip(Some(&widgets::ns("Reset playback and placement for this wallpaper")));
    return reset;
}

fn library_row(mtm: MainThreadMarker, target: &AnyObject) -> (Retained<NSStackView>, Retained<NSPopUpButton>) {
    let folder = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    unsafe {
        folder.setTarget(Some(target));
        folder.setAction(Some(sel!(moveFolder:)));
    }
    if let Some(menu) = folder.menu() {
        menu.setAutoenablesItems(false);
    }
    folder.setControlSize(NSControlSize::Small);
    folder.setFont(Some(&widgets::font(12.0, &Weight::Regular)));
    folder.setContentHuggingPriority_forOrientation(1.0, objc2_app_kit::NSLayoutConstraintOrientation::Horizontal);
    let icon = widgets::symbol_view(mtm, "folder", 12.0, &NSColor::secondaryLabelColor());
    icon.setContentCompressionResistancePriority_forOrientation(
        1000.0,
        objc2_app_kit::NSLayoutConstraintOrientation::Horizontal,
    );
    let left = widgets::icon_button(mtm, "rotate.left", sel!(rotate:), target);
    left.setToolTip(Some(&widgets::ns("Rotate 90° Counterclockwise")));
    left.setTag(ROTATE_LEFT);
    let rotate = widgets::icon_button(mtm, "rotate.right", sel!(rotate:), target);
    rotate.setToolTip(Some(&widgets::ns("Rotate 90° Clockwise")));
    rotate.setTag(ROTATE_RIGHT);
    let delete = widgets::icon_button(mtm, "trash", sel!(delete:), target);
    delete.setContentTintColor(Some(&NSColor::systemRedColor()));
    delete.setToolTip(Some(&widgets::ns("Remove from Library")));
    let row = widgets::stack(mtm, &[&icon, &folder, &left, &rotate, &delete], false, 8.0);
    row.heightAnchor().constraintEqualToConstant(26.0).setActive(true);
    return (row, folder);
}

fn facts(item: &Item) -> (String, String) {
    let mut primary = vec![crate::i18n::tr(kind_name(item.kind))];
    if let Some(badge) = super::storage_ui::storage_badge(item) {
        primary.push(tr(badge));
    }
    if item.width > 0 {
        let size = format!("{} × {}", item.width, item.height);
        primary.push(match resolution(item).filter(|short| short.ends_with('p') || short == "4K") {
            Some(short) => format!("{size} ({short})"),
            None => size,
        });
    }
    if item.kind == ItemKind::Video && item.duration > 0.0 {
        primary.push(duration(item.duration));
    }
    let mut secondary: Vec<String> = Vec::new();
    secondary.extend(item.codec.as_ref().map(|codec| match codec.to_lowercase().as_str() {
        "hvc1" | "hev1" | "hevc" => "HEVC".to_string(),
        "avc1" | "avc3" | "h264" => "H.264".to_string(),
        other => other.to_uppercase(),
    }));
    if item.fps > 0.0 {
        secondary.push(frame_rate(item.fps));
    }
    if item.bytes > 0 {
        secondary.push(super::state::size_text(item.bytes));
    }
    secondary.push(trf("Added %@", &[text(crate::i18n::date(item.added))]));
    return (primary.join(" · "), secondary.join(" · "));
}

fn reach(item: &Item) -> (f64, f64) {
    let screen = MainThreadMarker::new().map_or(Size::new(1920.0, 1200.0), screen_size);
    let settings = &item.settings;
    let media = Size::new(f64::from(item.width), f64::from(item.height));
    let rect = geometry::resolve(settings.mode, Geometry { x: 0.0, y: 0.0, zoom: settings.zoom }, media, screen).rect;
    return (((rect.w - screen.w) / 2.0).max(0.0).round(), ((rect.h - screen.h) / 2.0).max(0.0).round());
}

fn fill_index(mode: FillMode) -> isize {
    return FILLS
        .iter()
        .position(|candidate| *candidate == mode)
        .and_then(|index| isize::try_from(index).ok())
        .unwrap_or(0);
}

pub fn stored(item: &Item, tag: isize, value: f64) -> f64 {
    let (width, height) = reach(item);
    let span = if tag == HORIZONTAL { width } else { height };
    return match tag {
        VOLUME => (value / 100.0).clamp(0.0, 1.0),
        SPEED => value.clamp(f64::from(*SPEEDS.start()), f64::from(*SPEEDS.end())),
        HORIZONTAL | VERTICAL if span > 0.0 => (value / span).clamp(-1.0, 1.0),
        HORIZONTAL | VERTICAL => 0.0,
        ZOOM => value.clamp(geometry::ZOOM_MIN, geometry::ZOOM_MAX),
        _ => value.max(0.0),
    };
}

fn field(mtm: MainThreadMarker, tag: isize, target: &AnyObject) -> Retained<NumberField> {
    let (step, format): (f64, fn(f64) -> String) = match tag {
        VOLUME => (5.0, |value| format!("{value:.0}%")),
        HORIZONTAL | VERTICAL => (10.0, |value| format!("{value:+.0} px")),
        SCRUB => (1.0, duration),
        _ => (0.05, |value| format!("{}×", crate::i18n::decimal(value, 2))),
    };
    let parse: fn(&str) -> Option<f64> = match tag {
        VOLUME => |s| input::number(s, "%"),
        HORIZONTAL | VERTICAL => |s| input::number(s, "px"),
        SCRUB => input::seconds,
        _ => |s| input::number(s, "×"),
    };
    return NumberField::new(mtm, Units { step, format, parse }, tag, VALUE_WIDTH, sel!(typed:), target);
}

fn fill_folders(popup: &NSPopUpButton, library: &Library, source: &Item) {
    popup.removeAllItems();
    let Some(menu) = popup.menu() else { return };
    let mtm = popup.mtm();
    let unfiled = NSMenuItem::new(mtm);
    unfiled.setTitle(&widgets::ns("Unfiled"));
    widgets::bind_folder_choice(&unfiled, FolderChoice { item: source.id, destination: FolderDestination::Unfiled });
    menu.addItem(&unfiled);
    for (index, name) in library.folders.iter().enumerate() {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&widgets::raw(name));
        let Some(folder) = library.folder_ids.get(index).copied() else { continue };
        widgets::bind_folder_choice(
            &item,
            FolderChoice { item: source.id, destination: FolderDestination::Folder(folder) },
        );
        item.setEnabled(!library.sealed(index));
        let image = (!library.sealed(index))
            .then(|| library.folder_image(index))
            .flatten()
            .or_else(|| folder_glyph(library, index).and_then(|icon| widgets::symbol(icon, 12.0)));
        if let Some(image) = image {
            item.setImage(Some(&image));
        }
        menu.addItem(&item);
    }
    popup.selectItemAtIndex(source.folder.map_or(0, |index| isize::try_from(index + 1).unwrap_or(0)));
}

fn slider(
    mtm: MainThreadMarker,
    value: f64,
    min: f64,
    max: f64,
    tag: isize,
    theme: &Theme,
    target: &AnyObject,
) -> Retained<NSSlider> {
    let action: Sel = sel!(slide:);
    let slider = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(value, min, max, Some(target), Some(action), mtm)
    };
    slider.setTrackFillColor(Some(&theme.accent));
    slider.setControlSize(NSControlSize::Small);
    slider.setTag(tag);
    return slider;
}

// With Liquid Glass the inspector floats as a glass panel over the same canvas as the wall; the content
// keeps its distance from the panel's edge, so rows stay as wide as on a flat inspector.
fn inset() -> CGFloat {
    return if widgets::liquid_glass() { INSET - PANEL_MARGIN } else { INSET };
}

fn panel_radius() -> CGFloat {
    return if widgets::liquid_glass() { PANEL_RADIUS } else { 0.0 };
}

fn panel_tint(theme: &Theme) -> Retained<NSColor> {
    return theme.chrome.colorWithAlphaComponent(PANEL_TINT);
}

fn float_panel(panel: &NSView, view: &NSView) {
    if !widgets::liquid_glass() {
        widgets::pin(panel, view, 0.0);
        return;
    }
    panel.setTranslatesAutoresizingMaskIntoConstraints(false);
    let safe = view.safeAreaLayoutGuide();
    panel.topAnchor().constraintEqualToAnchor_constant(&safe.topAnchor(), PANEL_MARGIN).setActive(true);
    panel.bottomAnchor().constraintEqualToAnchor_constant(&view.bottomAnchor(), -PANEL_MARGIN).setActive(true);
    panel.leadingAnchor().constraintEqualToAnchor_constant(&view.leadingAnchor(), PANEL_MARGIN).setActive(true);
    panel.trailingAnchor().constraintEqualToAnchor_constant(&view.trailingAnchor(), -PANEL_MARGIN).setActive(true);
}

#[cfg(test)]
mod action_tests {
    use super::*;
    #[test]
    fn unavailable_or_unoptimizable_media_has_no_active_optimize_action() {
        assert_eq!(main_action(false, true, true, false), MainAction::Unavailable);
        assert_eq!(main_action(true, false, false, false), MainAction::Unavailable);
        assert_eq!(main_action(true, false, true, false), MainAction::Optimize);
        assert_eq!(main_action(true, false, true, true), MainAction::Optimizing);
        assert_eq!(main_action(true, true, true, false), MainAction::Apply);
    }
}
