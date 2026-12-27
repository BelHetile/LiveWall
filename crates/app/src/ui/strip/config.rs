use std::cell::{Cell, RefCell};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSButton, NSColor, NSDatePicker, NSDatePickerElementFlags, NSDatePickerStyle,
    NSLineBreakMode, NSPopUpButton, NSPopover, NSPopoverBehavior, NSPopoverDelegate, NSScrollView,
    NSSlider, NSTextAlignment, NSTextField, NSUserInterfaceLayoutOrientation, NSView,
    NSViewController,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect};
use objc2_foundation::{NSDate, NSNotification, NSObject, NSObjectProtocol, NSTimeZone};
use serde_json::{Value, json};

use crate::hotkey;
use crate::i18n::{self, tr};
use crate::playlist::{Change, DAY_MINUTES, EntryId, PlaylistId};
use crate::ui::controls::{self, value_field};
use crate::ui::recorder::{Bind, Recorder};
use crate::ui::settings::form::{Builder, Form, row, titles};
use crate::ui::settings::{STYLES, pick};
use crate::ui::thumb::Thumb;
use crate::ui::view::{Library, Playlist};
use crate::ui::{layout, ns, submit};

const INSET: CGFloat = 20.0;
const PICTURE: (CGFloat, CGFloat) = (38.0, 24.0);
const PICTURE_RADIUS: CGFloat = 4.0;
const CONTROL_WIDTH: CGFloat = 220.0;
const TITLE_WIDTH: CGFloat = 130.0;
const FROM_WIDTH: CGFloat = 62.0;
const ROWS_HEIGHT: CGFloat = 280.0;

const CHANGE: isize = 1;
const EVERY: isize = 2;
const MINUTES: isize = 3;
const ORDER: isize = 4;
const ON_END: isize = 5;
const WHILE_PAUSED: isize = 6;
const BEGIN_FIRST: isize = 7;
const INTRO: isize = 8;
const TRANSITION: isize = 9;
const DURATION: isize = 10;

const CHANGES: [(&str, (Change, &str)); 4] = [
    (i18n::key("On a Timer"), (Change::Timer, "timer")),
    (
        i18n::key("By Time of Day"),
        (Change::TimeOfDay, "time-of-day"),
    ),
    (
        i18n::key("By Day of the Week"),
        (Change::DayOfWeek, "day-of-week"),
    ),
    (i18n::key("Manually"), (Change::Manual, "manual")),
];
const INTERVALS: [(&str, u32); 7] = [
    (i18n::key("1 Minute"), 1),
    (i18n::key("5 Minutes"), 5),
    (i18n::key("15 Minutes"), 15),
    (i18n::key("30 Minutes"), 30),
    (i18n::key("1 Hour"), 60),
    (i18n::key("3 Hours"), 180),
    (i18n::key("24 Hours"), 1440),
];
const ORDERS: [(&str, bool); 2] = [
    (i18n::key("In Order"), false),
    (i18n::key("Shuffled"), true),
];
const CHECKS: [(isize, &str, &str); 4] = [
    (
        ON_END,
        i18n::key("Change When a Video Ends"),
        "on_video_end",
    ),
    (
        WHILE_PAUSED,
        i18n::key("Change While Paused"),
        "while_paused",
    ),
    (
        BEGIN_FIRST,
        i18n::key("Always Begin with the First Wallpaper"),
        "begin_first",
    ),
    (INTRO, i18n::key("First Wallpaper at Startup Only"), "intro"),
];

fn transitions() -> Vec<(&'static str, Option<&'static str>)> {
    let mut all = vec![
        (i18n::key("Same as Settings"), None),
        (i18n::key("None"), Some("none")),
    ];
    all.extend(STYLES.iter().map(|(title, kind)| (*title, Some(*kind))));
    all.push((i18n::key("Random Style"), Some("random")));
    return all;
}

#[derive(PartialEq)]
struct Shape {
    change: Change,
    custom: bool,
    timed: bool,
    slots: Vec<EntryId>,
    problem: Option<String>,
}

struct End {
    entry: EntryId,
    from: Retained<NSTextField>,
    picker: Option<Retained<NSDatePicker>>,
}

struct Parts {
    shape: Shape,
    checks: Vec<Retained<NSButton>>,
    popups: Vec<Retained<NSPopUpButton>>,
    knobs: Vec<(Retained<NSSlider>, Retained<NSTextField>)>,
    minutes: Option<Retained<NSTextField>>,
    ends: Vec<End>,
    reset: Option<Retained<NSButton>>,
    recorder: Retained<Recorder>,
}

