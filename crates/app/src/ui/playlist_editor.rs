//! A native playlist schedule editor: stable draft slot UUIDs, contiguous
//! civil-time boundaries and real member UUIDs. Edits are submitted together.

mod schedule_input;

use std::cell::{Cell, RefCell};

use schedule_input::{MemberIndex, parse_minute, time, valid_boundary};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSControl, NSControlStateValueOff, NSControlStateValueOn, NSControlTextEditingDelegate, NSEvent,
    NSLayoutAttribute, NSMenu, NSMenuItem, NSPopUpButton, NSScrollView, NSSegmentedControl, NSStackView, NSSwitch,
    NSTextField, NSTextFieldDelegate, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol};
use objc2_quartz_core::{CALayer, CATransaction};
use proto::{KeyCombo, Transition, TransitionKind};
use uuid::Uuid;

use crate::i18n::tr;
use crate::model::{DailySlot, ItemId, Playlist, PlaylistSchedule, equal_daily_slots, repeat_weekly_days};
use crate::playlist::IntervalDraft;
use crate::ui::settings::{Bind, RecorderView};
use crate::ui::widgets::{self, Weight};

const MAX_SLOTS: usize = 1440;
const INVALID_BOUNDARY: &str = "Enter a time between the starts of the parts before and after, for example 07:30.";
const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Timer,
    Daily,
    Weekly,
    Manual,
}

impl Mode {
    const ALL: [Self; 4] = [Self::Timer, Self::Daily, Self::Weekly, Self::Manual];
    fn index(self) -> isize {
        Self::ALL.iter().position(|mode| *mode == self).and_then(|i| isize::try_from(i).ok()).unwrap_or_default()
    }

    fn from_schedule(schedule: &PlaylistSchedule) -> Self {
        match schedule {
            PlaylistSchedule::Timer => Self::Timer,
            PlaylistSchedule::Daily { .. } => Self::Daily,
            PlaylistSchedule::Weekly { .. } => Self::Weekly,
            PlaylistSchedule::Manual => Self::Manual,
        }
    }
}

#[derive(Clone)]
struct Member {
    id: ItemId,
    name: String,
}

struct Draft {
    mode: Mode,
    daily: Vec<DailySlot>,
    weekly: [Option<ItemId>; 7],
    selected: usize,
    interval: IntervalDraft,
}

impl Draft {
    fn new(schedule: &PlaylistSchedule, members: &[Member], interval: u32) -> Self {
        let ids: Vec<_> = members.iter().map(|member| member.id).collect();
        let daily = match schedule {
            PlaylistSchedule::Daily { slots } => slots.clone(),
            _ => equal_daily_slots(&ids[..ids.len().min(MAX_SLOTS)]).unwrap_or_default(),
        };
        let weekly = match schedule {
            PlaylistSchedule::Weekly { days } => *days,
            _ => repeat_weekly_days(&ids),
        };
        Self { mode: Mode::from_schedule(schedule), daily, weekly, selected: 0, interval: IntervalDraft::new(interval) }
    }

    fn switch_mode(&mut self, mode: Mode, timer_input: &str) {
        if self.mode == Mode::Timer && mode != Mode::Timer {
            self.interval.leave_timer(timer_input);
        }
        self.mode = mode;
        self.selected = 0;
    }

    fn interval(&self, timer_input: &str) -> Option<u32> {
        self.interval.value(self.mode == Mode::Timer, timer_input)
    }

    fn wire(&self) -> proto::PlaylistSchedule {
        match self.mode {
            Mode::Timer => proto::PlaylistSchedule::Timer,
            Mode::Manual => proto::PlaylistSchedule::Manual,
            Mode::Daily => proto::PlaylistSchedule::Daily {
                slots: self
                    .daily
                    .iter()
                    .map(|slot| proto::DailySlot {
                        id: slot.id.to_string(),
                        start_minute: slot.start_minute,
                        item: slot.item.to_string(),
                    })
                    .collect(),
            },
            Mode::Weekly => proto::PlaylistSchedule::Weekly { days: self.weekly.map(|id| id.map(|id| id.to_string())) },
        }
    }
}

fn equalize(slots: &mut [DailySlot]) {
    let count = slots.len();
    if count == 0 {
        return;
    }
    for (index, slot) in slots.iter_mut().enumerate() {
        slot.start_minute = u16::try_from(index * 1440 / count).unwrap_or(0);
    }
}

fn add_segment(slots: &mut Vec<DailySlot>, requested: usize, fallback: Option<ItemId>) -> Option<usize> {
    if slots.len() >= MAX_SLOTS {
        return None;
    }
    if slots.is_empty() {
        slots.push(DailySlot { id: Uuid::new_v4(), start_minute: 0, item: fallback? });
        return Some(0);
    }
    let room = |index: usize| slots.get(index + 1).map_or(1440, |next| next.start_minute) - slots[index].start_minute;
    let at = if requested < slots.len() && room(requested) > 1 {
        requested
    } else {
        (0..slots.len()).max_by_key(|index| room(*index))?
    };
    let length = room(at);
    if length <= 1 {
        return None;
    }
    let start_minute = slots[at].start_minute + length / 2;
    let item = slots[at].item;
    slots.insert(at + 1, DailySlot { id: Uuid::new_v4(), start_minute, item });
    Some(at + 1)
}

