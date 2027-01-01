use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSButton, NSColor, NSColorWell, NSFont, NSGridView, NSMenuItem, NSPopUpButton, NSScreen,
    NSScrollView, NSSlider, NSStackView, NSTextField, NSUserInterfaceLayoutOrientation, NSView,
    NSViewController,
};
use objc2_av_foundation::{AVPlayerLooper, AVQueuePlayer};
use objc2_core_foundation::CGFloat;
use objc2_foundation::{NSObject, NSObjectProtocol, NSTimer};
use proto::{FillMode, Geometry, HotkeyScope, Request};

use crate::app::Parts;
use crate::geometry::{self, Size};
use crate::i18n::{self, tr};
use crate::model::ItemId;
use crate::platform::cancel_timer;
use crate::ui::recorder::{Recorder, rescope, unbind};
use crate::ui::state::{Scope, TAG_ALL};
use crate::ui::view::{Item, Library};
use crate::ui::{Ui, context, controls, layout, preview, submit, update};

use self::text::parse_time;

mod build;
mod player;
mod properties;
mod sync;
mod text;

pub use text::{kind_name, resolution};

const INSET: CGFloat = 16.0;
const SPACING: CGFloat = 12.0;
const VOLUME_ON: f64 = 0.6;
const VOLUME: isize = 1;
const SPEED: isize = 2;
const HORIZONTAL: isize = 3;
const VERTICAL: isize = 4;
const ZOOM: isize = 5;
const SPEED_MIN: f64 = 0.25;
const SPEED_MAX: f64 = 2.0;
const MODES: [(FillMode, &str); 5] = [
    (FillMode::Fill, i18n::key("Fill")),
    (FillMode::Fit, i18n::key("Fit")),
    (FillMode::Stretch, i18n::key("Stretch")),
    (FillMode::Center, i18n::key("Center")),
    (FillMode::Custom, i18n::key("Custom")),
];