struct ConfigIvars {
    playlist: PlaylistId,
    popover: Retained<NSPopover>,
    root: Retained<NSView>,
    custom: Cell<bool>,
    parts: RefCell<Option<Parts>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ConfigIvars]
    struct Config;

    unsafe impl NSObjectProtocol for Config {}

    impl Config {
        #[unsafe(method(toggle:))]
        fn toggle(&self, sender: &NSButton) {
            if let Some((_, _, key)) = CHECKS.iter().find(|(tag, _, _)| *tag == sender.tag()) {
                self.patch(json!({ *key: controls::is_on(sender) }));
            }
        }

        #[unsafe(method(choose:))]
        fn choose(&self, sender: &NSPopUpButton) {
            if let Ok(index) = usize::try_from(sender.indexOfSelectedItem()) {
                self.chosen(sender.tag(), index);
            }
        }

        #[unsafe(method(slide:))]
        fn slide(&self, sender: &NSSlider) {
            let value = sender.doubleValue().round();
            self.show_duration(value);
            if !controls::dragging(self.mtm()) {
                self.duration(value);
            }
        }

        #[unsafe(method(typed:))]
        fn typed(&self, sender: &NSTextField) {
            if sender.tag() == MINUTES {
                let minutes = sender.doubleValue().round().clamp(1.0, f64::from(DAY_MINUTES));
                sender.setDoubleValue(minutes);
                self.patch(json!({ "minutes": whole(minutes) }));
            } else {
                let value = sender.doubleValue().clamp(200.0, 3000.0);
                self.show_duration(value);
                self.duration(value);
            }
        }

        #[unsafe(method(end:))]
        fn end(&self, sender: &NSDatePicker) {
            let minutes = whole(sender.dateValue().timeIntervalSince1970() / 60.0);
            let entry = usize::try_from(sender.tag())
                .ok()
                .and_then(|index| Some(self.ivars().parts.borrow().as_ref()?.ends.get(index)?.entry));
            let playlist = self.ivars().playlist;
            if let Some(entry) = entry {
                submit(move |app| Some(app.set_slot_end(playlist, entry, Some(minutes))));
            }
        }

        #[unsafe(method(share:))]
        fn share(&self, _sender: Option<&AnyObject>) {
            let playlist = self.ivars().playlist;
            submit(move |app| {
                let ends: Vec<EntryId> = app
                    .library()
                    .playlist(playlist)?
                    .entries
                    .iter()
                    .filter(|entry| entry.ends.is_some())
                    .map(|entry| entry.id)
                    .collect();
                ends.into_iter()
                    .map(|entry| app.set_slot_end(playlist, entry, None))
                    .last()
            });
        }
    }

    unsafe impl NSPopoverDelegate for Config {
        #[unsafe(method(popoverDidClose:))]
        fn popover_did_close(&self, _notification: &NSNotification) {
            let closed = self.ivars().playlist;
            DispatchQueue::main().exec_async(move || {
                CONFIG.with_borrow_mut(|slot| {
                    if slot.as_ref().is_some_and(|config| {
                        config.ivars().playlist == closed && !config.ivars().popover.isShown()
                    }) {
                        *slot = None;
                    }
                });
            });
        }
    }
);

thread_local! {
    static CONFIG: RefCell<Option<Retained<Config>>> = const { RefCell::new(None) };
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole(value: f64) -> u16 {
    return value.round() as u16;
}

pub(super) fn close() -> bool {
    let Some(config) = CONFIG.take() else {
        return false;
    };
    config.ivars().popover.close();
    return true;
}

pub(super) fn open(
    mtm: MainThreadMarker,
    library: &Library,
    list: &Playlist,
) -> Retained<NSPopover> {
    let root = NSView::new(mtm);
    let controller = NSViewController::new(mtm);
    controller.setView(&root);
    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Semitransient);
    popover.setContentViewController(Some(&controller));
    let config = Config::alloc(mtm).set_ivars(ConfigIvars {
        playlist: list.model.id,
        popover: popover.clone(),
        root,
        custom: Cell::new(false),
        parts: RefCell::new(None),
    });
    let config: Retained<Config> = unsafe { msg_send![super(config), init] };
    popover.setDelegate(Some(ProtocolObject::from_ref(&*config)));
    config.show(library, list);
    CONFIG.set(Some(config));
    return popover;
}