fn remove_segment(slots: &mut Vec<DailySlot>, at: usize) -> usize {
    if at < slots.len() {
        slots.remove(at);
        if let Some(first) = slots.first_mut() {
            first.start_minute = 0;
        }
    }
    at.min(slots.len().saturating_sub(1))
}

fn popup(mtm: MainThreadMarker, width: f64) -> Retained<NSPopUpButton> {
    let button = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    button.widthAnchor().constraintEqualToConstant(width).setActive(true);
    button
}

fn toggle(mtm: MainThreadMarker, value: bool) -> Retained<NSSwitch> {
    let toggle = NSSwitch::new(mtm);
    toggle.setState(if value { NSControlStateValueOn } else { NSControlStateValueOff });
    toggle
}

fn is_on(control: &NSSwitch) -> bool {
    control.state() == NSControlStateValueOn
}

fn assign_control(control: &objc2_app_kit::NSControl, target: &AnyObject, action: Sel) {
    unsafe {
        control.setTarget(Some(target));
        control.setAction(Some(action));
    }
}

fn member_menu(mtm: MainThreadMarker, members: &[Member], empty: bool) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    if empty {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&widgets::ns("No wallpaper scheduled"));
        menu.addItem(&item);
    }
    for member in members {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&widgets::raw(&member.name));
        widgets::bind_menu_id(&item, member.id);
        menu.addItem(&item);
    }
    menu
}

fn select_member(control: &NSPopUpButton, id: Option<ItemId>) {
    if let Some(menu) = control.menu() {
        let position = menu.itemArray().iter().position(|item| widgets::menu_id(&item) == id);
        control.selectItemAtIndex(position.and_then(|i| isize::try_from(i).ok()).unwrap_or(-1));
    }
}

fn selected_member(control: &NSPopUpButton) -> Option<ItemId> {
    control.selectedItem().and_then(|item| widgets::menu_id(&item))
}

fn title(ivars: &ScheduleIvars, id: ItemId) -> String {
    ivars.index.get(id).and_then(|at| ivars.members.get(at)).map_or_else(|| tr("No Wallpaper"), |m| m.name.clone())
}

const TIMELINE_COLUMNS: usize = 240;
const TIMELINE_WIDTH: f64 = 490.0;
const TIMELINE_HEIGHT: f64 = 26.0;

fn slot_at(slots: &[DailySlot], minute: u16) -> Option<usize> {
    slots.partition_point(|slot| slot.start_minute <= minute.min(1439)).checked_sub(1)
}

fn timeline_runs(slots: &[DailySlot]) -> Vec<(usize, usize, usize)> {
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    for column in 0..TIMELINE_COLUMNS {
        let minute = u16::try_from(column * 1440 / TIMELINE_COLUMNS).unwrap_or_default();
        let Some(slot) = slot_at(slots, minute) else { continue };
        if let Some(last) = runs.last_mut()
            && last.2 == slot
        {
            last.1 = column + 1;
        } else {
            runs.push((column, column + 1, slot));
        }
    }
    runs
}

define_class!(
    #[unsafe(super(NSControl))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<u16>]
    struct Timeline;

    impl Timeline {
        #[unsafe(method(mouseDown:))]
        fn click(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None).x;
            let fraction = (at / self.bounds().size.width.max(1.0)).clamp(0.0, 0.999_999);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            self.ivars().set((fraction * 1440.0).floor() as u16);
            unsafe { self.sendAction_to(self.action(), self.target().as_deref()) };
        }
    }
);

impl Timeline {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(0));
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        this.widthAnchor().constraintEqualToConstant(TIMELINE_WIDTH).setActive(true);
        this.heightAnchor().constraintEqualToConstant(TIMELINE_HEIGHT).setActive(true);
        this.setToolTip(Some(&widgets::ns("Click a part of the day to change it")));
        if let Some(layer) = this.layer() {
            layer.setMasksToBounds(true);
            layer.setCornerRadius(7.0);
            layer.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
        }
        this
    }

    fn render(&self, slots: &[DailySlot], selected: usize) {
        let Some(host) = self.layer() else { return };
        let mtm = self.mtm();
        let scale = TIMELINE_WIDTH / f64::from(u32::try_from(TIMELINE_COLUMNS).unwrap_or_default());
        let index = |value: usize| f64::from(u32::try_from(value).unwrap_or_default());
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe { host.setSublayers(None) };
        for (start, end, at) in timeline_runs(slots) {
            let tile = CALayer::new();
            let opacity = if at == selected {
                0.95
            } else if at % 2 == 0 {
                0.45
            } else {
                0.25
            };
            tile.setBackgroundColor(Some(&widgets::cg(
                mtm,
                &NSColor::controlAccentColor().colorWithAlphaComponent(opacity),
            )));
            tile.setFrame(CGRect::new(
                CGPoint::new(index(start) * scale, 0.0),
                CGSize::new((index(end - start) * scale - 0.8).max(1.0), TIMELINE_HEIGHT),
            ));
            host.addSublayer(&tile);
        }
        if let Some(slot) = slots.get(selected) {
            let end = slots.get(selected + 1).map_or(1440, |next| next.start_minute);
            let unit = TIMELINE_WIDTH / 1440.0;
            let outline = CALayer::new();
            outline.setBorderColor(Some(&widgets::cg(mtm, &NSColor::labelColor())));
            outline.setBorderWidth(1.5);
            outline.setFrame(CGRect::new(
                CGPoint::new(f64::from(slot.start_minute) * unit, 0.0),
                CGSize::new((f64::from(end - slot.start_minute) * unit).max(1.0), TIMELINE_HEIGHT),
            ));
            host.addSublayer(&outline);
        }
        CATransaction::commit();
    }
}