const SCOPES: [(HotkeyScope, &str); 3] = [
    (HotkeyScope::Desktop, i18n::key("Desktop")),
    (HotkeyScope::Lock, i18n::key("Lock Screen")),
    (HotkeyScope::Both, i18n::key("Desktop and Lock Screen")),
];

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Actions;

    unsafe impl NSObjectProtocol for Actions {}

    impl Actions {
        #[unsafe(method(play:))]
        fn play(&self, _sender: Option<&AnyObject>) {
            selected(|ui, index| ui.inspector.toggle_play(&ui.library, index));
        }

        #[unsafe(method(listen:))]
        fn listen(&self, _sender: Option<&AnyObject>) {
            selected(|ui, index| ui.inspector.toggle_listen(&ui.library, index));
        }

        #[unsafe(method(mute:))]
        fn mute(&self, _sender: Option<&AnyObject>) {
            selected(|ui, index| {
                let item = &mut ui.library.items[index];
                let settings = &mut item.settings;
                settings.muted = !settings.muted;
                if !settings.muted && settings.volume <= 0.0 {
                    settings.volume = VOLUME_ON;
                }
                commit(item.id, Some(settings.volume), None, Some(settings.muted));
                ui.inspector.sync(&ui.library, index);
            });
        }

        #[unsafe(method(slide:))]
        fn slide(&self, sender: &NSSlider) {
            let tag = sender.tag();
            let value = if tag == SPEED { speed_from_slider(sender.doubleValue()) } else { sender.doubleValue() };
            adjust(tag, value, controls::dragging(self.mtm()));
        }

        #[unsafe(method(typed:))]
        fn typed(&self, sender: &NSTextField) {
            adjust(sender.tag(), sender.doubleValue(), false);
        }

        #[unsafe(method(fill:))]
        fn fill(&self, sender: &NSPopUpButton) {
            let mode = usize::try_from(sender.indexOfSelectedItem()).ok().and_then(|index| MODES.get(index));
            let Some((mode, _)) = mode.copied() else {
                return;
            };
            selected(move |ui, index| {
                let item = &mut ui.library.items[index];
                let geometry = item.modes.get(&mode).copied().unwrap_or_default();
                item.settings.mode = mode;
                (item.settings.x, item.settings.y, item.settings.zoom) = (geometry.x, geometry.y, geometry.zoom);
                let request = Request::SetGeometry { item: item.id.to_string(), mode, geometry };
                submit(move |app| Some(app.dispatch(&request)));
                ui.inspector.sync(&ui.library, index);
            });
        }

        #[unsafe(method(destination:))]
        fn destination(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            selected(move |ui, index| {
                let chosen = &mut ui.inspector.desktops;
                if let Ok(space) = usize::try_from(tag) {
                    if let Some(position) = chosen.iter().position(|candidate| *candidate == space) {
                        chosen.remove(position);
                    } else {
                        chosen.push(space);
                        chosen.sort_unstable();
                    }
                } else {
                    chosen.clear();
                }
                ui.inspector.sync(&ui.library, index);
            });
        }

        #[unsafe(method(setWallpaper:))]
        fn set_wallpaper(&self, _sender: Option<&AnyObject>) {
            place();
        }

        #[unsafe(method(setLock:))]
        fn set_lock(&self, _sender: Option<&AnyObject>) {
            lock(false);
        }

        #[unsafe(method(lockFrame:))]
        fn lock_frame(&self, _sender: Option<&AnyObject>) {
            lock(true);
        }

        #[unsafe(method(scrub:))]
        fn scrub(&self, sender: &NSSlider) {
            let value = sender.doubleValue().max(0.0);
            update(move |ui, _| ui.inspector.scrub(value));
        }

        #[unsafe(method(seekTo:))]
        fn seek_to(&self, sender: &NSTextField) {
            let seconds = parse_time(&sender.stringValue().to_string());
            selected(move |ui, index| {
                let length = ui.library.items[index].duration;
                ui.inspector.jump(seconds, length);
            });
            crate::ui::focus();
        }

        #[unsafe(method(moveFolder:))]
        fn move_folder(&self, sender: &NSPopUpButton) {
            let tag = sender.selectedItem().map_or(TAG_ALL, |item| item.tag());
            let folder = usize::try_from(tag).ok();
            selected(move |ui, index| {
                let id = ui.library.items[index].id;
                context::move_items(ui, &[id], folder);
            });
        }

        #[unsafe(method(hotkeyScope:))]
        fn hotkey_scope(&self, sender: &NSPopUpButton) {
            let scope = usize::try_from(sender.indexOfSelectedItem())
                .ok()
                .and_then(|index| SCOPES.get(index))
                .map_or(HotkeyScope::Desktop, |(scope, _)| *scope);
            selected(move |ui, index| ui.inspector.choose_scope(&ui.library, index, scope));
        }

        #[unsafe(method(clearHotkey:))]
        fn clear_hotkey(&self, _sender: Option<&AnyObject>) {
            selected(|ui, index| unbind(ui.library.items[index].id));
        }

        #[unsafe(method(favorite:))]
        fn favorite(&self, _sender: Option<&AnyObject>) {
            context::toggle_favorite();
        }

        #[unsafe(method(optimize:))]
        fn optimize_item(&self, _sender: Option<&AnyObject>) {
            context::optimize();
        }

        #[unsafe(method(resetSettings:))]
        fn reset_settings(&self, _sender: Option<&AnyObject>) {
            context::reset();
        }

        #[unsafe(method(removeItem:))]
        fn remove_item(&self, _sender: Option<&AnyObject>) {
            context::confirm_delete(self.mtm());
        }

        #[unsafe(method(propertyBool:))]
        fn property_bool(&self, sender: &NSButton) {
            let tag = sender.tag();
            let on = controls::is_on(sender);
            selected(move |ui, index| {
                ui.inspector
                    .property_bool(&mut ui.library, index, tag, on);
            });
        }

        #[unsafe(method(propertySlide:))]
        fn property_slide(&self, sender: &NSSlider) {
            let tag = sender.tag();
            let value = sender.doubleValue();
            selected(move |ui, index| {
                ui.inspector
                    .property_slide(&mut ui.library, index, tag, value);
            });
        }

        #[unsafe(method(propertyTyped:))]
        fn property_typed(&self, sender: &NSTextField) {
            let tag = sender.tag();
            let value = sender.doubleValue();
            selected(move |ui, index| {
                ui.inspector
                    .property_typed(&mut ui.library, index, tag, value);
            });
        }

        #[unsafe(method(propertyCombo:))]
        fn property_combo(&self, sender: &NSPopUpButton) {
            let tag = sender.tag();
            let chosen = sender.indexOfSelectedItem();
            selected(move |ui, index| {
                ui.inspector
                    .property_combo(&mut ui.library, index, tag, chosen);
            });
        }

        #[unsafe(method(propertyColor:))]
        fn property_color(&self, sender: &NSColorWell) {
            let tag = sender.tag();
            let color = sender.color();
            selected(move |ui, index| {
                ui.inspector
                    .property_color(&mut ui.library, index, tag, &color);
            });
        }

        #[unsafe(method(propertyText:))]
        fn property_text(&self, sender: &NSTextField) {
            let tag = sender.tag();
            let text = sender.stringValue().to_string();
            selected(move |ui, index| {
                ui.inspector
                    .property_text(&mut ui.library, index, tag, &text);
            });
        }

        #[unsafe(method(propertyChoose:))]
        fn property_choose(&self, sender: &NSButton) {
            let tag = sender.tag();
            let request = crate::ui::read(|ui| {
                let index = ui.selected_index()?;
                return ui.inspector.choose_request(&ui.library, index, tag);
            })
            .flatten();
            if let Some(request) = request {
                properties::choose(request);
            }
        }

        #[unsafe(method(propertyReset:))]
        fn property_reset(&self, sender: &NSButton) {
            let tag = sender.tag();
            selected(move |ui, index| {
                ui.inspector
                    .property_reset(&mut ui.library, index, tag);
            });
        }

        #[unsafe(method(propertyResetAll:))]
        fn property_reset_all(&self, _sender: Option<&AnyObject>) {
            selected(move |ui, index| {
                ui.inspector
                    .property_reset_all(&mut ui.library, index);
            });
        }

        #[unsafe(method(propertyLink:))]
        fn property_link(&self, sender: &NSButton) {
            let tag = sender.tag();
            selected(move |ui, index| ui.inspector.property_link(&ui.library, index, tag));
        }

        #[unsafe(method(propertyGroup:))]
        fn property_group(&self, sender: &NSButton) {
            let tag = sender.tag();
            selected(move |ui, _index| {
                ui.inspector.property_group(&ui.library, tag);
            });
        }
    }
);

