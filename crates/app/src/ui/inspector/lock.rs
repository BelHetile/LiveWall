//! Bounded, cancellable in-memory samples for the lock-screen still editor.
//! The displayed exact candidate is the only video timestamp that can be saved.

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::SystemTime;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSModalResponse, NSModalResponseCancel,
    NSModalResponseOK, NSOpenPanel, NSSlider, NSStackView, NSTextAlignment, NSTextField, NSView, NSWindow,
};
use objc2_av_foundation::{AVAssetImageGenerator, AVURLAsset};
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMTime, kCMTimeZero};
use objc2_foundation::{NSError, NSTimer};

use crate::app::{self, App};
use crate::i18n::{text, trf};
use crate::media::av::CM_TIMESCALE;
use crate::model::{ItemId, ItemKind};
use crate::platform::{cancel_timer, schedule_block};
use crate::ui::palette::Theme;
use crate::ui::view::{Item, Library, Target};
use crate::ui::wall::duration;
use crate::ui::widgets::{self, Weight};

const COUNT: usize = 5;
const MAX_CANDIDATE_PIXELS: f64 = 768.0;
const MAX_THUMB_PIXELS: f64 = 192.0;
const DEBOUNCE: f64 = 0.12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub id: ItemId,
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    source: Option<crate::model::SourceFingerprint>,
    properties: std::collections::BTreeMap<String, serde_json::Value>,
    managed: Option<super::super::preview_geometry::SourceStamp>,
    author_project: bool,
    project_stamp: Option<super::super::preview_geometry::SourceStamp>,
}

impl Revision {
    pub fn from_item(item: &Item) -> Self {
        Self {
            id: item.id,
            path: item.path.clone(),
            modified: item.changed_at(),
            source: item.source_fingerprint,
            properties: item.properties.clone(),
            managed: (!item.reference).then(|| super::super::preview_geometry::managed_stamp(&item.path)).flatten(),
            author_project: item.kind.has_settings() && item.path.is_dir(),
            project_stamp: (item.kind.has_settings() && item.path.is_dir())
                .then(|| super::super::preview_geometry::managed_stamp(&item.path.join(scene::bundle::PROJECT)))
                .flatten(),
        }
    }

    pub fn still_visible(&self, app: &App) -> bool {
        app::visible_items(app.library(), app.is_unlocked()).into_iter().any(|item| {
            item.id == self.id
                && std::path::Path::new(&item.path) == self.path
                && item.source_fingerprint().copied() == self.source
                && item.properties == self.properties
                && item.is_playable()
                && super::super::preview_geometry::model_source_matches(app, item)
        }) && self.source_unchanged()
    }

    fn source_unchanged(&self) -> bool {
        self.source.as_ref().map_or_else(
            || {
                self.managed.is_some()
                    && super::super::preview_geometry::managed_stamp(&self.path) == self.managed
                    && (!self.author_project
                        || super::super::preview_geometry::managed_stamp(&self.path.join(scene::bundle::PROJECT))
                            == self.project_stamp)
            },
            |source| crate::import::reference_matches(&self.path, source),
        )
    }
}

fn timed(kind: ItemKind, playable: bool, length: f64) -> bool {
    kind == ItemKind::Video && playable && length.is_finite() && length > 0.0
}

fn valid_time(time: f64, length: f64) -> Option<f64> {
    if !time.is_finite() || !length.is_finite() || length <= 0.0 {
        return None;
    }
    // The logical end is not a decodable frame; request just inside it.
    Some(time.clamp(0.0, (length - 1.0 / f64::from(CM_TIMESCALE)).max(0.0)))
}