struct ScheduleIvars {
    draft: RefCell<Draft>,
    members: Vec<Member>,
    index: MemberIndex,
    mode: Retained<NSSegmentedControl>,
    choices: Retained<NSPopUpButton>,
    member: Retained<NSPopUpButton>,
    start: Retained<NSTextField>,
    hint: Retained<NSTextField>,
    error: Retained<NSTextField>,
    add: Retained<NSButton>,
    remove: Retained<NSButton>,
    equal: Retained<NSButton>,
    choices_row: Retained<NSView>,
    timeline: Retained<Timeline>,
    timeline_row: Retained<NSView>,
    weekdays: [Retained<NSButton>; 7],
    week_row: Retained<NSView>,
    open_day: Cell<Option<usize>>,
    member_row: Retained<NSView>,
    boundary_row: Retained<NSView>,
    tools: Retained<NSView>,
    interval: Retained<NSTextField>,
    duration: Retained<NSTextField>,
    automatic: Retained<NSSwitch>,
    shuffle: Retained<NSSwitch>,
    wait_end: Retained<NSSwitch>,
    change_paused: Retained<NSSwitch>,
    start_first: Retained<NSSwitch>,
    rendering: Cell<bool>,
    stack: Retained<NSStackView>,
    document: Retained<widgets::Flipped>,
    daily_menu: RefCell<Option<Retained<NSMenu>>>,
    weekly_menu: RefCell<Option<Retained<NSMenu>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScheduleIvars]
    struct ScheduleControl;

    unsafe impl NSObjectProtocol for ScheduleControl {}

    impl ScheduleControl {
        #[unsafe(method(modeChanged:))]
        fn mode_changed(&self, _sender: &NSSegmentedControl) {
            if self.ivars().rendering.get() { return }
            if self.capture().is_err() {
                self.ivars().mode.setSelectedSegment(self.ivars().draft.borrow().mode.index());
                return;
            }
            let index = usize::try_from(self.ivars().mode.selectedSegment()).unwrap_or(0);
            let mode = Mode::ALL.get(index).copied().unwrap_or(Mode::Timer);
            let timer_input = self.ivars().interval.stringValue().to_string();
            self.ivars().draft.borrow_mut().switch_mode(mode, &timer_input);
            self.render();
        }

        #[unsafe(method(transitionChanged:))]
        fn transition_changed(&self, sender: &NSPopUpButton) {
            self.ivars().duration.setEnabled(duration_enabled(usize::try_from(sender.indexOfSelectedItem()).unwrap_or_default()));
        }

        #[unsafe(method(slotChanged:))]
        fn slot_changed(&self, sender: &NSPopUpButton) {
            if self.ivars().rendering.get() { return }
            if self.capture().is_err() {
                sender.selectItemAtIndex(isize::try_from(self.ivars().draft.borrow().selected).unwrap_or_default());
                return;
            }
            let index = usize::try_from(sender.indexOfSelectedItem()).unwrap_or(0);
            self.ivars().draft.borrow_mut().selected = index;
            self.render();
        }

        #[unsafe(method(timelineClicked:))]
        fn timeline_clicked(&self, sender: &Timeline) {
            if self.ivars().rendering.get() || !std::ptr::eq(sender, &raw const *self.ivars().timeline) { return }
            if self.capture().is_err() { return }
            let mut draft = self.ivars().draft.borrow_mut();
            if draft.mode != Mode::Daily { return }
            if let Some(at) = slot_at(&draft.daily, sender.ivars().get()) { draft.selected = at; }
            drop(draft);
            self.render();
        }

        // The name of the part and the timeline follow at once.
        #[unsafe(method(memberChosen:))]
        fn member_chosen(&self, _sender: &NSPopUpButton) {
            self.follow();
        }

        #[unsafe(method(weekDay:))]
        fn week_day(&self, sender: &NSButton) {
            let ivars = self.ivars();
            let Ok(day) = usize::try_from(sender.tag()) else { return };
            let Some(button) = ivars.weekdays.get(day) else { return };
            if ivars.rendering.get() || !std::ptr::eq(sender, &raw const **button)
                || ivars.draft.borrow().mode != Mode::Weekly { return }
            let menu = self.week_menu();
            let current = ivars.draft.borrow().weekly[day];
            let selected = menu.itemArray().iter().find(|entry| widgets::menu_id(entry) == current);
            ivars.open_day.set(Some(day));
            menu.popUpMenuPositioningItem_atLocation_inView(selected.as_deref(), CGPoint::ZERO, Some(sender));
            ivars.open_day.set(None);
        }

        #[unsafe(method(weekChosen:))]
        fn week_chosen(&self, sender: &NSMenuItem) {
            let ivars = self.ivars();
            let Some(day) = ivars.open_day.get() else { return };
            let mut draft = ivars.draft.borrow_mut();
            if draft.mode != Mode::Weekly { return }
            let member = widgets::menu_id(sender);
            if member.is_some_and(|id| ivars.index.get(id).is_none()) { return }
            if let Some(value) = draft.weekly.get_mut(day) { *value = member; }
            drop(draft);
            self.render();
        }

        #[unsafe(method(addSegment:))]
        fn add_segment_action(&self, _sender: &NSButton) {
            if self.capture().is_err() { return }
            let mut draft = self.ivars().draft.borrow_mut();
            let at = draft.selected;
            if let Some(next) = add_segment(&mut draft.daily, at, self.ivars().members.first().map(|member| member.id)) {
                draft.selected = next;
            }
            drop(draft);
            self.render();
        }

        #[unsafe(method(removeSegment:))]
        fn remove_segment_action(&self, _sender: &NSButton) {
            if self.capture().is_err() { return }
            let mut draft = self.ivars().draft.borrow_mut();
            let at = draft.selected;
            draft.selected = remove_segment(&mut draft.daily, at);
            drop(draft);
            self.render();
        }

        #[unsafe(method(equalSegments:))]
        fn equal_segments_action(&self, _sender: &NSButton) {
            if self.capture().is_err() { return }
            let mut draft = self.ivars().draft.borrow_mut();
            if draft.daily.is_empty() {
                let members: Vec<_> = self.ivars().members.iter().map(|member| member.id).collect();
                if let Ok(slots) = equal_daily_slots(&members) {
                    draft.daily = slots;
                } else {
                    self.ivars().error.setStringValue(&widgets::ns("A day can have at most 1440 parts."));
                    return;
                }
            } else {
                equalize(&mut draft.daily);
            }
            drop(draft);
            self.render();
        }
    }

    unsafe impl NSControlTextEditingDelegate for ScheduleControl {
        #[unsafe(method(controlTextDidEndEditing:))]
        fn ended(&self, _notification: &NSNotification) {
            self.follow();
        }
    }

    unsafe impl NSTextFieldDelegate for ScheduleControl {}
);