fn selected(change: impl FnOnce(&mut Ui, usize)) {
    update(|ui, _| {
        if let Some(index) = ui.selected_index() {
            change(ui, index);
        }
    });
}

fn place() {
    selected(move |ui, index| {
        let id = ui.library.items[index].id;
        let spaces: Vec<String> = ui
            .inspector
            .desktops
            .iter()
            .filter_map(|space| ui.library.spaces.get(*space).cloned())
            .collect();
        submit(move |app| Some(app.place(id, &spaces, Parts::Linked)));
    });
}

#[allow(clippy::cast_possible_truncation)]
pub fn lock(frame: bool) {
    selected(|ui, index| {
        let id = ui.library.items[index].id;
        let time = frame
            .then(|| ui.inspector.time())
            .flatten()
            .map(|time| time as f32);
        submit(move |app| {
            return Some(match time {
                Some(time) => app.use_frame(id, time),
                None => app.set_lock(Some((id, None))),
            });
        });
    });
}

fn adjust(tag: isize, value: f64, live: bool) {
    selected(move |ui, index| {
        let item = &mut ui.library.items[index];
        let (width, height) = reach(item);
        let span = if tag == HORIZONTAL { width } else { height };
        let id = item.id;
        let mode = item.settings.mode;
        let settings = &mut item.settings;
        match tag {
            VOLUME => {
                settings.volume = (value / 100.0).clamp(0.0, 1.0);
                settings.muted = settings.volume <= 0.0;
            }
            SPEED => settings.speed = ((value * 20.0).round() / 20.0).max(0.05),
            HORIZONTAL | VERTICAL => {
                let value = if span > 0.0 {
                    (value / span).clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                if tag == HORIZONTAL {
                    settings.x = value;
                } else {
                    settings.y = value;
                }
            }
            ZOOM => settings.zoom = value.max(0.1),
            _ => {}
        }
        let request = match tag {
            VOLUME => playback(id, Some(settings.volume), None, Some(settings.muted)),
            SPEED => playback(id, None, Some(settings.speed), None),
            _ => Request::SetGeometry {
                item: id.to_string(),
                mode,
                geometry: Geometry {
                    x: settings.x,
                    y: settings.y,
                    zoom: settings.zoom,
                },
            },
        };
        if live {
            preview(request);
        } else {
            submit(move |app| Some(app.dispatch(&request)));
        }
        ui.inspector.sync(&ui.library, index);
    });
}

fn speed_to_slider(speed: f64) -> f64 {
    if speed <= 1.0 {
        return (speed - SPEED_MIN) / (1.0 - SPEED_MIN) * 0.5;
    }
    return 0.5 + (speed - 1.0) / (SPEED_MAX - 1.0) * 0.5;
}

fn speed_from_slider(position: f64) -> f64 {
    if position <= 0.5 {
        return SPEED_MIN + position / 0.5 * (1.0 - SPEED_MIN);
    }
    return 1.0 + (position - 0.5) / 0.5 * (SPEED_MAX - 1.0);
}

fn commit(id: ItemId, volume: Option<f64>, speed: Option<f64>, muted: Option<bool>) {
    let request = playback(id, volume, speed, muted);
    submit(move |app| Some(app.dispatch(&request)));
}

#[allow(clippy::cast_possible_truncation)]
fn playback(id: ItemId, volume: Option<f64>, speed: Option<f64>, muted: Option<bool>) -> Request {
    return Request::SetItem {
        item: id.to_string(),
        volume: volume.map(|value| value as f32),
        speed: speed.map(|value| value as f32),
        muted,
        still_time: None,
    };
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct Flipped;

    unsafe impl NSObjectProtocol for Flipped {}

    impl Flipped {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

type Shown = (ItemId, bool, bool, usize);

struct Controls {
    play: Retained<NSButton>,
    listen: Retained<NSButton>,
    favorite: Retained<NSButton>,
    markers: Retained<NSStackView>,
    wallpaper: Retained<NSButton>,
    destination: Retained<NSPopUpButton>,
    scrub: Retained<NSSlider>,
    time: Retained<NSTextField>,
    mute: Retained<NSButton>,
    volume: Retained<NSSlider>,
    volume_value: Retained<NSTextField>,
    speed: Retained<NSSlider>,
    speed_value: Retained<NSTextField>,
    mode: Retained<NSPopUpButton>,
    offset_rows: Retained<NSGridView>,
    offsets: [(Retained<NSSlider>, Retained<NSTextField>); 3],
    folder: Retained<NSPopUpButton>,
    reset: Retained<NSButton>,
    recorder: Retained<Recorder>,
    clear: Retained<NSButton>,
    scope: Retained<NSPopUpButton>,
    scene_section: Retained<NSStackView>,
    scene_info: Retained<NSTextField>,
    audio_info: Retained<NSTextField>,
}

pub struct Inspector {
    pub controller: Retained<NSViewController>,
    property_panel: Option<properties::PropertyPanel>,
    property_pending: Option<properties::PendingProperties>,
    content: Retained<NSStackView>,
    empty: Retained<NSTextField>,
    scroll: Retained<NSScrollView>,
    target: Retained<Actions>,
    shown: Option<Shown>,
    controls: Option<Controls>,
    scope: Scope,
    desktops: Vec<usize>,
    player: Option<(Retained<AVQueuePlayer>, Retained<AVPlayerLooper>)>,
    timer: Option<Retained<NSTimer>>,
    playing: bool,
    listening: Option<ItemId>,
    visible: bool,
    scopes: HashMap<ItemId, HotkeyScope>,
}

fn font(size: CGFloat) -> Retained<NSFont> {
    return NSFont::systemFontOfSize(size);
}

fn label(
    mtm: MainThreadMarker,
    text: &str,
    font: &NSFont,
    color: &NSColor,
) -> Retained<NSTextField> {
    let label = controls::label(mtm, text);
    label.setFont(Some(font));
    label.setTextColor(Some(color));
    return label;
}

impl Inspector {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let content = controls::stack(mtm, &[], NSUserInterfaceLayoutOrientation::Vertical);
        content.setEdgeInsets(objc2_foundation::NSEdgeInsets {
            top: INSET,
            left: INSET,
            bottom: INSET,
            right: INSET,
        });
        content.setSpacing(SPACING);
        content.setTranslatesAutoresizingMaskIntoConstraints(false);
        let document: Retained<Flipped> = unsafe { msg_send![Flipped::alloc(mtm), init] };
        document.setTranslatesAutoresizingMaskIntoConstraints(false);
        document.addSubview(&content);
        layout::pin(&content, &document, 0.0);
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);
        scroll.setDocumentView(Some(&document));
        let clip = scroll.contentView();
        layout::pin_horizontal(&document, &clip, 0.0);
        document
            .topAnchor()
            .constraintEqualToAnchor(&clip.topAnchor())
            .setActive(true);

        let empty = label(
            mtm,
            &tr("No Selection"),
            &font(NSFont::systemFontSize()),
            &NSColor::secondaryLabelColor(),
        );
        let root = NSView::new(mtm);
        for view in [&*scroll as &NSView, &empty] {
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
            root.addSubview(view);
        }
        layout::pin(&scroll, &root, 0.0);
        layout::center(&empty, &root);
        let controller = NSViewController::new(mtm);
        controller.setView(&root);
        let target: Retained<Actions> = unsafe { msg_send![Actions::alloc(mtm), init] };
        return Self {
            controller,
            content,
            empty,
            scroll,
            target,
            shown: None,
            controls: None,
            scope: Scope::All,
            desktops: Vec::new(),
            player: None,
            timer: None,
            playing: true,
            listening: None,
            visible: false,
            scopes: HashMap::new(),
            property_panel: None,
            property_pending: None,
        };
    }

    pub fn set_visible(
        &mut self,
        visible: bool,
        library: &Library,
        selected: Option<usize>,
        scope: Scope,
    ) {
        if self.visible != visible {
            self.visible = visible;
            self.show(library, selected, scope);
        }
    }

    pub fn show(&mut self, library: &Library, selected: Option<usize>, scope: Scope) {
        if !self.visible {
            self.shown = None;
            self.clear();
            return;
        }
        let item = selected.and_then(|index| library.items.get(index));
        self.empty.setHidden(item.is_some());
        self.scroll.setHidden(item.is_none());
        self.scope = scope;
        let (Some(index), Some(item)) = (selected, item) else {
            self.shown = None;
            self.clear();
            return;
        };
        let key = (
            item.id,
            item.progress.is_some(),
            item.playable,
            library.folders.len(),
        );
        if self.shown != Some(key) || self.controls.is_none() {
            self.desktops = match scope {
                Scope::Space(space) => vec![space],
                Scope::All => Vec::new(),
            };
            self.build(item);
            self.shown = Some(key);
        }
        self.sync(library, index);
    }

    fn choose_scope(&mut self, library: &Library, index: usize, scope: HotkeyScope) {
        let item = &library.items[index];
        self.scopes.insert(item.id, scope);
        if item.hotkey.is_some() {
            rescope(item.id, scope);
        }
        self.sync(library, index);
    }

    fn clear(&mut self) {
        self.flush_properties();
        if let Some(mut pending) = self.property_pending.take() {
            cancel_timer(pending.timer.take());
        }
        self.property_panel = None;
        let views = self.content.arrangedSubviews();
        for view in &views {
            self.content.removeArrangedSubview(&view);
            view.removeFromSuperview();
        }
        cancel_timer(self.timer.take());
        if let Some((player, _)) = self.player.take() {
            unsafe { player.pause() };
        }
        self.controls = None;
        self.playing = true;
        self.set_listening(None);
    }
}

fn reach(item: &Item) -> (f64, f64) {
    let screen = MainThreadMarker::new()
        .and_then(NSScreen::mainScreen)
        .map_or(Size::new(3024.0, 1964.0), |screen| {
            let frame = screen.frame();
            let scale = screen.backingScaleFactor();
            return Size::new(frame.size.width * scale, frame.size.height * scale);
        });
    let settings = &item.settings;
    let media = Size::new(f64::from(item.width), f64::from(item.height));
    let rect = geometry::resolve(
        settings.mode,
        Geometry {
            x: 0.0,
            y: 0.0,
            zoom: settings.zoom,
        },
        media,
        screen,
    )
    .rect;
    return (
        ((rect.w - screen.w) / 2.0).max(0.0).round(),
        ((rect.h - screen.h) / 2.0).max(0.0).round(),
    );
}
