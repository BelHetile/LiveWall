//! A single calendar overview for the selected visible playlist. It edits
//! the same stable revision as the numeric editor and never imports files.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSCellImagePosition, NSColor, NSDragOperation, NSDraggingInfo, NSEvent, NSImage, NSImageScaling, NSMenu,
    NSMenuItem, NSTextField, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspectFill};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::i18n::{text, tr, trf};
use crate::model::{DailySlot, ItemId, Playlist, PlaylistId, PlaylistSchedule};
use crate::ui::state::Page;
use crate::ui::view::Library;
use crate::ui::widgets::Weight;
use crate::ui::{UI, Ui, drop, later, playlists, toolbar, widgets};

const DAY: u16 = 1440;
const DAILY_HEIGHT: f64 = 126.0;
const WEEK_HEIGHT: f64 = 158.0;
const TRACK_HEIGHT: f64 = 70.0;
const TRACK_TOP: f64 = 24.0;
const MAX_IMAGES: usize = 64;

pub(super) fn artwork_ids(list: &Playlist) -> Vec<ItemId> {
    match &list.schedule {
        PlaylistSchedule::Daily { slots } if slots.len() <= MAX_IMAGES => slots.iter().map(|slot| slot.item).collect(),
        PlaylistSchedule::Weekly { days } => days.iter().flatten().copied().collect(),
        _ => Vec::new(),
    }
}
const VISUAL_COLUMNS: usize = 240;
const DAY_LABELS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const DAY_NAMES: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Key {
    pub id: PlaylistId,
    pub revision: u64,
}

impl From<&Playlist> for Key {
    fn from(list: &Playlist) -> Self {
        Self { id: list.id, revision: list.revision }
    }
}