impl ScheduleControl {
    fn follow(&self) {
        if !self.ivars().rendering.get() && self.capture().is_ok() {
            self.render();
        }
    }

    fn capture(&self) -> Result<(), &'static str> {
        let ivars = self.ivars();
        let mut draft = ivars.draft.borrow_mut();
        let at = draft.selected;
        let result = match draft.mode {
            Mode::Daily if !draft.daily.is_empty() => {
                let minute = parse_minute(&ivars.start.stringValue().to_string());
                let item = selected_member(&ivars.member);
                if let (Some(minute), Some(item)) = (minute, item)
                    && valid_boundary(&draft.daily, at, minute)
                {
                    draft.daily[at].start_minute = minute;
                    draft.daily[at].item = item;
                    Ok(())
                } else {
                    Err(INVALID_BOUNDARY)
                }
            }
            _ => Ok(()),
        };
        ivars.error.setStringValue(&widgets::ns(result.err().unwrap_or("")));
        result
    }

    fn daily_members(&self) -> Retained<NSMenu> {
        let ivars = self.ivars();
        ivars.daily_menu.borrow_mut().get_or_insert_with(|| member_menu(self.mtm(), &ivars.members, false)).clone()
    }

    fn week_menu(&self) -> Retained<NSMenu> {
        let ivars = self.ivars();
        ivars
            .weekly_menu
            .borrow_mut()
            .get_or_insert_with(|| {
                let menu = member_menu(self.mtm(), &ivars.members, true);
                for item in menu.itemArray() {
                    unsafe {
                        item.setTarget(Some(self));
                        item.setAction(Some(sel!(weekChosen:)));
                    }
                }
                menu
            })
            .clone()
    }

    fn render(&self) {
        let ivars = self.ivars();
        ivars.rendering.set(true);
        let mtm = self.mtm();
        let draft = ivars.draft.borrow();
        let daily = draft.mode == Mode::Daily;
        let weekly = draft.mode == Mode::Weekly;
        let has_slot = draft.daily.get(draft.selected).is_some();
        ivars.choices_row.setHidden(!daily);
        ivars.timeline_row.setHidden(!daily);
        ivars.week_row.setHidden(!weekly);
        ivars.member_row.setHidden(!daily || !has_slot);
        ivars.boundary_row.setHidden(!daily || !has_slot);
        ivars.tools.setHidden(!daily);
        ivars.interval.setEnabled(draft.mode == Mode::Timer);
        ivars.automatic.setEnabled(draft.mode != Mode::Manual);
        ivars.shuffle.setEnabled(draft.mode == Mode::Timer);
        ivars.wait_end.setEnabled(draft.mode == Mode::Timer);
        ivars.change_paused.setEnabled(draft.mode != Mode::Manual);
        ivars.start_first.setEnabled(matches!(draft.mode, Mode::Timer | Mode::Manual));
        ivars.add.setEnabled(!ivars.members.is_empty() && draft.daily.len() < MAX_SLOTS);
        ivars.remove.setEnabled(has_slot);
        ivars.equal.setEnabled(!ivars.members.is_empty());
        ivars.error.setStringValue(&widgets::raw(""));
        let choices = NSMenu::new(mtm);
        choices.setAutoenablesItems(false);
        if daily {
            for (at, slot) in draft.daily.iter().enumerate() {
                let end = draft.daily.get(at + 1).map_or(1440, |next| next.start_minute);
                let label = format!("{}–{}  {}", time(slot.start_minute), time(end), title(ivars, slot.item));
                let item = NSMenuItem::new(mtm);
                item.setTitle(&widgets::raw(&label));
                choices.addItem(&item);
            }
            ivars.timeline.render(&draft.daily, draft.selected);
            ivars.hint.setStringValue(&widgets::ns(if has_slot {
                "Each part lasts until the next one starts, the last one until midnight."
            } else {
                "Add library wallpapers to schedule the day."
            }));
            if let Some(slot) = draft.daily.get(draft.selected) {
                ivars.start.setStringValue(&widgets::raw(&time(slot.start_minute)));
                ivars.start.setEnabled(draft.selected != 0);
                ivars.member.setMenu(Some(&self.daily_members()));
                select_member(&ivars.member, Some(slot.item));
            }
        } else if weekly {
            for (at, button) in ivars.weekdays.iter().enumerate() {
                let name = draft.weekly[at].map_or_else(|| tr("No wallpaper scheduled"), |id| title(ivars, id));
                button.setTitle(&widgets::raw(&name));
                button.setToolTip(Some(&widgets::raw(&format!("{} · {name}", tr(WEEKDAYS[at])))));
            }
            ivars
                .hint
                .setStringValue(&widgets::ns("On a day without a wallpaper the current one of the playlist stays."));
        } else {
            ivars.hint.setStringValue(&widgets::ns(if draft.mode == Mode::Manual {
                "Use Previous and Next to change wallpapers manually."
            } else {
                "The wallpaper changes after this time, in the order of the playlist or shuffled."
            }));
        }
        ivars.choices.setMenu(Some(&choices));
        ivars.choices.selectItemAtIndex(if choices.numberOfItems() > 0 {
            isize::try_from(draft.selected).unwrap_or(0)
        } else {
            -1
        });
        ivars.rendering.set(false);
        let size = ivars.stack.fittingSize();
        let size = CGSize::new(size.width.max(490.0), size.height.max(1.0));
        ivars.stack.setFrame(CGRect::new(CGPoint::ZERO, size));
        ivars.document.setFrameSize(size);
    }
}