pub(super) fn sync(library: &Library) {
    let Some(config) = CONFIG.with_borrow(Clone::clone) else {
        return;
    };
    match library.playlist(Some(config.ivars().playlist)) {
        Some(list) => config.show(library, list),
        None => {
            close();
        }
    }
}

impl Config {
    fn patch(&self, patch: Value) {
        let playlist = self.ivars().playlist;
        submit(move |app| Some(app.set_playlist(playlist, &patch)));
    }

    fn duration(&self, value: f64) {
        self.patch(json!({ "transition": { "duration": value / 1000.0 } }));
    }

    fn show_duration(&self, value: f64) {
        if let Some(parts) = self.ivars().parts.borrow().as_ref() {
            for (slider, field) in &parts.knobs {
                slider.setDoubleValue(value);
                field.setDoubleValue(value);
            }
        }
    }

    fn chosen(&self, tag: isize, index: usize) {
        let patch = match tag {
            CHANGE => CHANGES
                .get(index)
                .map(|(_, (_, name))| json!({ "change": name })),
            EVERY => {
                self.ivars().custom.set(index >= INTERVALS.len());
                Some(
                    INTERVALS
                        .get(index)
                        .map_or_else(|| json!({}), |(_, minutes)| json!({ "minutes": minutes })),
                )
            }
            ORDER => ORDERS
                .get(index)
                .map(|(_, shuffle)| json!({ "shuffle": shuffle })),
            TRANSITION => transitions().get(index).map(|(_, kind)| match kind {
                Some(kind) => json!({ "transition": { "kind": kind } }),
                None => json!({ "transition": null }),
            }),
            _ => None,
        };
        if let Some(patch) = patch {
            self.patch(patch);
        }
    }

    fn show(&self, library: &Library, list: &Playlist) {
        let model = &list.model;
        let known = INTERVALS
            .iter()
            .any(|(_, minutes)| *minutes == model.minutes);
        let kind = model
            .transition
            .as_ref()
            .and_then(|transition| transition.kind);
        let shape = Shape {
            change: model.change,
            custom: self.ivars().custom.get() || !known,
            timed: kind.is_some_and(|kind| kind != proto::TransitionKind::None),
            slots: if model.change == Change::TimeOfDay {
                list.entries.iter().map(|entry| entry.id).collect()
            } else {
                Vec::new()
            },
            problem: list.hotkey_problem.clone(),
        };
        let fresh = self
            .ivars()
            .parts
            .borrow()
            .as_ref()
            .is_none_or(|parts| parts.shape != shape);
        if fresh {
            let parts = self.build(library, list, shape);
            self.ivars().parts.replace(Some(parts));
        }
        if let Some(parts) = self.ivars().parts.borrow().as_ref() {
            parts.sync(list);
        }
        if fresh {
            let ivars = self.ivars();
            ivars.popover.setContentSize(ivars.root.fittingSize());
        }
    }