fn current_list(ui: &Ui, key: Key) -> Option<&Playlist> {
    (ui.seen && ui.pages.page == Page::Library && ui.filter.playlist == Some(key.id))
        .then(|| ui.library.playlist(key.id).filter(|list| list.revision == key.revision))
        .flatten()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Civil {
    weekday: usize,
    minute: u16,
}

impl Civil {
    fn from_zoned(now: &jiff::Zoned) -> Self {
        let weekday = usize::try_from(now.weekday().to_monday_zero_offset()).unwrap_or_default();
        let minute =
            u16::try_from(now.hour()).unwrap_or_default() * 60 + u16::try_from(now.minute()).unwrap_or_default();
        Self { weekday, minute }
    }

    fn now() -> Self {
        Self::from_zoned(&jiff::Zoned::now())
    }
}

fn time(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn minute_at(x: f64, width: f64) -> u16 {
    if !x.is_finite() || !width.is_finite() || width <= 0.0 {
        return 0;
    }
    ((x / width).clamp(0.0, 1.0) * f64::from(DAY)).round() as u16
}

fn slot_at(slots: &[DailySlot], minute: u16) -> Option<usize> {
    slots.partition_point(|slot| slot.start_minute <= minute.min(DAY - 1)).checked_sub(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Boundary {
    key: Key,
    slot: Uuid,
    previous: Uuid,
    next: Option<Uuid>,
    start: u16,
    preview: u16,
}

fn boundary_at(key: Key, slots: &[DailySlot], x: f64, width: f64) -> Option<Boundary> {
    if !x.is_finite() || width <= 0.0 {
        return None;
    }
    let position = |minute| f64::from(minute) * width / f64::from(DAY);
    let at =
        (1..slots.len()).filter(|index| (position(slots[*index].start_minute) - x).abs() <= 10.0).min_by(|a, b| {
            (position(slots[*a].start_minute) - x).abs().total_cmp(&(position(slots[*b].start_minute) - x).abs())
        })?;
    let slot = slots[at];
    Some(Boundary {
        key,
        slot: slot.id,
        previous: slots[at - 1].id,
        next: slots.get(at + 1).map(|next| next.id),
        start: slot.start_minute,
        preview: slot.start_minute,
    })
}

fn boundary_index(slots: &[DailySlot], drag: Boundary) -> Option<usize> {
    let at = slots.iter().position(|slot| slot.id == drag.slot)?;
    if at == 0
        || slots[at - 1].id != drag.previous
        || slots[at].start_minute != drag.start
        || slots.get(at + 1).map(|slot| slot.id) != drag.next
    {
        return None;
    }
    Some(at)
}

fn bounded_boundary(slots: &[DailySlot], drag: Boundary, desired: u16) -> Option<u16> {
    let at = boundary_index(slots, drag)?;
    crate::model::dragged_daily_minute(
        slots[at - 1].start_minute,
        slots.get(at + 1).map_or(DAY, |s| s.start_minute),
        desired,
    )
}

fn edited_boundary(slots: &[DailySlot], drag: Boundary) -> Option<Vec<DailySlot>> {
    let at = boundary_index(slots, drag)?;
    if bounded_boundary(slots, drag, drag.preview)? != drag.preview || drag.preview == drag.start {
        return None;
    }
    let mut next = slots.to_vec();
    next[at].start_minute = drag.preview;
    Some(next)
}

fn daily_wire(slots: &[DailySlot]) -> proto::PlaylistSchedule {
    proto::PlaylistSchedule::Daily {
        slots: slots
            .iter()
            .map(|slot| proto::DailySlot {
                id: slot.id.to_string(),
                start_minute: slot.start_minute,
                item: slot.item.to_string(),
            })
            .collect(),
    }
}

fn commit_boundary(drag: Boundary) {
    later(move |ui, _| {
        let Some(list) = current_list(ui, drag.key) else { return };
        let PlaylistSchedule::Daily { slots } = &list.schedule else { return };
        let Some(next) = edited_boundary(slots, drag) else { return };
        playlists::submit_schedule(list, None, daily_wire(&next));
    });
}

#[derive(Clone)]
struct DailyData {
    key: Key,
    slots: Vec<DailySlot>,
    images: HashMap<ItemId, Retained<NSImage>>,
}

fn visual_spans(slots: &[DailySlot]) -> Vec<(u16, u16, usize)> {
    if slots.len() <= MAX_IMAGES {
        return slots
            .iter()
            .enumerate()
            .map(|(index, slot)| (slot.start_minute, slots.get(index + 1).map_or(DAY, |next| next.start_minute), index))
            .collect();
    }
    // Thousands of subpixel boundaries are visually indistinguishable.
    // Use bounded color runs instead of pretending each has a visible image.
    let mut runs: Vec<(u16, u16, usize)> = Vec::new();
    for column in 0..VISUAL_COLUMNS {
        let start = u16::try_from(column * usize::from(DAY) / VISUAL_COLUMNS).unwrap_or_default();
        let end = u16::try_from((column + 1) * usize::from(DAY) / VISUAL_COLUMNS).unwrap_or(DAY);
        let Some(at) = slot_at(slots, start) else { continue };
        if let Some(last) = runs.last_mut()
            && last.2 == at
        {
            last.1 = end;
        } else {
            runs.push((start, end, at));
        }
    }
    runs
}

struct DailyIvars {
    track: Retained<CALayer>,
    marker: Retained<CALayer>,
    message: Retained<NSTextField>,
    ticks: [Retained<NSTextField>; 5],
    data: RefCell<Option<DailyData>>,
    drag: Cell<Option<Boundary>>,
    civil: Cell<Civil>,
    layers: RefCell<Vec<Retained<CALayer>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DailyIvars]
    struct DailyView;

    impl DailyView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool { true }

        #[unsafe(method(layout))]
        fn layout(&self) {
            let () = unsafe { msg_send![super(self), layout] };
            self.redraw();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            if point.y < TRACK_TOP || point.y > TRACK_TOP + TRACK_HEIGHT { return }
            let ivars = self.ivars();
            let data = ivars.data.borrow();
            ivars.drag.set(data.as_ref().and_then(|data| boundary_at(data.key, &data.slots, point.x, self.bounds().size.width)));
            drop(data);
            self.update_marker();
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let ivars = self.ivars();
            let Some(mut drag) = ivars.drag.get() else { return };
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let data = ivars.data.borrow();
            let Some(data) = data.as_ref().filter(|data| data.key == drag.key) else { return };
            let Some(preview) = bounded_boundary(&data.slots, drag, minute_at(point.x, self.bounds().size.width)) else { return };
            if drag.preview != preview {
                drag.preview = preview;
                ivars.drag.set(Some(drag));
                self.redraw();
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            if let Some(drag) = self.ivars().drag.take() && drag.preview != drag.start {
                commit_boundary(drag);
            }
            self.redraw();
        }
    }
);

impl DailyView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let track = CALayer::new();
        track.setMasksToBounds(true);
        track.setCornerRadius(10.0);
        track.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
        let marker = CALayer::new();
        marker.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::labelColor())));
        marker.setBorderWidth(0.5);
        marker.setBorderColor(Some(&widgets::cg(mtm, &NSColor::windowBackgroundColor())));
        let message = widgets::raw_label(mtm, "", 12.0, &Weight::Medium, &NSColor::secondaryLabelColor());
        let ticks = ["00:00", "06:00", "12:00", "18:00", "24:00"]
            .map(|value| widgets::raw_label(mtm, value, 10.0, &Weight::Regular, &NSColor::secondaryLabelColor()));
        let this = Self::alloc(mtm).set_ivars(DailyIvars {
            track,
            marker,
            message,
            ticks,
            data: RefCell::new(None),
            drag: Cell::new(None),
            civil: Cell::new(Civil::now()),
            layers: RefCell::new(Vec::new()),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        if let Some(layer) = this.layer() {
            layer.addSublayer(&this.ivars().track);
            layer.addSublayer(&this.ivars().marker);
        }
        this.addSubview(&this.ivars().message);
        for tick in &this.ivars().ticks {
            this.addSubview(tick);
        }
        this.setToolTip(Some(&widgets::ns(
            "Drag the border between two wallpapers. For exact times use Edit Playlist.",
        )));
        this
    }

    fn sync(&self, library: &Library, list: &Playlist, slots: &[DailySlot]) {
        let key = Key::from(list);
        let ivars = self.ivars();
        if ivars.data.borrow().as_ref().is_none_or(|data| data.key != key) {
            ivars.drag.set(None);
        }
        let images = if slots.len() <= MAX_IMAGES {
            slots
                .iter()
                .filter_map(|slot| {
                    library
                        .position(slot.item)
                        .and_then(|index| library.items[index].image.clone())
                        .map(|image| (slot.item, image))
                })
                .collect()
        } else {
            HashMap::new()
        };
        ivars.data.replace(Some(DailyData { key, slots: slots.to_vec(), images }));
        ivars.civil.set(Civil::now());
        self.redraw();
    }

    fn clear(&self) {
        let ivars = self.ivars();
        ivars.data.take();
        ivars.drag.set(None);
        unsafe { ivars.track.setSublayers(None) };
        ivars.layers.borrow_mut().clear();
        ivars.message.setStringValue(&widgets::raw(""));
        ivars.marker.setHidden(true);
    }

    fn redraw(&self) {
        let ivars = self.ivars();
        let width = self.bounds().size.width.max(1.0);
        let data = ivars.data.borrow();
        let Some(data) = data.as_ref() else { return };
        let mut slots = data.slots.clone();
        if let Some(drag) = ivars.drag.get()
            && let Some(at) = boundary_index(&slots, drag)
        {
            slots[at].start_minute = drag.preview;
        }
        let spans = visual_spans(&slots);
        let mut layers = ivars.layers.borrow_mut();
        let mtm = self.mtm();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        ivars.track.setFrame(CGRect::new(CGPoint::new(0.0, TRACK_TOP), CGSize::new(width, TRACK_HEIGHT)));
        while layers.len() > spans.len() {
            if let Some(layer) = layers.pop() {
                layer.removeFromSuperlayer();
            }
        }
        while layers.len() < spans.len() {
            let layer = CALayer::new();
            layer.setMasksToBounds(true);
            layer.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            ivars.track.addSublayer(&layer);
            layers.push(layer);
        }
        let scale = width / f64::from(DAY);
        for (layer, (start, end, index)) in layers.iter().zip(spans) {
            let image = data.images.get(&slots[index].item);
            unsafe {
                if let Some(image) = image {
                    layer.setContents(Some(image));
                } else {
                    layer.setContents(None);
                }
            }
            let alpha = if index % 2 == 0 { 0.48 } else { 0.25 };
            layer.setBackgroundColor(Some(&widgets::cg(
                mtm,
                &NSColor::controlAccentColor().colorWithAlphaComponent(alpha),
            )));
            let span = (f64::from(end - start) * scale - if slots.len() <= MAX_IMAGES { 1.0 } else { 0.0 }).max(0.4);
            layer.setFrame(CGRect::new(CGPoint::new(f64::from(start) * scale, 0.0), CGSize::new(span, TRACK_HEIGHT)));
        }
        CATransaction::commit();
        drop(layers);
        for (index, tick) in ivars.ticks.iter().enumerate() {
            let x = width * f64::from(u16::try_from(index).unwrap_or_default()) / 4.0;
            let x = (x - if index == 0 {
                0.0
            } else if index == 4 {
                43.0
            } else {
                21.0
            })
            .max(0.0);
            tick.setFrame(CGRect::new(CGPoint::new(x, TRACK_TOP + TRACK_HEIGHT + 5.0), CGSize::new(43.0, 15.0)));
        }
        self.update_marker();
    }

    fn update_marker(&self) {
        let ivars = self.ivars();
        let width = self.bounds().size.width.max(1.0);
        let civil = ivars.civil.get();
        let label = if let Some(drag) = ivars.drag.get() {
            trf("Starts at %@", &[text(time(drag.preview))])
        } else {
            trf("Local time: %@", &[text(time(civil.minute))])
        };
        let label = if ivars.data.borrow().as_ref().is_some_and(|data| data.slots.len() > MAX_IMAGES) {
            format!("{label} · {}", tr("Too many parts for pictures. For exact times use Edit Playlist."))
        } else {
            label
        };
        ivars.message.setStringValue(&widgets::raw(&label));
        ivars.message.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(width, 20.0)));
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        ivars.marker.setHidden(false);
        ivars.marker.setFrame(CGRect::new(
            CGPoint::new(
                (f64::from(civil.minute) * width / f64::from(DAY)).clamp(0.0, (width - 2.0).max(0.0)),
                TRACK_TOP - 2.0,
            ),
            CGSize::new(2.0, TRACK_HEIGHT + 4.0),
        ));
        CATransaction::commit();
    }

    fn clock(&self, civil: Civil) {
        if self.ivars().civil.replace(civil) != civil && self.ivars().data.borrow().is_some() {
            self.update_marker();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DayChoice {
    key: Key,
    day: usize,
    item: Option<ItemId>,
}

fn choose_day(ui: &Ui, choice: DayChoice) {
    let Some(list) = current_list(ui, choice.key) else { return };
    let PlaylistSchedule::Weekly { days } = &list.schedule else { return };
    if choice.item.is_some_and(|item| ui.library.position(item).is_none()) {
        return;
    }
    let Some((items, next)) = day_edit(&list.items, *days, choice.day, choice.item) else { return };
    playlists::submit_schedule(
        list,
        items,
        proto::PlaylistSchedule::Weekly { days: next.map(|id| id.map(|id| id.to_string())) },
    );
}

type WeekEdit = (Option<Vec<ItemId>>, [Option<ItemId>; 7]);

fn day_edit(items: &[ItemId], mut days: [Option<ItemId>; 7], day: usize, item: Option<ItemId>) -> Option<WeekEdit> {
    let before = *days.get(day)?;
    if before == item {
        return None;
    }
    days[day] = item;
    // The drop comes from a visible, already imported library item. Extend
    // membership + the day in one revision-checked transaction when needed.
    let members = item.filter(|id| !items.contains(id)).map(|id| {
        let mut next = items.to_vec();
        next.push(id);
        next
    });
    Some((members, days))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct DayDrag {
    sequence: isize,
    choice: DayChoice,
}

fn day_drag_matches(captured: Option<DayDrag>, sequence: isize, live: Option<DayChoice>) -> Option<DayChoice> {
    captured.filter(|drag| drag.sequence == sequence && live == Some(drag.choice)).map(|drag| drag.choice)
}

struct DayIvars {
    day: usize,
    key: Cell<Option<Key>>,
    title: RefCell<String>,
    drag: Cell<Option<DayDrag>>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DayIvars]
    struct DayCard;

    impl DayCard {
        #[unsafe(method(draggingEntered:))]
        fn drag_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let choice = self.drop_choice(info);
            self.ivars().drag.set(choice.map(|choice| DayDrag { sequence: info.draggingSequenceNumber(), choice }));
            self.drop_feedback(info)
        }

        #[unsafe(method(draggingUpdated:))]
        fn drag_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.drop_feedback(info)
        }

        #[unsafe(method(draggingExited:))]
        fn drag_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.ivars().drag.set(None);
            self.highlight(false);
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool { self.captured_choice(info).is_some() }

        #[unsafe(method(performDragOperation:))]
        fn perform(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.highlight(false);
            let choice = self.captured_choice(info);
            self.ivars().drag.set(None);
            if let Some(choice) = choice {
                later(move |ui, _| choose_day(ui, choice));
                true
            } else {
                false
            }
        }
    }
);