const TRANSITIONS: [(Option<TransitionKind>, &str); 16] = [
    (None, "Use Global Transition"),
    (None, "Default Transition"),
    (Some(TransitionKind::None), "No Transition"),
    (Some(TransitionKind::Simple), "Simple"),
    (Some(TransitionKind::Fade), "Fade"),
    (Some(TransitionKind::Left), "Left"),
    (Some(TransitionKind::Right), "Right"),
    (Some(TransitionKind::Top), "Top"),
    (Some(TransitionKind::Bottom), "Bottom"),
    (Some(TransitionKind::Wipe), "Wipe"),
    (Some(TransitionKind::Wave), "Wave"),
    (Some(TransitionKind::Grow), "Grow"),
    (Some(TransitionKind::Center), "Center"),
    (Some(TransitionKind::Any), "Any Direction"),
    (Some(TransitionKind::Outer), "Outer"),
    (Some(TransitionKind::Random), "Random"),
];

fn duration_enabled(index: usize) -> bool {
    index != 0 && TRANSITIONS.get(index).is_some_and(|(kind, _)| *kind != Some(TransitionKind::None))
}

pub struct Editor {
    pub view: Retained<NSView>,
    controller: Retained<ScheduleControl>,
    transition: Retained<NSPopUpButton>,
    duration: Retained<NSTextField>,
    shortcut: Retained<RecorderView>,
    original_transition: Option<Transition>,
    original_transition_index: usize,
    original_duration: String,
}

/// The room a dialog gives to the settings of a new playlist.
#[cfg(feature = "test-support")]
pub fn room(mtm: MainThreadMarker) -> CGSize {
    let editor = Editor::new(mtm, None, Vec::new());
    return widgets::stack(mtm, &[&editor.view], true, 10.0).fittingSize();
}

// Independent user preferences mirror the playlist model and wire fields.
#[allow(clippy::struct_excessive_bools)]
pub struct Values {
    pub interval: u32,
    pub auto_rotate: bool,
    pub shuffle: bool,
    pub schedule: proto::PlaylistSchedule,
    pub wait_video_end: bool,
    pub change_while_paused: bool,
    pub start_first: bool,
    pub transition: Option<Transition>,
    pub hotkey: Option<KeyCombo>,
}