fn samples(length: f64) -> [f64; COUNT] {
    [0.0, 0.25, 0.5, 0.75, 0.95].map(|fraction| valid_time(length * fraction, length).unwrap_or(0.0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Candidate,
    Thumb(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ticket {
    generation: ItemId,
    slot: Slot,
}

fn accepts(active: Option<Ticket>, received: Ticket, visible: bool, revision_matches: bool) -> bool {
    visible && revision_matches && active == Some(received)
}

pub(super) struct Frame(CFRetained<CGImage>);
// The generated image is immutable; its retained reference may travel to
// the main queue, where the associated NSImage is constructed and used.
unsafe impl Send for Frame {}

struct ResultFrame {
    time: f64,
    image: Frame,
}

pub(super) struct Delivery {
    ticket: Ticket,
    result: Option<ResultFrame>,
}

struct GifJob {
    revision: Revision,
    generation: ItemId,
}

pub(super) struct SceneDelivery {
    generation: ItemId,
    time: f32,
    result: Option<crate::engine::still::Frame>,
}

fn scene_time(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|time| time.is_finite() && *time >= 0.0 && *time <= crate::engine::scene::MAX_SNAPSHOT_TIME)
}

pub(super) struct GifDelivery {
    generation: ItemId,
    result: Option<(f64, Vec<ResultFrame>)>,
}

struct GifWork {
    pending: Option<GifJob>,
    running: bool,
}
static GIF_WORK: Mutex<GifWork> = Mutex::new(GifWork { pending: None, running: false });

fn queue_gif(job: GifJob) {
    {
        let mut work = GIF_WORK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        work.pending = Some(job);
        if work.running {
            return;
        }
        work.running = true;
    }
    // A single serial worker, with only the newest pending selection retained.
    std::thread::spawn(|| {
        loop {
            let job = {
                let mut work = GIF_WORK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(job) = work.pending.take() else {
                    work.running = false;
                    break;
                };
                job
            };
            let result = autoreleasepool(|_| {
                if !job.revision.source_unchanged() {
                    return None;
                }
                crate::engine::gif::sample_frames(&job.revision.path, COUNT, 512).map(|(length, frames)| {
                    let frames = frames
                        .into_iter()
                        .map(|(time, image)| ResultFrame { time: f64::from(time), image: Frame(image) })
                        .collect();
                    (length, frames)
                })
            });
            let result = result.filter(|_| job.revision.source_unchanged());
            let delivery = GifDelivery { generation: job.generation, result };
            DispatchQueue::main()
                .exec_async(move || crate::ui::update(|ui, _| ui.inspector.gif_frames_ready(delivery)));
        }
    });
}

fn cancel_gif(generation: ItemId) {
    let mut work = GIF_WORK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if work.pending.as_ref().is_some_and(|job| job.generation == generation) {
        work.pending = None;
    }
}

struct Thumb {
    button: Retained<NSButton>,
    time: Retained<NSTextField>,
    actual: Option<f64>,
}

pub struct Choice {
    pub revision: Revision,
    pub time: Option<f32>,
}

type OtherRevision = (Option<crate::model::LockAssignment>, u64, Option<crate::model::MediaRoot>);

struct OtherChooser {
    token: ItemId,
    panel: Retained<NSOpenPanel>,
    expected: OtherRevision,
}

pub struct Panel {
    pub view: Retained<NSStackView>,
    image: Retained<NSImageView>,
    state: Retained<NSTextField>,
    identity_warning: Retained<NSTextField>,
    kept: Retained<NSStackView>,
    help: Retained<NSTextField>,
    progress: Retained<NSTextField>,
    follow: Retained<NSButton>,
    apply: Retained<NSButton>,
    other: Retained<NSButton>,
    import_state: Retained<NSTextField>,
    chooser: Option<OtherChooser>,
    row: Retained<NSStackView>,
    scene_row: Retained<NSStackView>,
    scene_time: Retained<NSTextField>,
    scene_generate: Retained<NSButton>,
    scene_assets: Option<PathBuf>,
    slider: Retained<NSSlider>,
    time: Retained<NSTextField>,
    samples_row: Retained<NSStackView>,
    thumbs: [Thumb; COUNT],
    revision: Option<Revision>,
    kind: Option<ItemKind>,
    length: f64,
    source_duration: f64,
    gif_desired: Option<f64>,
    active: bool,
    playable: bool,
    candidate: Option<f64>,
    generation: ItemId,
    pending: Option<Ticket>,
    generator: Option<Retained<AVAssetImageGenerator>>,
    debounce: Option<Retained<NSTimer>>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.close_other();
        self.cancel();
    }
}

fn preview_controls(mtm: MainThreadMarker) -> (Retained<NSImageView>, Retained<NSStackView>) {
    let image = NSImageView::new(mtm);
    image.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    image.setWantsLayer(true);
    if let Some(layer) = image.layer() {
        layer.setMasksToBounds(true);
        layer.setCornerRadius(10.0);
        layer.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::blackColor())));
    }
    image.heightAnchor().constraintEqualToAnchor_multiplier(&image.widthAnchor(), 0.625).setActive(true);
    let illustration = widgets::label(mtm, "9:41", 27.0, &Weight::Semibold, &NSColor::secondaryLabelColor());
    let clock_note =
        widgets::label(mtm, "Clock illustration only", 10.0, &Weight::Regular, &NSColor::tertiaryLabelColor());
    let clock = widgets::stack(mtm, &[&illustration, &clock_note], true, 0.0);
    clock.setAlignment(objc2_app_kit::NSLayoutAttribute::CenterX);
    (image, clock)
}

