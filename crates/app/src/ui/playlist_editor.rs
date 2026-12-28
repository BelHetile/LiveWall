//! A native playlist schedule editor: stable draft slot UUIDs, contiguous
//! civil-time boundaries and real member UUIDs. Edits are submitted together.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSLayoutAttribute, NSMenu, NSMenuItem,
    NSPopUpButton, NSScrollView, NSSegmentedControl, NSStackView, NSSwitch, NSTextField, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol};
use proto::{KeyCombo, Transition, TransitionKind};
use uuid::Uuid;

use crate::i18n::tr;
use crate::model::{DailySlot, ItemId, Playlist, PlaylistSchedule, equal_daily_slots, repeat_weekly_days};
use crate::ui::widgets::{self, Weight};

const MAX_SLOTS: usize = 1440;
const INVALID_BOUNDARY: &str = "Enter a valid start time between the adjacent segments.";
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
}

impl Draft {
    fn new(schedule: &PlaylistSchedule, members: &[Member]) -> Self {
        let ids: Vec<_> = members.iter().map(|member| member.id).collect();
        let daily = match schedule {
            PlaylistSchedule::Daily { slots } => slots.clone(),
            _ => equal_daily_slots(&ids[..ids.len().min(MAX_SLOTS)]).unwrap_or_default(),
        };
        let weekly = match schedule {
            PlaylistSchedule::Weekly { days } => *days,
            _ => repeat_weekly_days(&ids),
        };
        Self { mode: Mode::from_schedule(schedule), daily, weekly, selected: 0 }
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

fn parse_minute(input: &str) -> Option<u16> {
    let (hour, minute) = input.trim().split_once(':')?;
    if hour.is_empty()
        || hour.len() > 2
        || minute.len() != 2
        || !hour.bytes().all(|byte| byte.is_ascii_digit())
        || !minute.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let hour: u16 = hour.parse().ok()?;
    let minute: u16 = minute.parse().ok()?;
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

fn time(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn valid_boundary(slots: &[DailySlot], at: usize, minute: u16) -> bool {
    if at >= slots.len() || minute >= 1440 {
        return false;
    }
    if at == 0 {
        return minute == 0;
    }
    minute > slots[at - 1].start_minute && slots.get(at + 1).is_none_or(|next| minute < next.start_minute)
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

fn title(members: &[Member], id: ItemId) -> String {
    members.iter().find(|member| member.id == id).map_or_else(|| tr("No Wallpaper"), |member| member.name.clone())
}

struct ScheduleIvars {
    draft: RefCell<Draft>,
    members: Vec<Member>,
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
            {
                let mut draft = self.ivars().draft.borrow_mut();
                draft.mode = mode;
                draft.selected = 0;
            }
            self.render();
        }

        #[unsafe(method(transitionChanged:))]
        fn transition_changed(&self, sender: &NSPopUpButton) {
            self.ivars().duration.setEnabled(sender.indexOfSelectedItem() > 0);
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
                    self.ivars().error.setStringValue(&widgets::ns("A day supports at most 1440 segments."));
                    return;
                }
            } else {
                equalize(&mut draft.daily);
            }
            drop(draft);
            self.render();
        }
    }
);

impl ScheduleControl {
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
            Mode::Weekly => {
                if let Some(day) = draft.weekly.get_mut(at) {
                    *day = selected_member(&ivars.member);
                }
                Ok(())
            }
            _ => Ok(()),
        };
        ivars.error.setStringValue(&widgets::ns(result.err().unwrap_or("")));
        result
    }

    fn menu_for_members(&self, weekly: bool) -> Retained<NSMenu> {
        let ivars = self.ivars();
        let slot = if weekly { &ivars.weekly_menu } else { &ivars.daily_menu };
        slot.borrow_mut().get_or_insert_with(|| member_menu(self.mtm(), &ivars.members, weekly)).clone()
    }

    fn render(&self) {
        let ivars = self.ivars();
        ivars.rendering.set(true);
        let mtm = self.mtm();
        let draft = ivars.draft.borrow();
        let daily = draft.mode == Mode::Daily;
        let weekly = draft.mode == Mode::Weekly;
        let has_slot = draft.daily.get(draft.selected).is_some();
        let calendar = daily || weekly;
        ivars.choices_row.setHidden(!calendar);
        ivars.member_row.setHidden(!(weekly || daily && has_slot));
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
                let label = format!("{}–{}  {}", time(slot.start_minute), time(end), title(&ivars.members, slot.item));
                let item = NSMenuItem::new(mtm);
                item.setTitle(&widgets::raw(&label));
                choices.addItem(&item);
            }
            ivars.hint.setStringValue(&widgets::ns(if has_slot {
                "Edit a segment start; its end is the next start or midnight."
            } else {
                "Add library wallpapers to schedule the day."
            }));
            if let Some(slot) = draft.daily.get(draft.selected) {
                ivars.start.setStringValue(&widgets::raw(&time(slot.start_minute)));
                ivars.start.setEnabled(draft.selected != 0);
                ivars.member.setMenu(Some(&self.menu_for_members(false)));
                select_member(&ivars.member, Some(slot.item));
            }
        } else if weekly {
            for (at, day) in WEEKDAYS.iter().enumerate() {
                let label =
                    draft.weekly[at].map_or_else(|| tr("No wallpaper scheduled"), |id| title(&ivars.members, id));
                let item = NSMenuItem::new(mtm);
                item.setTitle(&widgets::raw(&format!("{}  {}", tr(day), label)));
                choices.addItem(&item);
            }
            ivars.member.setMenu(Some(&self.menu_for_members(true)));
            select_member(&ivars.member, draft.weekly[draft.selected.min(6)]);
            ivars.hint.setStringValue(&widgets::ns(
                "An unscheduled weekday keeps the current playlist wallpaper, or the system background.",
            ));
        } else {
            ivars.hint.setStringValue(&widgets::ns(if draft.mode == Mode::Manual {
                "Use Previous and Next to change wallpapers manually."
            } else {
                "Rotate through the ordered playlist at the chosen interval."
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

pub struct Editor {
    pub view: Retained<NSView>,
    controller: Retained<ScheduleControl>,
    transition: Retained<NSPopUpButton>,
    duration: Retained<NSTextField>,
    hotkey: Retained<NSTextField>,
    original_transition: Option<Transition>,
    original_transition_index: usize,
    original_duration: String,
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
        let draft = Draft::new(schedule, &members);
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
        let add = widgets::compact(mtm, "Add Segment", None, None);
        let remove = widgets::compact(mtm, "Remove Segment", None, None);
        let equal = widgets::compact(mtm, "Divide Day Equally", None, None);
        let choices_row = row(mtm, "Segment or Day", &choices);
        let member_row = row(mtm, "Wallpaper", &member);
        let boundary_row = row(mtm, "Start Time", &start);
        let tools = widgets::stack(mtm, &[&add, &remove, &equal], false, 8.0);
        let interval = widgets::input(mtm, "Minutes", 90.0);
        interval.setStringValue(&widgets::raw(&list.map_or(30, |list| list.interval_minutes).to_string()));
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
        duration.setEnabled(override_index != 0);
        let hotkey = widgets::input(mtm, "ctrl+opt+p", 180.0);
        if let Some(key) = list.and_then(|list| list.hotkey.as_ref()) {
            hotkey.setStringValue(&widgets::raw(&crate::hotkey::format(key)));
        }
        let interval_row = row(mtm, "Rotation Interval (minutes)", &interval);
        let auto_row = row(mtm, "Rotate Automatically", &automatic);
        let shuffle_row = row(mtm, "Shuffle", &shuffle);
        let wait_row = row(mtm, "Wait Until Video Ends", &wait_end);
        let paused_row = row(mtm, "Change Even While Paused", &change_paused);
        let first_row = row(mtm, "Start from First Wallpaper", &start_first);
        let transition_row = row(mtm, "Playlist Transition", &transition);
        let duration_row = row(mtm, "Duration (milliseconds)", &duration);
        let hotkey_row = row(mtm, "Playlist Shortcut", &hotkey);
        let stack = widgets::stack(
            mtm,
            &[
                &mode,
                &hint,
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
        scroll.setFrameSize(CGSize::new(520.0, 360.0));
        scroll.setDocumentView(Some(&document));
        let controller = ScheduleControl::alloc(mtm).set_ivars(ScheduleIvars {
            draft: RefCell::new(draft),
            members,
            mode: mode.clone(),
            choices: choices.clone(),
            member,
            start,
            hint,
            error,
            add: add.clone(),
            remove: remove.clone(),
            equal: equal.clone(),
            choices_row: widgets::view(&choices_row),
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
            hotkey,
            original_transition,
            original_transition_index: override_index,
            original_duration,
        }
    }

    pub fn values(&self) -> Result<Values, &'static str> {
        self.controller.capture()?;
        let ivars = self.controller.ivars();
        let interval = ivars
            .interval
            .stringValue()
            .to_string()
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|value| (1..=1440).contains(value))
            .ok_or("Choose an interval from 1 to 1440 minutes.")?;
        let selected = usize::try_from(self.transition.indexOfSelectedItem()).unwrap_or(0);
        let duration_text = self.duration.stringValue().to_string().trim().to_owned();
        let transition = if selected == self.original_transition_index && duration_text == self.original_duration {
            self.original_transition.clone()
        } else if selected > 0 {
            let kind = TRANSITIONS.get(selected).ok_or("Choose a playlist transition.")?.0;
            let duration = duration_text
                .parse::<u32>()
                .ok()
                .filter(|value| *value <= 3_600_000)
                .ok_or("Enter a transition duration from 0 to 3600000 milliseconds.")?;
            let mut transition = self.original_transition.clone().unwrap_or_default();
            transition.kind = kind;
            transition.duration = Some(f64::from(duration) / 1000.0);
            Some(transition)
        } else {
            None
        };
        let text = self.hotkey.stringValue().to_string();
        let hotkey = if text.trim().is_empty() {
            None
        } else {
            Some(crate::hotkey::parse(&text).map_err(|_| "Enter a valid shortcut, for example ctrl+opt+p.")?)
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
            hotkey,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn weekly_defaults_are_monday_first_and_repeat_short_membership() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let members = [Member { id: a, name: "same".into() }, Member { id: b, name: "same".into() }];
        let mut draft = Draft::new(&PlaylistSchedule::Timer, &members);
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