impl DayCard {
    fn new(mtm: MainThreadMarker, day: usize, target: &AnyObject) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DayIvars {
            day,
            key: Cell::new(None),
            title: RefCell::new(String::new()),
            drag: Cell::new(None),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setImagePosition(NSCellImagePosition::ImageAbove);
        this.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        this.setFont(Some(&widgets::font(11.0, &Weight::Medium)));
        unsafe {
            this.setTarget(Some(target));
            this.setAction(Some(sel!(calendarDay:)));
        }
        this.registerForDraggedTypes(&NSArray::from_retained_slice(&[drop::wallpaper()]));
        this
    }

    fn captured_choice(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<DayChoice> {
        day_drag_matches(self.ivars().drag.get(), info.draggingSequenceNumber(), self.drop_choice(info))
    }

    fn drop_feedback(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
        let allowed = self.captured_choice(info).is_some();
        self.highlight(allowed);
        if allowed { NSDragOperation::Copy } else { NSDragOperation::None }
    }

    fn drop_choice(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<DayChoice> {
        // AppKit only returns a dragging source object for this application.
        info.draggingSource()?;
        let key = self.ivars().key.get()?;
        let item = drop::carried(info)?;
        let day = self.ivars().day;
        UI.with(|slot| {
            let slot = slot.try_borrow().ok()?;
            let ui = slot.as_ref()?;
            let list = current_list(ui, key)?;
            if !matches!(list.schedule, PlaylistSchedule::Weekly { .. }) || ui.library.position(item).is_none() {
                return None;
            }
            Some(DayChoice { key, day, item: Some(item) })
        })
    }

    fn content(&self, library: &Library, key: Key, item: Option<ItemId>, civil: Civil) {
        if self.ivars().key.replace(Some(key)) != Some(key) {
            self.ivars().drag.set(None);
            self.highlight(false);
        }
        let item = item.and_then(|id| library.position(id)).and_then(|index| library.items.get(index));
        let name = item.map_or_else(|| tr("No wallpaper scheduled"), |item| item.title.clone());
        self.ivars().title.replace(name);
        self.setImage(item.and_then(|item| item.image.as_deref()));
        self.clock(civil);
    }

    fn clock(&self, civil: Civil) {
        let day = self.ivars().day;
        let today = day == civil.weekday;
        let name = self.ivars().title.borrow();
        let day_label = if today { format!("{} · {}", tr(DAY_LABELS[day]), tr("Today")) } else { tr(DAY_LABELS[day]) };
        let title = format!("{day_label}\n{name}");
        self.setTitle(&widgets::raw(&title));
        self.setToolTip(Some(&widgets::raw(&format!("{} · {name}", tr(DAY_NAMES[day])))));
        let color = if today { NSColor::controlAccentColor() } else { NSColor::labelColor() };
        self.setContentTintColor(Some(&color));
    }

    fn clear(&self) {
        self.ivars().key.set(None);
        self.ivars().drag.set(None);
        self.ivars().title.borrow_mut().clear();
        self.setImage(None);
        self.setTitle(&widgets::raw(""));
        self.setToolTip(None);
        self.highlight(false);
    }
}

pub(super) fn day_menu(sender: &NSButton) {
    let Some(card) = sender.downcast_ref::<DayCard>() else { return };
    let Some(key) = card.ivars().key.get() else { return };
    let day = card.ivars().day;
    let menu = UI.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let ui = slot.as_ref()?;
        let list = current_list(ui, key)?;
        let PlaylistSchedule::Weekly { days } = &list.schedule else { return None };
        let mtm = sender.mtm();
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let target: &AnyObject = &ui.actions;
        let add = |item: Option<ItemId>, title: &str| {
            let entry = widgets::menu_item(mtm, "", sel!(calendarDayChoice:), Some(target), 0, None);
            entry.setTitle(&widgets::raw(title));
            entry.setState(isize::from(days[day] == item));
            if let Ok(payload) = serde_json::to_string(&DayChoice { key, day, item }) {
                unsafe { entry.setRepresentedObject(Some(&widgets::raw(&payload))) };
            }
            menu.addItem(&entry);
        };
        add(None, &tr("No wallpaper scheduled"));
        for id in &list.items {
            if let Some(item) = ui.library.position(*id).and_then(|index| ui.library.items.get(index)) {
                add(Some(*id), &item.title);
            }
        }
        Some(menu)
    });
    if let Some(menu) = menu {
        toolbar::drop_down(sender, &menu);
    }
}