fn sample_strip(mtm: MainThreadMarker, target: &AnyObject) -> ([Thumb; COUNT], Retained<NSStackView>) {
    let thumbs: [_; COUNT] = std::array::from_fn(|index| {
        let button = widgets::button(mtm, "Preview frame", Some("photo"), sel!(lockSample:), target);
        button.setTitle(&widgets::raw(""));
        button.setTag(isize::try_from(index).unwrap_or_default());
        button.setEnabled(false);
        button.widthAnchor().constraintEqualToConstant(48.0).setActive(true);
        button.heightAnchor().constraintEqualToConstant(34.0).setActive(true);
        let time = widgets::raw_label(mtm, "", 10.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        time.setAlignment(NSTextAlignment::Center);
        Thumb { button, time, actual: None }
    });
    let cells = thumbs.each_ref().map(|thumb| widgets::stack(mtm, &[&thumb.button, &thumb.time], true, 1.0));
    let views: Vec<&NSView> = cells.iter().map(|cell| &***cell).collect();
    let samples_row = widgets::stack(mtm, &views, false, 4.0);
    (thumbs, samples_row)
}

fn wrapped(mtm: MainThreadMarker, text: &str, weight: &Weight, color: &NSColor) -> Retained<NSTextField> {
    let label = widgets::label(mtm, text, 11.0, weight, color);
    label.setMaximumNumberOfLines(0);
    label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    label
}

/// Shown while the Lock Screen keeps a wallpaper of macOS.
fn kept_wallpaper(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSStackView> {
    let note = "The Lock Screen keeps the macOS wallpaper: macOS does not say which one it is, so LiveWall could not bring it back. If you replace it, the desktop gets the standard macOS picture when LiveWall quits.";
    let note = wrapped(mtm, note, &Weight::Regular, &NSColor::secondaryLabelColor());
    let replace = widgets::button(mtm, "Replace macOS Wallpaper", Some("photo"), sel!(replaceSystemWallpaper:), target);
    let kept = widgets::stack(mtm, &[&note, &replace], true, 6.0);
    kept.setAlignment(objc2_app_kit::NSLayoutAttribute::Leading);
    note.widthAnchor().constraintEqualToAnchor(&kept.widthAnchor()).setActive(true);
    kept.setHidden(true);
    kept
}

impl Panel {
    pub fn new(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject) -> Self {
        let state = widgets::label(mtm, "", 13.0, &Weight::Semibold, &NSColor::labelColor());
        let identity_warning = wrapped(mtm, "", &Weight::Medium, &NSColor::systemOrangeColor());
        identity_warning.setHidden(true);
        let kept = kept_wallpaper(mtm, target);
        let (image, clock) = preview_controls(mtm);
        let help = wrapped(mtm, "", &Weight::Regular, &NSColor::secondaryLabelColor());
        let progress = widgets::label(mtm, "", 11.0, &Weight::Medium, &NSColor::secondaryLabelColor());
        progress.setMaximumNumberOfLines(2);
        let follow = widgets::button(mtm, "Follow Desktop Preview", Some("link"), sel!(lockFollowSelected:), target);
        let apply = widgets::button(mtm, "Save Preview Frame", Some("lock"), sel!(lockApply:), target);
        widgets::prominent(&apply, theme);
        let other = widgets::button(mtm, "Choose Other Image…", Some("photo.badge.plus"), sel!(lockOther:), target);
        let import_state = widgets::label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        import_state.setHidden(true);
        let slider = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                0.0,
                0.0,
                1.0,
                Some(target),
                Some(sel!(lockScrub:)),
                mtm,
            )
        };
        slider.setContinuous(true);
        slider.setTrackFillColor(Some(&theme.accent));
        let time = widgets::raw_label(mtm, "", 11.0, &Weight::Medium, &NSColor::secondaryLabelColor());
        time.setFont(Some(&widgets::digits()));
        let row = widgets::stack(mtm, &[&slider, &time], false, 6.0);
        let scene_time = widgets::input(mtm, "Seconds", 75.0);
        unsafe {
            scene_time.setTarget(Some(target));
            scene_time.setAction(Some(sel!(lockSceneTime:)));
        }
        let scene_generate =
            widgets::button(mtm, "Generate Still", Some("photo.badge.plus"), sel!(lockSceneGenerate:), target);
        let scene_row = widgets::stack(mtm, &[&scene_time, &scene_generate], false, 5.0);
        let (thumbs, samples_row) = sample_strip(mtm, target);
        let actions = widgets::stack(mtm, &[&follow, &apply], false, 6.0);
        let view = widgets::stack(
            mtm,
            &[
                &state,
                &identity_warning,
                &kept,
                &image,
                &clock,
                &help,
                &row,
                &samples_row,
                &scene_row,
                &progress,
                &actions,
                &other,
                &import_state,
            ],
            true,
            7.0,
        );
        view.setAlignment(objc2_app_kit::NSLayoutAttribute::Leading);
        for child in [&*image as &NSView, &identity_warning, &kept, &help, &row, &progress] {
            child.leadingAnchor().constraintEqualToAnchor(&view.leadingAnchor()).setActive(true);
            child.trailingAnchor().constraintEqualToAnchor(&view.trailingAnchor()).setActive(true);
        }
        view.setHidden(true);
        Self {
            view,
            image,
            state,
            identity_warning,
            kept,
            help,
            progress,
            follow,
            apply,
            other,
            import_state,
            chooser: None,
            row,
            scene_row,
            scene_time,
            scene_generate,
            scene_assets: None,
            slider,
            time,
            samples_row,
            thumbs,
            revision: None,
            kind: None,
            length: 0.0,
            source_duration: 0.0,
            gif_desired: None,
            active: false,
            playable: false,
            candidate: None,
            generation: ItemId::new_v4(),
            pending: None,
            generator: None,
            debounce: None,
        }
    }

    fn cancel(&mut self) {
        cancel_timer(self.debounce.take());
        cancel_gif(self.generation);
        crate::engine::still::cancel_scene_preview(self.generation);
        self.generation = ItemId::new_v4();
        self.pending = None;
        if let Some(generator) = self.generator.take() {
            unsafe { generator.cancelAllCGImageGeneration() };
        }
    }

    // Clear all rendered data, including thumbnail button images, on hide,
    // revision change or privacy redaction. Nothing is written to disk.
    pub fn release(&mut self) {
        self.close_other();
        self.cancel();
        self.active = false;
        self.revision = None;
        self.kind = None;
        self.length = 0.0;
        self.source_duration = 0.0;
        self.gif_desired = None;
        self.scene_assets = None;
        self.scene_generate.setEnabled(false);
        self.playable = false;
        self.candidate = None;
        self.image.setImage(None);
        self.progress.setStringValue(&widgets::raw(""));
        self.state.setStringValue(&widgets::raw(""));
        self.identity_warning.setStringValue(&widgets::raw(""));
        self.identity_warning.setToolTip(None);
        self.identity_warning.setHidden(true);
        self.kept.setHidden(true);
        self.help.setStringValue(&widgets::raw(""));
        self.time.setStringValue(&widgets::raw(""));
        for thumb in &mut self.thumbs {
            thumb.actual = None;
            thumb.button.setImage(widgets::symbol("photo", 12.0).as_deref());
            thumb.button.setEnabled(false);
            thumb.time.setStringValue(&widgets::raw(""));
        }
        self.apply.setEnabled(false);
        self.follow.setEnabled(false);
        self.other.setEnabled(false);
        self.import_state.setHidden(true);
    }

    fn sync_identity_warning(&self) {
        let warning = app::with(|app| app.desktop_identity_warning()).flatten();
        let message = warning.map_or_else(
            || crate::i18n::tr(super::super::state::NATIVE_LOCK_UNAVAILABLE),
            |warning| {
                format!(
                    "{}\n{}",
                    crate::i18n::tr(super::super::state::NATIVE_LOCK_UNAVAILABLE),
                    crate::i18n::tr(warning)
                )
            },
        );
        let text = widgets::raw(&message);
        self.identity_warning.setStringValue(&text);
        self.identity_warning.setToolTip(Some(&text));
        self.identity_warning.setHidden(false);
        self.kept.setHidden(!app::with(|app| app.keeps_macos_wallpaper()).unwrap_or(false));
    }

    pub fn sync(&mut self, library: &Library, item: &Item, active: bool, current_time: Option<f64>) {
        if crate::staging_active() {
            self.release();
            if active {
                self.image.setImage(item.image.as_deref());
                self.state.setStringValue(&widgets::ns(crate::ui::STAGING_DENIED));
                self.help.setStringValue(&widgets::ns(crate::ui::STAGING_DENIED));
            }
            return;
        }
        if !active {
            if self.active {
                self.release();
            }
            return;
        }
        let safe = super::super::preview_geometry::source_matches(item);
        let revision = safe.then(|| Revision::from_item(item));
        let safe =
            revision.as_ref().is_some_and(|revision| app::with(|app| revision.still_visible(app)).unwrap_or(false));
        if !safe {
            self.release();
            self.sync_identity_warning();
            let busy = app::with(|app| app.storage_busy()).unwrap_or(false);
            self.help.setStringValue(&widgets::ns(if busy {
                "Storage migration is in progress."
            } else {
                "Wallpaper media is unavailable."
            }));
            return;
        }
        let Some(revision) = revision else { return };
        let real_timed = timed(item.kind, item.playable, item.duration);
        let assets = (item.kind == ItemKind::Scene).then(|| app::with(|app| app.scene_files()).flatten()).flatten();
        let changed = self.revision.as_ref() != Some(&revision)
            || self.kind != Some(item.kind)
            || self.playable != item.playable
            || self.source_duration.to_bits() != item.duration.to_bits()
            || self.scene_assets != assets;
        self.follow.setEnabled(library.lock_explicit);
        let state = if !library.lock_explicit {
            "Local Lock preview follows the desktop"
        } else if library.lock.is_none() {
            "Saved private Lock preview"
        } else if library.shown(Target::Lock).is_some_and(|index| library.items[index].id == item.id) {
            "This wallpaper is saved as the local Lock preview"
        } else {
            "Saved local Lock preview"
        };
        if !changed && self.active {
            self.sync_other(library, item);
            self.state.setStringValue(&widgets::ns(state));
            self.sync_identity_warning();
            if !real_timed && !matches!(item.kind, ItemKind::Gif | ItemKind::Scene) {
                self.image.setImage(item.image.as_deref());
            }
            return;
        }
        self.release();
        self.active = true;
        self.revision = Some(revision);
        self.kind = Some(item.kind);
        self.length = item.duration;
        self.source_duration = item.duration;
        self.scene_assets = assets;
        self.playable = item.playable;
        self.state.setStringValue(&widgets::ns(state));
        self.sync_identity_warning();
        self.follow.setEnabled(library.lock_explicit);
        self.sync_other(library, item);
        self.row.setHidden(!real_timed);
        let gif = item.kind == ItemKind::Gif && item.playable;
        self.samples_row.setHidden(!real_timed && !gif);
        self.scene_row.setHidden(item.kind != ItemKind::Scene);
        self.scene_generate.setEnabled(item.playable && self.scene_assets.is_some());
        self.image.setImage(item.image.as_deref());
        self.help.setStringValue(&widgets::ns(match item.kind {
            ItemKind::Video if real_timed => "Choose a video frame for the local Lock preview.",
            ItemKind::Video => "Video frame selection is unavailable for this wallpaper.",
            ItemKind::Image => "Use this image for the local Lock preview.",
            ItemKind::Gif => "Choose a sampled GIF frame for the local Lock preview.",
            ItemKind::Scene if self.scene_assets.is_some() => {
                "Author preview until generated. Enter 0–116 seconds and generate an actual scene still."
            }
            ItemKind::Scene => "Scene assets are unavailable. A local preview frame cannot be generated.",
            ItemKind::Web => "Author image preview only. This does not assign a macOS Lock Screen.",
        }));
        self.apply.setEnabled(item.playable && !matches!(item.kind, ItemKind::Video | ItemKind::Gif | ItemKind::Scene));
        self.initial_samples(library, item, current_time, real_timed, gif);
    }

    fn initial_samples(
        &mut self,
        library: &Library,
        item: &Item,
        current_time: Option<f64>,
        real_timed: bool,
        gif: bool,
    ) {
        if real_timed {
            let assigned = library
                .lock
                .as_ref()
                .filter(|_| library.shown(Target::Lock).is_some_and(|index| library.items[index].id == item.id))
                .map(|lock| lock.time);
            let desired = valid_time(assigned.or(current_time).unwrap_or(0.0), item.duration).unwrap_or(0.0);
            self.slider.setMaxValue(valid_time(item.duration, item.duration).unwrap_or(0.0));
            self.slider.setDoubleValue(desired);
            for (thumb, seconds) in self.thumbs.iter().zip(samples(item.duration)) {
                thumb.time.setStringValue(&widgets::raw(&duration(seconds)));
            }
            self.request_candidate(desired);
        } else if item.kind == ItemKind::Scene {
            let time = library
                .lock
                .as_ref()
                .filter(|_| library.shown(Target::Lock).is_some_and(|index| library.items[index].id == item.id))
                .map_or(0.0, |lock| lock.time);
            self.scene_time.setStringValue(&widgets::raw(&format!("{time:.2}")));
        } else if gif {
            self.gif_desired = library
                .lock
                .as_ref()
                .filter(|_| library.shown(Target::Lock).is_some_and(|index| library.items[index].id == item.id))
                .map(|lock| lock.time);
            self.progress.setStringValue(&widgets::ns("Sampling GIF frames…"));
            if let Some(revision) = self.revision.clone() {
                queue_gif(GifJob { revision, generation: self.generation });
            }
        }
    }

    fn close_other(&mut self) {
        if let Some(chooser) = self.chooser.take()
            && let Some(parent) = chooser.panel.sheetParent()
        {
            parent.endSheet_returnCode(&chooser.panel, NSModalResponseCancel);
        }
    }

    fn sync_other(&mut self, library: &Library, item: &Item) {
        let private = item.folder.and_then(|folder| library.locks.get(folder)).is_some_and(|lock| lock.locked);
        let state = app::with(|app| (app.lock_image_revision(), app.lock_image_pending()));
        let pending = state.as_ref().is_some_and(|(_, pending)| *pending);
        if self
            .chooser
            .as_ref()
            .is_some_and(|chooser| state.as_ref().is_none_or(|(revision, _)| *revision != chooser.expected))
        {
            self.close_other();
        }
        self.other.setEnabled(!private && !pending && state.is_some());
        self.other.setToolTip(Some(&widgets::ns(if private {
            "Choose Other Image from a public wallpaper to add a public managed copy."
        } else {
            "A managed copy is added to the public library and saved as the local Lock preview. macOS is not changed."
        })));
        self.import_state.setHidden(!pending);
        if pending {
            self.import_state.setStringValue(&widgets::ns("Importing image…"));
        } else {
            self.import_state.setStringValue(&widgets::raw(""));
        }
    }

    pub fn choose_other(&mut self, sender: &NSButton, window: &NSWindow) {
        if crate::ui::staging_denied() {
            return;
        }
        if !self.active
            || !self.other.isEnabled()
            || self.chooser.is_some()
            || window.attachedSheet().is_some()
            || !std::ptr::eq(sender, &raw const *self.other)
        {
            return;
        }
        let Some(revision) = self.revision.clone() else { return };
        let Some(expected) = app::with(|app| {
            (revision.still_visible(app) && !app.library().is_private_id(revision.id) && !app.lock_image_pending())
                .then(|| app.lock_image_revision())
        })
        .flatten() else {
            return;
        };
        let mtm = self.view.mtm();
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseDirectories(false);
        panel.setCanChooseFiles(true);
        panel.setAllowsMultipleSelection(false);
        panel.setCanCreateDirectories(false);
        panel.setResolvesAliases(false);
        panel.setMessage(Some(&widgets::ns(
            "A managed copy is added to the public library and saved as the local Lock preview. macOS is not changed.",
        )));
        panel.setPrompt(Some(&widgets::ns("Choose")));
        let token = ItemId::new_v4();
        self.chooser = Some(OtherChooser { token, panel: panel.clone(), expected: expected.clone() });
        let chosen = panel.clone();
        let block = RcBlock::new(move |response: NSModalResponse| {
            let path = (response == NSModalResponseOK)
                .then(|| chosen.URL().and_then(|url| url.path()))
                .flatten()
                .map(|path| path.to_string());
            let revision = revision.clone();
            let expected = expected.clone();
            crate::ui::later(move |ui, _| {
                if !ui.inspector.finish_lock_other(token) {
                    return;
                }
                let Some(path) = path else { return };
                if !ui.seen
                    || ui.pages.page != super::super::state::Page::Library
                    || ui.visible_selection(ui.library.position(revision.id)).is_none()
                    || ui
                        .selected
                        .and_then(|index| ui.library.items.get(index))
                        .is_none_or(|item| item.id != revision.id)
                {
                    return;
                }
                if let Some(response) = app::with(|app| {
                    if app.lock_image_revision() != expected
                        || !revision.still_visible(app)
                        || app.library().is_private_id(revision.id)
                    {
                        return proto::Response::err(
                            proto::ErrorCode::Invalid,
                            "Lock screen selection changed; import cancelled.",
                        );
                    }
                    app.import_local_lock_preview_image(path)
                }) {
                    crate::ui::report(&response);
                    if matches!(response.body, proto::ResponseBody::Ok { .. }) {
                        ui.inspector.mark_lock_import();
                    }
                }
            });
        });
        panel.beginSheetModalForWindow_completionHandler(window, &block);
    }

    pub fn finish_other(&mut self, token: ItemId) -> bool {
        if self.active && self.chooser.as_ref().is_some_and(|chooser| chooser.token == token) {
            self.chooser = None;
            true
        } else {
            false
        }
    }

    pub fn mark_import(&self) {
        self.other.setEnabled(false);
        self.import_state.setHidden(false);
        self.import_state.setStringValue(&widgets::ns("Importing image…"));
    }

    fn request_candidate(&mut self, time: f64) {
        let Some(time) = valid_time(time, self.length) else { return };
        self.cancel();
        self.candidate = None;
        self.apply.setEnabled(false);
        self.slider.setDoubleValue(time);
        self.time.setStringValue(&widgets::raw(&duration(time)));
        self.progress.setStringValue(&widgets::ns("Sampling frame…"));
        let generation = self.generation;
        self.debounce = Some(schedule_block(DEBOUNCE, false, move || {
            crate::ui::update(|ui, _| ui.inspector.request_lock_frame(generation, time));
        }));
    }

    pub fn scrub(&mut self, sender: &NSSlider) {
        if self.active && self.kind == Some(ItemKind::Video) && std::ptr::eq(sender, &raw const *self.slider) {
            self.request_candidate(sender.doubleValue());
        }
    }

    pub fn sample(&mut self, sender: &NSButton) {
        if !self.active {
            return;
        }
        let Some(thumb) = self.thumbs.get(usize::try_from(sender.tag()).unwrap_or(usize::MAX)) else { return };
        if std::ptr::eq(sender, &raw const *thumb.button)
            && let Some(time) = thumb.actual
        {
            if self.kind == Some(ItemKind::Gif) {
                if let Some(image) = thumb.button.image() {
                    self.image.setImage(Some(&image));
                    self.candidate = Some(time);
                    self.progress.setStringValue(&widgets::raw(&trf("Still at %@", &[text(duration(time))])));
                    self.apply.setEnabled(true);
                }
            } else {
                self.request_candidate(time);
            }
        }
    }

    pub fn choice(&self, sender: &NSButton) -> Option<Choice> {
        if !self.active || !self.playable || !std::ptr::eq(sender, &raw const *self.apply) {
            return None;
        }
        let revision = self.revision.clone()?;
        #[allow(clippy::cast_possible_truncation)]
        let time = match self.kind? {
            ItemKind::Video | ItemKind::Gif => Some(self.candidate? as f32),
            ItemKind::Image => Some(0.0),
            ItemKind::Scene => {
                let chosen = self.candidate? as f32;
                if scene_time(&self.scene_time.stringValue().to_string())?.to_bits() != chosen.to_bits()
                    || app::with(|app| app.scene_files()).flatten() != self.scene_assets
                {
                    return None;
                }
                Some(chosen)
            }
            ItemKind::Web => None,
        };
        Some(Choice { revision, time })
    }

    pub fn is_apply(&self, sender: &NSButton) -> bool {
        self.active && std::ptr::eq(sender, &raw const *self.apply)
    }

    pub fn scene_time_changed(&mut self, sender: &NSTextField) {
        if self.active && self.kind == Some(ItemKind::Scene) && std::ptr::eq(sender, &raw const *self.scene_time) {
            let matches = scene_time(&sender.stringValue().to_string())
                .map(f64::from)
                .zip(self.candidate)
                .is_some_and(|(requested, known)| requested.to_bits() == known.to_bits());
            if !matches {
                self.cancel();
                self.candidate = None;
                self.image.setImage(None);
                self.apply.setEnabled(false);
                self.scene_generate.setEnabled(self.playable && self.scene_assets.is_some());
                self.progress
                    .setStringValue(&widgets::ns("Generate a still at the requested time before saving the preview."));
            }
        }
    }

    pub fn generate_scene(&mut self, sender: &NSButton) {
        if crate::ui::staging_denied() {
            return;
        }
        if !self.active || self.kind != Some(ItemKind::Scene) || !std::ptr::eq(sender, &raw const *self.scene_generate)
        {
            return;
        }
        let Some(time) = scene_time(&self.scene_time.stringValue().to_string()) else {
            self.progress.setStringValue(&widgets::ns("Enter a scene time from 0 to 116 seconds."));
            return;
        };
        let Some(revision) = self.revision.as_ref() else { return };
        let Some((setup, source)) = app::with(|app| {
            if !revision.still_visible(app) {
                return None;
            }
            let assets = app.scene_files()?;
            if self.scene_assets.as_ref() != Some(&assets) {
                return None;
            }
            let item =
                app::visible_items(app.library(), app.is_unlocked()).into_iter().find(|item| item.id == revision.id)?;
            let source = crate::engine::source::Source::capture(app.paths(), item, app.library().visibility(item))?;
            Some((crate::engine::scene::setup(item, Some(&assets)), source))
        })
        .flatten() else {
            return;
        };
        self.cancel();
        self.candidate = None;
        self.apply.setEnabled(false);
        self.scene_generate.setEnabled(false);
        self.progress.setStringValue(&widgets::ns("Generating scene still…"));
        let generation = self.generation;
        if !crate::engine::still::request_scene_preview(generation, setup, source, time, 768, move |result| {
            let delivery = SceneDelivery { generation, time, result };
            DispatchQueue::main()
                .exec_async(move || crate::ui::update(|ui, _| ui.inspector.scene_frame_ready(delivery)));
        }) {
            self.scene_generate.setEnabled(true);
            self.progress.setStringValue(&widgets::ns("Could not generate the scene still. Try again."));
        }
    }

    pub(super) fn ready_scene(&mut self, delivery: SceneDelivery) {
        if self.generation != delivery.generation || !self.active || self.kind != Some(ItemKind::Scene) {
            return;
        }
        let matching = self.revision.as_ref().is_some_and(|revision| {
            app::with(|app| revision.still_visible(app) && app.scene_files() == self.scene_assets).unwrap_or(false)
        });
        if !matching {
            self.release();
            return;
        }
        self.scene_generate.setEnabled(true);
        if scene_time(&self.scene_time.stringValue().to_string())
            .is_none_or(|time| time.to_bits() != delivery.time.to_bits())
        {
            self.progress
                .setStringValue(&widgets::ns("Generate a still at the requested time before saving the preview."));
            return;
        }
        if let Some(frame) = delivery.result {
            let image = NSImage::initWithCGImage_size(NSImage::alloc(), &frame.into_image(), CGSize::ZERO);
            self.image.setImage(Some(&image));
            self.candidate = Some(f64::from(delivery.time));
            self.progress
                .setStringValue(&widgets::raw(&trf("Still at %@", &[text(duration(f64::from(delivery.time)))])));
            self.apply.setEnabled(true);
        } else {
            self.image.setImage(None);
            self.candidate = None;
            self.apply.setEnabled(false);
            self.progress.setStringValue(&widgets::ns("Could not generate the scene still. Try again."));
        }
    }

    pub fn may_follow(&self, sender: &NSButton) -> bool {
        self.active && std::ptr::eq(sender, &raw const *self.follow) && self.follow.isEnabled()
    }

    pub fn begin_candidate(&mut self, generation: ItemId, time: f64) {
        if self.generation != generation {
            return;
        }
        self.debounce.take();
        if self.active && self.revision.is_some() && self.kind == Some(ItemKind::Video) {
            self.begin(Slot::Candidate, time);
        }
    }

    fn begin(&mut self, slot: Slot, time: f64) {
        let Some(revision) = self.revision.as_ref() else { return };
        if !app::with(|app| revision.still_visible(app)).unwrap_or(false) {
            self.release();
            return;
        }
        let ticket = Ticket { generation: self.generation, slot };
        self.pending = Some(ticket);
        let url = crate::cf::file_url(&revision.path);
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
        let generator = unsafe { AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset) };
        let pixels = if slot == Slot::Candidate { MAX_CANDIDATE_PIXELS } else { MAX_THUMB_PIXELS };
        unsafe {
            generator.setAppliesPreferredTrackTransform(true);
            generator.setMaximumSize(CGSize::new(pixels, pixels));
            generator.setRequestedTimeToleranceBefore(kCMTimeZero);
            generator.setRequestedTimeToleranceAfter(kCMTimeZero);
        }
        let block = RcBlock::new(move |image: *mut CGImage, actual: CMTime, error: *mut NSError| {
            autoreleasepool(|_| {
                let seconds = unsafe { actual.seconds() };
                let result = NonNull::new(image)
                    .filter(|_| error.is_null() && seconds.is_finite() && seconds >= 0.0)
                    .map(|image| ResultFrame { time: seconds, image: Frame(unsafe { CFRetained::retain(image) }) });
                let delivery = Delivery { ticket, result };
                DispatchQueue::main()
                    .exec_async(move || crate::ui::update(|ui, _| ui.inspector.lock_frame_ready(delivery)));
            });
        });
        let requested = unsafe { CMTime::with_seconds(time, CM_TIMESCALE) };
        unsafe { generator.generateCGImageAsynchronouslyForTime_completionHandler(requested, &block) };
        self.generator = Some(generator);
    }

    pub(super) fn ready_gif(&mut self, delivery: GifDelivery) {
        if self.generation != delivery.generation || !self.active || self.kind != Some(ItemKind::Gif) {
            return;
        }
        let matching = self
            .revision
            .as_ref()
            .is_some_and(|revision| app::with(|app| revision.still_visible(app)).unwrap_or(false));
        if !matching {
            self.release();
            return;
        }
        let Some((length, frames)) = delivery.result else {
            self.samples_row.setHidden(true);
            self.progress
                .setStringValue(&widgets::ns("Could not sample GIF frames. The first frame can still be used."));
            self.candidate = Some(0.0);
            self.apply.setEnabled(self.playable);
            return;
        };
        self.length = length;
        let mut best: Option<(f64, f64, Retained<NSImage>)> = None;
        let desired = self.gif_desired.unwrap_or(0.0);
        for (thumb, frame) in self.thumbs.iter_mut().zip(frames) {
            let image = NSImage::initWithCGImage_size(NSImage::alloc(), &frame.image.0, CGSize::ZERO);
            // Keep the 512px sample for the chosen preview; use a small logical
            // size so the native button does not expand beyond its strip slot.
            image.setSize(CGSize::new(44.0, 29.0));
            thumb.button.setImage(Some(&image));
            thumb.button.setToolTip(Some(&widgets::raw(&trf("Frame at %@", &[text(duration(frame.time))]))));
            thumb.button.setEnabled(true);
            thumb.actual = Some(frame.time);
            thumb.time.setStringValue(&widgets::raw(&duration(frame.time)));
            let distance = (desired - frame.time).abs();
            if best.as_ref().is_none_or(|(known, _, _)| distance < *known) {
                best = Some((distance, frame.time, image));
            }
        }
        if let Some((_, time, image)) = best {
            self.image.setImage(Some(&image));
            self.candidate = Some(time);
            self.progress.setStringValue(&widgets::raw(&trf("Still at %@", &[text(duration(time))])));
            self.apply.setEnabled(true);
        } else {
            self.candidate = Some(0.0);
            self.progress
                .setStringValue(&widgets::ns("Could not sample GIF frames. The first frame can still be used."));
            self.apply.setEnabled(self.playable);
        }
    }

    pub(super) fn ready(&mut self, delivery: Delivery) {
        let matching = self
            .revision
            .as_ref()
            .is_some_and(|revision| app::with(|app| revision.still_visible(app)).unwrap_or(false));
        if !accepts(self.pending, delivery.ticket, self.active, matching) {
            if self.pending == Some(delivery.ticket) && !matching {
                self.release();
            }
            return;
        }
        self.pending = None;
        self.generator.take();
        let result =
            delivery.result.filter(|frame| valid_time(frame.time, self.length).is_some() && frame.time <= self.length);
        match delivery.ticket.slot {
            Slot::Candidate => {
                if let Some(frame) = result {
                    let image = NSImage::initWithCGImage_size(NSImage::alloc(), &frame.image.0, CGSize::ZERO);
                    self.image.setImage(Some(&image));
                    self.candidate = Some(frame.time);
                    self.time.setStringValue(&widgets::raw(&duration(frame.time)));
                    self.progress.setStringValue(&widgets::ns("Still ready"));
                    self.apply.setEnabled(true);
                } else {
                    self.candidate = None;
                    self.progress.setStringValue(&widgets::ns("Could not sample this frame. Choose another time."));
                    self.apply.setEnabled(false);
                }
            }
            Slot::Thumb(index) => {
                if let Some(thumb) = self.thumbs.get_mut(index) {
                    if let Some(frame) = result {
                        let image =
                            NSImage::initWithCGImage_size(NSImage::alloc(), &frame.image.0, CGSize::new(44.0, 29.0));
                        thumb.button.setImage(Some(&image));
                        thumb
                            .button
                            .setToolTip(Some(&widgets::raw(&trf("Frame at %@", &[text(duration(frame.time))]))));
                        thumb.button.setEnabled(true);
                        thumb.actual = Some(frame.time);
                        thumb.time.setStringValue(&widgets::raw(&duration(frame.time)));
                    } else {
                        thumb.time.setStringValue(&widgets::raw("—"));
                    }
                }
            }
        }
        // Only one AV generator is active. The five visible slots have bounded
        // output sizes; no offscreen samples are requested.
        let start = match delivery.ticket.slot {
            Slot::Candidate => 0,
            Slot::Thumb(index) => index + 1,
        };
        if let Some(index) = (start..COUNT).find(|index| self.thumbs[*index].actual.is_none()) {
            self.begin(Slot::Thumb(index), samples(self.length)[index]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sample_time_and_unsupported_media_are_bounded() {
        assert!(timed(ItemKind::Video, true, 60.0));
        for kind in [ItemKind::Gif, ItemKind::Scene, ItemKind::Web, ItemKind::Image] {
            assert!(!timed(kind, true, 60.0));
        }
        assert!(!timed(ItemKind::Video, false, 60.0));
        assert_eq!(valid_time(f64::NAN, 1.0), None);
        assert!(valid_time(10.0, 10.0).unwrap() < 10.0);
        assert_eq!(valid_time(-1.0, 10.0), Some(0.0));
        assert_eq!(scene_time("116"), Some(116.0));
        assert_eq!(scene_time("117"), None);
        assert_eq!(scene_time("NaN"), None);
        assert!(samples(40.0).windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn stale_frame_ticket_cannot_replace_new_selection_or_reappear_after_hide() {
        let first = Ticket { generation: ItemId::new_v4(), slot: Slot::Candidate };
        let later = Ticket { generation: ItemId::new_v4(), slot: Slot::Candidate };
        assert!(!accepts(Some(later), first, true, true));
        assert!(!accepts(Some(first), first, false, true));
        assert!(!accepts(Some(first), first, true, false));
        assert!(accepts(Some(later), later, true, true));
    }
}