    fn build(&self, library: &Library, list: &Playlist, shape: Shape) -> Parts {
        let mtm = self.mtm();
        let mut build = Builder::new(mtm, self.retain());
        let mut form = Form::new(mtm);
        let change = build.choice(&titles(&CHANGES), CHANGE);
        form.section(&tr("Change Wallpaper"), &change);
        let mut minutes = None;
        let mut ends = Vec::new();
        let mut reset = None;
        match shape.change {
            Change::Timer => {
                let mut names = titles(&INTERVALS);
                names.push(tr("Custom…"));
                let every = build.choice(&names, EVERY);
                if shape.custom {
                    let field = value_field(mtm, "", &format!(" {}", tr("min")), 0);
                    field.setTag(MINUTES);
                    unsafe {
                        field.setTarget(Some(self));
                        field.setAction(Some(sel!(typed:)));
                    }
                    form.line(&tr("Every"), &row(mtm, &[&every, &field]));
                    minutes = Some(field);
                } else {
                    form.line(&tr("Every"), &every);
                }
                form.line(&tr("Order"), &build.choice(&titles(&ORDERS), ORDER));
                for (tag, title, _) in CHECKS {
                    let check = build.check(&tr(title), tag);
                    if tag == INTRO {
                        form.indented(&check);
                    } else {
                        form.row(&check);
                    }
                }
            }
            Change::TimeOfDay => {
                ends = self.ends(library, list);
                if !ends.is_empty() {
                    form.line(&tr("Schedule"), &self.schedule(library, list, &ends));
                }
                let button = unsafe {
                    NSButton::buttonWithTitle_target_action(
                        &ns(&tr("Share the Day Equally")),
                        Some(self),
                        Some(sel!(share:)),
                        mtm,
                    )
                };
                form.row(&button);
                reset = Some(button);
            }
            Change::DayOfWeek => {
                form.note(&tr("Up to 7 wallpapers share the week."), 0.0);
            }
            Change::Manual => {
                form.line(&tr("Order"), &build.choice(&titles(&ORDERS), ORDER));
                form.note(
                    &tr("The wallpaper changes only with Previous, Next or Random."),
                    0.0,
                );
            }
        }
        let names: Vec<String> = transitions().iter().map(|(title, _)| tr(title)).collect();
        form.section(&tr("Transition"), &build.choice(&names, TRANSITION));
        if shape.timed {
            let (knob, _) = build.knob(200.0, 3000.0, &format!(" {}", tr("ms")), DURATION);
            form.line(&tr("Duration"), &knob);
        }
        let recorder = Recorder::new(mtm, Bind::Playlist(list.model.id));
        recorder.setToolTip(Some(&ns(&tr(
            "Click, then press a shortcut. ⌫ clears it, ⎋ cancels.",
        ))));
        form.section(&tr("Shortcut"), &recorder);
        if let Some(problem) = &shape.problem {
            form.note(problem, 0.0);
        }
        for popup in &build.popups {
            layout::fixed_width(popup, CONTROL_WIDTH);
        }
        layout::fixed_width(&recorder, CONTROL_WIDTH);
        let root = &self.ivars().root;
        for old in &root.subviews() {
            old.removeFromSuperview();
        }
        let grid = form.view();
        root.addSubview(&grid);
        layout::pin(&grid, root, INSET);
        return Parts {
            shape,
            checks: build.checks,
            popups: build.popups,
            knobs: build.knobs,
            minutes,
            ends,
            reset,
            recorder,
        };
    }

    fn ends(&self, library: &Library, list: &Playlist) -> Vec<End> {
        let mtm = self.mtm();
        let fixed = list.model.entries.last().map(|entry| entry.id);
        return list
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let from = controls::label(mtm, "");
                from.setAlignment(NSTextAlignment::Right);
                from.setTextColor(Some(&NSColor::secondaryLabelColor()));
                layout::fixed_width(&from, FROM_WIDTH);
                let picker = (Some(entry.id) != fixed).then(|| {
                    let picker = NSDatePicker::new(mtm);
                    picker.setDatePickerStyle(NSDatePickerStyle::TextFieldAndStepper);
                    picker.setDatePickerElements(NSDatePickerElementFlags::HourMinute);
                    picker.setTimeZone(Some(&NSTimeZone::timeZoneForSecondsFromGMT(0)));
                    picker.setTag(isize::try_from(index).unwrap_or(0));
                    picker.setAccessibilityLabel(Some(&ns(&library.items[entry.item].title)));
                    unsafe {
                        picker.setTarget(Some(self));
                        picker.setAction(Some(sel!(end:)));
                    }
                    return picker;
                });
                return End {
                    entry: entry.id,
                    from,
                    picker,
                };
            })
            .collect();
    }

    fn schedule(&self, library: &Library, list: &Playlist, ends: &[End]) -> Retained<NSView> {
        let mtm = self.mtm();
        let rows: Vec<Retained<NSView>> = list
            .entries
            .iter()
            .zip(ends)
            .map(|(entry, end)| {
                let item = &library.items[entry.item];
                let picture = Thumb::new(mtm, PICTURE_RADIUS);
                picture.show(item.image.as_deref());
                layout::fixed_width(&picture, PICTURE.0);
                picture
                    .heightAnchor()
                    .constraintEqualToConstant(PICTURE.1)
                    .setActive(true);
                let title = controls::label(mtm, &item.title);
                title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                layout::fixed_width(&title, TITLE_WIDTH);
                let until: Retained<NSView> = match &end.picker {
                    Some(picker) => controls::view(picker),
                    None => controls::view(&controls::label(mtm, &i18n::clock(DAY_MINUTES))),
                };
                return row(mtm, &[&picture, &title, &end.from, &until]);
            })
            .collect();
        let views: Vec<&NSView> = rows.iter().map(|view| &**view).collect();
        let stack = controls::stack(mtm, &views, NSUserInterfaceLayoutOrientation::Vertical);
        let size = stack.fittingSize();
        if size.height <= ROWS_HEIGHT {
            return Retained::into_super(stack);
        }
        stack.setTranslatesAutoresizingMaskIntoConstraints(true);
        stack.setFrame(CGRect::new(CGPoint::ZERO, size));
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setDocumentView(Some(&stack));
        layout::fixed_width(&scroll, size.width + INSET);
        scroll
            .heightAnchor()
            .constraintEqualToConstant(ROWS_HEIGHT)
            .setActive(true);
        scroll
            .contentView()
            .scrollToPoint(CGPoint::new(0.0, size.height - ROWS_HEIGHT));
        return Retained::into_super(scroll);
    }
}