pub(super) fn day_choice(sender: &NSMenuItem) {
    let choice = sender
        .representedObject()
        .and_then(|object| object.downcast::<NSString>().ok())
        .and_then(|value| serde_json::from_str::<DayChoice>(&value.to_string()).ok());
    if let Some(choice) = choice {
        later(move |ui, _| choose_day(ui, choice));
    }
}

pub struct Overview {
    pub view: Retained<NSView>,
    daily: Retained<DailyView>,
    week: [Retained<DayCard>; 7],
    height: Cell<f64>,
    civil: Cell<Civil>,
}

impl Overview {
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let view = NSView::new(mtm);
        let daily = DailyView::new(mtm);
        view.addSubview(&daily);
        let week = std::array::from_fn(|day| DayCard::new(mtm, day, target));
        for card in &week {
            view.addSubview(card);
        }
        view.setHidden(true);
        Self { view, daily, week, height: Cell::new(0.0), civil: Cell::new(Civil::now()) }
    }

    pub fn sync(&self, library: &Library, list: Option<&Playlist>) -> bool {
        let civil = Civil::now();
        self.civil.set(civil);
        let height = match list.map(|list| (&list.schedule, list)) {
            Some((PlaylistSchedule::Daily { slots }, list)) => {
                self.daily.setHidden(false);
                self.daily.sync(library, list, slots);
                for card in &self.week {
                    card.setHidden(true);
                    card.clear();
                }
                DAILY_HEIGHT
            }
            Some((PlaylistSchedule::Weekly { days }, list)) => {
                self.daily.setHidden(true);
                self.daily.clear();
                for (day, card) in self.week.iter().enumerate() {
                    card.setHidden(false);
                    card.content(library, Key::from(list), days[day], civil);
                }
                WEEK_HEIGHT
            }
            _ => return self.clear(),
        };
        self.view.setHidden(false);
        self.height.replace(height).to_bits() != height.to_bits()
    }

    pub fn clear(&self) -> bool {
        self.daily.clear();
        for card in &self.week {
            card.clear();
            card.setHidden(true);
        }
        self.view.setHidden(true);
        self.height.replace(0.0) > 0.0
    }

    pub fn height(&self) -> f64 {
        self.height.get()
    }

    pub fn layout(&self, width: f64, y: f64) {
        let height = self.height();
        if height <= 0.0 {
            return;
        }
        self.view.setFrame(CGRect::new(CGPoint::new(16.0, y), CGSize::new(width, height)));
        self.daily.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(width, height)));
        let gap = 4.0;
        let cell = ((width - gap * 6.0) / 7.0).max(1.0);
        for (day, card) in self.week.iter().enumerate() {
            let x = f64::from(u8::try_from(day).unwrap_or_default()) * (cell + gap);
            card.setFrame(CGRect::new(CGPoint::new(x, 2.0), CGSize::new(cell, height - 6.0)));
        }
    }

    pub fn clock(&self) {
        if self.height() <= 0.0 {
            return;
        }
        let now = Civil::now();
        if self.civil.replace(now) == now {
            return;
        }
        if self.daily.isHidden() {
            for card in &self.week {
                card.clock(now);
            }
        } else {
            self.daily.clock(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn slots() -> Vec<DailySlot> {
        [0, 360, 900].map(|start_minute| DailySlot { id: Uuid::new_v4(), start_minute, item: Uuid::new_v4() }).to_vec()
    }

    #[test]
    fn drag_boundary_is_exact_clamped_single_edit_and_rejects_replaced_neighbors() {
        let original = slots();
        let key = Key { id: Uuid::new_v4(), revision: 3 };
        let mut edit = boundary_at(key, &original, 150.0, 600.0).unwrap();
        assert_eq!(edit.slot, original[1].id);
        assert_eq!(bounded_boundary(&original, edit, 0), Some(5));
        assert_eq!(bounded_boundary(&original, edit, 1200), Some(895));
        edit.preview = 450;
        let next = edited_boundary(&original, edit).unwrap();
        assert_eq!(next[0], original[0]);
        assert_eq!(next[1].id, original[1].id);
        assert_eq!(next[1].start_minute, 450);
        assert_eq!(next[2], original[2]);
        let mut stale = original.clone();
        stale[2].id = Uuid::new_v4();
        assert!(edited_boundary(&stale, edit).is_none());
        assert_eq!(minute_at(f64::NAN, 600.0), 0);
    }

    #[test]
    fn weekday_drag_rejects_replaced_revision_or_sequence_and_cleared_capture() {
        let choice = DayChoice { key: Key { id: Uuid::new_v4(), revision: 3 }, day: 2, item: Some(Uuid::new_v4()) };
        let capture = Some(DayDrag { sequence: 17, choice });
        assert_eq!(day_drag_matches(capture, 17, Some(choice)), Some(choice));
        assert_eq!(day_drag_matches(capture, 18, Some(choice)), None);
        let mut newer = choice;
        newer.key.revision += 1;
        assert_eq!(day_drag_matches(capture, 17, Some(newer)), None);
        assert_eq!(day_drag_matches(None, 17, Some(choice)), None);
        assert_eq!(day_drag_matches(capture, 17, None), None);
    }

    #[test]
    fn week_drop_is_atomic_unique_membership_and_bounds() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let (items, days) = day_edit(&[a], [None; 7], 2, Some(b)).unwrap();
        assert_eq!(items, Some(vec![a, b]));
        assert_eq!(days[2], Some(b));
        let (items, next) = day_edit(&[a, b], days, 0, Some(a)).unwrap();
        assert_eq!(items, None);
        assert_eq!(next[0], Some(a));
        assert!(day_edit(&[a, b], next, 7, Some(a)).is_none());
        assert!(day_edit(&[a, b], next, 0, Some(a)).is_none());
    }

    #[test]
    fn daily_visualization_is_bounded_and_civil_midnight_is_real() {
        let original = (0..DAY)
            .map(|start_minute| DailySlot { id: Uuid::new_v4(), start_minute, item: Uuid::new_v4() })
            .collect::<Vec<_>>();
        let runs = visual_spans(&original);
        assert!(runs.len() <= VISUAL_COLUMNS);
        assert_eq!(runs.first().unwrap().0, 0);
        assert_eq!(runs.last().unwrap().1, DAY);
        let utc: jiff::Zoned = "2026-03-29T01:59:00+01:00[Europe/Warsaw]".parse().unwrap();
        assert_eq!(Civil::from_zoned(&utc), Civil { weekday: 6, minute: 119 });
        let after: jiff::Zoned = "2026-03-29T03:00:00+02:00[Europe/Warsaw]".parse().unwrap();
        assert_eq!(Civil::from_zoned(&after), Civil { weekday: 6, minute: 180 });
    }
}