fn row(mtm: MainThreadMarker, title: &str, control: &NSView) -> Retained<objc2_app_kit::NSStackView> {
    let label = widgets::label(mtm, title, 13.0, &Weight::Regular, &NSColor::labelColor());
    widgets::stack(mtm, &[&label, &widgets::spacer(mtm), control], false, 8.0)
}

impl Editor {
    #[allow(clippy::too_many_lines)]
    pub fn new(mtm: MainThreadMarker, list: Option<&Playlist>, members: Vec<(ItemId, String)>) -> Self {
        let members: Vec<_> = members.into_iter().map(|(id, name)| Member { id, name }).collect();
        let schedule = list.map_or(&PlaylistSchedule::Timer, |list| &list.schedule);
        let original_interval = list.map_or(30, |list| list.interval_minutes);
        let draft = Draft::new(schedule, &members, original_interval);
        let mode = NSSegmentedControl::new(mtm);
        mode.setSegmentCount(4);
        for (index, title) in (0..).zip(["Timer", "Time of Day", "Days of Week", "Manual"]) {
            mode.setLabel_forSegment(&widgets::ns(title), index);
        }
        mode.setSelectedSegment(draft.mode.index());
        let choices = popup(mtm, 305.0);
        let member = popup(mtm, 305.0);
        let start = widgets::input(mtm, "HH:MM", 90.0);
        let hint = widgets::raw_label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let error = widgets::raw_label(mtm, "", 11.0, &Weight::Regular, &NSColor::systemRedColor());
        let add = widgets::compact(mtm, "Add Part", None, None);
        let remove = widgets::compact(mtm, "Remove Part", None, None);
        let equal = widgets::compact(mtm, "Divide Day Equally", None, None);
        let choices_row = row(mtm, "Part of the Day", &choices);
        let timeline = Timeline::new(mtm);
        let hour_labels = ["00:00", "06:00", "12:00", "18:00", "24:00"]
            .map(|hour| widgets::raw_label(mtm, hour, 10.0, &Weight::Regular, &NSColor::secondaryLabelColor()));
        let hour_views: Vec<_> = hour_labels.iter().map(|label| widgets::view(label)).collect();
        let hour_refs: Vec<&NSView> = hour_views.iter().map(|label| &**label).collect();
        let ticks = widgets::stack(mtm, &hour_refs, false, 0.0);
        ticks.setDistribution(objc2_app_kit::NSStackViewDistribution::EqualSpacing);
        ticks.widthAnchor().constraintEqualToConstant(TIMELINE_WIDTH).setActive(true);
        let timeline_row = widgets::stack(mtm, &[&timeline, &ticks], true, 3.0);
        let weekdays = std::array::from_fn(|day| {
            let control = widgets::compact(mtm, "No wallpaper scheduled", None, None);
            control.setImage(widgets::symbol("chevron.down", 10.0).as_deref());
            control.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageTrailing);
            control.setTag(isize::try_from(day).unwrap_or_default());
            control.widthAnchor().constraintEqualToConstant(305.0).setActive(true);
            control
        });
        let week_rows = std::array::from_fn::<_, 7, _>(|day| row(mtm, WEEKDAYS[day], &weekdays[day]));
        let weekday_refs: Vec<&NSView> = week_rows.iter().map(|row| &***row).collect();
        let week_row = widgets::stack(mtm, &weekday_refs, true, 4.0);
        let member_row = row(mtm, "Wallpaper", &member);
        let boundary_row = row(mtm, "Start Time", &start);
        let tools = widgets::stack(mtm, &[&add, &remove, &equal], false, 8.0);
        let interval = widgets::input(mtm, "Minutes", 90.0);
        interval.setStringValue(&widgets::raw(&original_interval.to_string()));
        let automatic = toggle(mtm, list.is_none_or(|list| list.auto_rotate));
        let shuffle = toggle(mtm, list.is_some_and(|list| list.shuffle));
        let wait_end = toggle(mtm, list.is_some_and(|list| list.wait_video_end));
        let change_paused = toggle(mtm, list.is_some_and(|list| list.change_while_paused));
        let start_first = toggle(mtm, list.is_some_and(|list| list.start_first));
        let original_transition = list.and_then(|list| list.transition.clone());
        let transition = popup(mtm, 180.0);
        for (_, name) in TRANSITIONS {
            transition.addItemWithTitle(&widgets::ns(name));
        }
        let override_index = original_transition.as_ref().map_or(0, |transition| {
            transition
                .kind
                .and_then(|kind| TRANSITIONS.iter().position(|(option, _)| *option == Some(kind)))
                .unwrap_or(1)
        });
        transition.selectItemAtIndex(isize::try_from(override_index).unwrap_or(0));
        let duration = widgets::input(mtm, "Milliseconds", 90.0);
        let ms = original_transition.as_ref().and_then(|t| t.duration).unwrap_or(Transition::DEFAULT_DURATION) * 1000.0;
        let original_duration = format!("{ms:.0}");
        duration.setStringValue(&widgets::raw(&original_duration));
        duration.setEnabled(duration_enabled(override_index));
        let shortcut = RecorderView::new(mtm, Bind::Playlist(list.map(|list| list.id)));
        shortcut.choose(list.and_then(|list| list.hotkey.clone()));
        let interval_row = row(mtm, "Rotation Interval (minutes)", &interval);
        let auto_row = row(mtm, "Rotate Automatically", &automatic);
        let shuffle_row = row(mtm, "Shuffle", &shuffle);
        let wait_row = row(mtm, "Wait Until Video Ends", &wait_end);
        let paused_row = row(mtm, "Change Even While Paused", &change_paused);
        let first_row = row(mtm, "Start from First Wallpaper", &start_first);
        let transition_row = row(mtm, "Playlist Transition", &transition);
        let duration_row = row(mtm, "Duration (milliseconds)", &duration);
        let hotkey_row = row(mtm, "Playlist Shortcut", &shortcut);
        let stack = widgets::stack(
            mtm,
            &[
                &mode,
                &hint,
                &timeline_row,
                &week_row,
                &choices_row,
                &member_row,
                &boundary_row,
                &tools,
                &error,
                &interval_row,
                &auto_row,
                &shuffle_row,
                &wait_row,
                &paused_row,
                &first_row,
                &transition_row,
                &duration_row,
                &hotkey_row,
            ],
            true,
            6.0,
        );
        stack.setAlignment(NSLayoutAttribute::Leading);
        // Keep the accessory sized across mode changes. Hidden schedule rows
        // collapse, while a fixed minimum width leaves room for long member names.
        stack.widthAnchor().constraintGreaterThanOrEqualToConstant(490.0).setActive(true);
        let document = widgets::Flipped::new(mtm);
        document.addSubview(&stack);
        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        // The dialog is a stack, and for that a frame alone is nothing: the settings would have no height at all.
        scroll.widthAnchor().constraintEqualToConstant(520.0).setActive(true);
        scroll.heightAnchor().constraintEqualToConstant(360.0).setActive(true);
        scroll.setDocumentView(Some(&document));
        let controller = ScheduleControl::alloc(mtm).set_ivars(ScheduleIvars {
            draft: RefCell::new(draft),
            index: MemberIndex::new(members.iter().map(|member| member.id)),
            members,
            mode: mode.clone(),
            choices: choices.clone(),
            member: member.clone(),
            start: start.clone(),
            hint,
            error,
            add: add.clone(),
            remove: remove.clone(),
            equal: equal.clone(),
            choices_row: widgets::view(&choices_row),
            timeline: timeline.clone(),
            timeline_row: widgets::view(&timeline_row),
            weekdays: weekdays.clone(),
            week_row: widgets::view(&week_row),
            open_day: Cell::new(None),
            member_row: widgets::view(&member_row),
            boundary_row: widgets::view(&boundary_row),
            tools: widgets::view(&tools),
            interval,
            duration: duration.clone(),
            automatic,
            shuffle,
            wait_end,
            change_paused,
            start_first,
            rendering: Cell::new(false),
            stack,
            document,
            daily_menu: RefCell::new(None),
            weekly_menu: RefCell::new(None),
        });
        let controller: Retained<ScheduleControl> = unsafe { msg_send![super(controller), init] };
        let target: &AnyObject = &controller;
        assign_control(&mode, target, sel!(modeChanged:));
        assign_control(&choices, target, sel!(slotChanged:));
        assign_control(&member, target, sel!(memberChosen:));
        unsafe { start.setDelegate(Some(ProtocolObject::from_ref(&*controller))) };
        assign_control(&timeline, target, sel!(timelineClicked:));
        for day in &weekdays {
            assign_control(day, target, sel!(weekDay:));
        }
        assign_control(&add, target, sel!(addSegment:));
        assign_control(&remove, target, sel!(removeSegment:));
        assign_control(&equal, target, sel!(equalSegments:));
        assign_control(&transition, target, sel!(transitionChanged:));
        controller.render();
        Self {
            view: widgets::view(&scroll),
            controller,
            transition,
            duration,
            shortcut,
            original_transition,
            original_transition_index: override_index,
            original_duration,
        }
    }

    pub fn values(&self) -> Result<Values, (Retained<NSView>, &'static str)> {
        let ivars = self.controller.ivars();
        self.controller.capture().map_err(|error| (widgets::view(&ivars.start), error))?;
        let interval = {
            let draft = ivars.draft.borrow();
            draft
                .interval(&ivars.interval.stringValue().to_string())
                .ok_or_else(|| (widgets::view(&ivars.interval), "Choose an interval from 1 to 1440 minutes."))?
        };
        let selected = usize::try_from(self.transition.indexOfSelectedItem()).unwrap_or(0);
        let duration_text = self.duration.stringValue().to_string().trim().to_owned();
        let transition = if selected == self.original_transition_index && duration_text == self.original_duration {
            self.original_transition.clone()
        } else if selected > 0 {
            let kind = TRANSITIONS
                .get(selected)
                .ok_or_else(|| (widgets::view(&self.transition), "Choose a playlist transition."))?
                .0;
            let mut transition = self.original_transition.clone().unwrap_or_default();
            transition.kind = kind;
            if duration_enabled(selected) {
                let duration =
                    duration_text.parse::<u32>().ok().filter(|value| *value <= 3_600_000).ok_or_else(|| {
                        (widgets::view(&self.duration), "Enter a transition duration from 0 to 3600000 milliseconds.")
                    })?;
                transition.duration = Some(f64::from(duration) / 1000.0);
            }
            Some(transition)
        } else {
            None
        };
        Ok(Values {
            interval,
            auto_rotate: is_on(&ivars.automatic),
            shuffle: is_on(&ivars.shuffle),
            schedule: ivars.draft.borrow().wire(),
            wait_video_end: is_on(&ivars.wait_end),
            change_while_paused: is_on(&ivars.change_paused),
            start_first: is_on(&ivars.start_first),
            transition,
            hotkey: self.shortcut.chosen(),
        })
    }

    pub fn shortcut(&self) -> Retained<RecorderView> {
        return self.shortcut.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_no_transition_and_inherited_duration_are_not_editable() {
        assert!(!duration_enabled(0));
        let none = TRANSITIONS.iter().position(|(kind, _)| *kind == Some(TransitionKind::None)).unwrap();
        assert!(!duration_enabled(none));
        let fade = TRANSITIONS.iter().position(|(kind, _)| *kind == Some(TransitionKind::Fade)).unwrap();
        assert!(duration_enabled(fade));
        assert!(!duration_enabled(usize::MAX));
    }

    #[test]
    fn timeline_selects_real_contiguous_slot_and_visual_work_is_bounded() {
        let id = Uuid::new_v4();
        let slots: Vec<_> =
            (0..1440).map(|start_minute| DailySlot { id: Uuid::new_v4(), start_minute, item: id }).collect();
        assert_eq!(slot_at(&slots, 0), Some(0));
        assert_eq!(slot_at(&slots, 1439), Some(1439));
        assert_eq!(slot_at(&slots, 1440), Some(1439));
        assert_eq!(slot_at(&[], 300), None);
        let runs = timeline_runs(&slots);
        assert!(runs.len() <= TIMELINE_COLUMNS);
        assert_eq!(runs.first().unwrap().0, 0);
        assert_eq!(runs.last().unwrap().1, TIMELINE_COLUMNS);
    }

    #[test]
    fn daily_boundaries_parse_strictly_and_never_overlap() {
        assert_eq!(parse_minute("06:30"), Some(390));
        assert_eq!(parse_minute("23:59"), Some(1439));
        for invalid in ["24:00", "23:60", "00:1", "-1:00", "8", "07:30:00"] {
            assert_eq!(parse_minute(invalid), None);
        }
        let mut slots = equal_daily_slots(&[Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)]).unwrap();
        assert!(!valid_boundary(&slots, 0, 1));
        assert!(!valid_boundary(&slots, 1, 960));
        assert!(valid_boundary(&slots, 1, 600));
        let ids: Vec<_> = slots.iter().map(|slot| slot.id).collect();
        let next = add_segment(&mut slots, 1, None).unwrap();
        assert_eq!(next, 2);
        equalize(&mut slots);
        assert!(slots.windows(2).all(|pair| pair[0].start_minute < pair[1].start_minute));
        assert_eq!(slots[0].id, ids[0]);
        assert_eq!(slots[1].id, ids[1]);
        remove_segment(&mut slots, 0);
        assert_eq!(slots[0].start_minute, 0);
        assert_eq!(slots[0].id, ids[1]);
    }

    #[test]
    fn switch_from_invalid_timer_to_each_disabled_mode_preserves_draft_and_saved_interval() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let members = [Member { id: a, name: "A".into() }, Member { id: b, name: "B".into() }];
        let original = Playlist { interval_minutes: 42, items: vec![a, b], ..Playlist::default() };
        for mode in [Mode::Manual, Mode::Daily, Mode::Weekly] {
            let mut draft = Draft::new(&original.schedule, &members, original.interval_minutes);
            draft.daily[1].start_minute = 100;
            draft.weekly[2] = None;
            let daily = draft.daily.clone();
            let weekly = draft.weekly;
            draft.switch_mode(mode, "");
            assert_eq!(draft.interval(""), Some(42));
            assert_eq!(draft.daily, daily);
            assert_eq!(draft.weekly, weekly);
            draft.switch_mode(Mode::Timer, "");
            assert_eq!(draft.interval(""), None);
            draft.switch_mode(mode, "73");
            assert_eq!(draft.interval(""), Some(73));
            // No playlist request is issued by the draft; cancellation is inert.
            assert_eq!(original.interval_minutes, 42);
            assert_eq!(original.schedule, PlaylistSchedule::Timer);
        }
    }

    #[test]
    fn weekly_defaults_are_monday_first_and_repeat_short_membership() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let members = [Member { id: a, name: "same".into() }, Member { id: b, name: "same".into() }];
        let mut draft = Draft::new(&PlaylistSchedule::Timer, &members, 30);
        draft.mode = Mode::Weekly;
        draft.weekly[2] = None;
        let proto::PlaylistSchedule::Weekly { days } = draft.wire() else { panic!("wrong mode") };
        assert_eq!(
            days,
            [
                Some(a.to_string()),
                Some(b.to_string()),
                None,
                Some(b.to_string()),
                Some(a.to_string()),
                Some(b.to_string()),
                Some(a.to_string())
            ]
        );
    }
}