fn date(minutes: u16) -> Retained<NSDate> {
    return NSDate::dateWithTimeIntervalSince1970(f64::from(minutes) * 60.0);
}

fn limits(list: &Playlist, at: usize) -> (u16, u16) {
    let entries = &list.model.entries;
    let step = |distance: usize| u16::try_from(distance).unwrap_or(DAY_MINUTES);
    let low = entries[..at]
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, entry)| Some(entry.ends?.saturating_add(step(at - index))))
        .unwrap_or_else(|| step(at + 1));
    let high = entries
        .iter()
        .enumerate()
        .skip(at + 1)
        .find_map(|(index, entry)| Some(entry.ends?.saturating_sub(step(index - at))))
        .unwrap_or_else(|| DAY_MINUTES.saturating_sub(step(entries.len() - 1 - at)));
    return (low, high.max(low));
}

impl Parts {
    fn sync(&self, list: &Playlist) {
        let model = &list.model;
        for check in &self.checks {
            let on = match check.tag() {
                ON_END => model.on_video_end,
                WHILE_PAUSED => model.while_paused,
                BEGIN_FIRST => model.begin_first,
                INTRO => {
                    check.setEnabled(model.begin_first);
                    model.intro
                }
                _ => continue,
            };
            check.setState(controls::state(on));
        }
        for popup in &self.popups {
            self.sync_popup(popup, list);
        }
        if let Some(field) = &self.minutes
            && field.currentEditor().is_none()
        {
            field.setDoubleValue(f64::from(model.minutes));
        }
        let duration = model
            .transition
            .as_ref()
            .and_then(|transition| transition.duration)
            .unwrap_or(proto::Transition::DEFAULT_DURATION);
        for (slider, field) in &self.knobs {
            slider.setDoubleValue((duration * 1000.0).round());
            field.setDoubleValue((duration * 1000.0).round());
        }
        let slots = model.slots();
        for (end, entry) in self.ends.iter().zip(&list.entries) {
            let Some((_, from, to)) = slots.get(entry.at) else {
                continue;
            };
            end.from
                .setStringValue(&ns(&format!("{} –", i18n::clock(*from))));
            if let Some(picker) = &end.picker {
                let (low, high) = limits(list, entry.at);
                picker.setMinDate(Some(&date(low)));
                picker.setMaxDate(Some(&date(high)));
                if whole(picker.dateValue().timeIntervalSince1970() / 60.0) != *to {
                    picker.setDateValue(&date(*to));
                }
            }
        }
        if let Some(reset) = &self.reset {
            reset.setEnabled(model.entries.iter().any(|entry| entry.ends.is_some()));
        }
        self.recorder
            .show_text(model.hotkey.as_ref().map(hotkey::display).as_deref());
    }

    fn sync_popup(&self, popup: &NSPopUpButton, list: &Playlist) {
        let model = &list.model;
        match popup.tag() {
            CHANGE => pick(
                popup,
                CHANGES.len(),
                CHANGES
                    .iter()
                    .position(|(_, (change, _))| *change == model.change),
                "",
            ),
            EVERY => {
                let known = INTERVALS
                    .iter()
                    .position(|(_, minutes)| *minutes == model.minutes)
                    .filter(|_| !self.shape.custom)
                    .unwrap_or(INTERVALS.len());
                pick(popup, INTERVALS.len() + 1, Some(known), "");
            }
            ORDER => pick(popup, ORDERS.len(), Some(usize::from(model.shuffle)), ""),
            TRANSITION => {
                let kind = model
                    .transition
                    .as_ref()
                    .and_then(|transition| transition.kind)
                    .map(proto::TransitionKind::as_str);
                let all = transitions();
                pick(
                    popup,
                    all.len(),
                    all.iter().position(|(_, name)| *name == kind),
                    kind.unwrap_or_default(),
                );
            }
            _ => {}
        }
    }
}
