use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{AnyThread, ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSBox, NSBoxType, NSButton, NSCellImagePosition, NSColor, NSDragOperation,
    NSDraggingDestination, NSDraggingInfo, NSDraggingItem, NSDraggingItemEnumerationOptions,
    NSFont, NSFontWeightRegular, NSFontWeightSemibold, NSLayoutConstraint,
    NSLayoutConstraintOrientation, NSMenu, NSMenuItem, NSMenuItemBadge, NSPasteboardItem,
    NSPopUpButton, NSResponder, NSSegmentSwitchTracking, NSSegmentedControl, NSStackView,
    NSTextField, NSUserInterfaceLayoutOrientation, NSView,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSObject, NSObjectProtocol, NSRectEdge, NSString,
};
use proto::{ApplyTarget, Response};

use crate::app;
use crate::i18n::{self, tr, trp};
use crate::model::ItemId;
use crate::playlist::{EntryId, PlaylistId, Step};
use crate::ui::state::{Filter, Scope};
use crate::ui::view::{Library, Playlist};
use crate::ui::{UI, Ui, context, controls, dialogs, later, layout, ns, submit, update};

use self::row::{Row, Slot};

mod config;
mod row;
mod when;

const PADDING: CGFloat = 12.0;
const INSET: CGFloat = 20.0;
const GAP: CGFloat = 8.0;
const NAME_WIDTH: CGFloat = 150.0;
const BAR: CGFloat = 28.0;

type Look = (&'static str, &'static str);

const CONFIGURE: Look = (i18n::key("Configure"), "gearshape");
const PLAY: Look = (i18n::key("Play"), "play.fill");
const STOP: Look = (i18n::key("Stop"), "stop.fill");

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Root;

    unsafe impl NSObjectProtocol for Root {}

    unsafe impl NSDraggingDestination for Root {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            track(info)
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            track(info)
        }

        #[unsafe(method(wantsPeriodicDraggingUpdates))]
        fn periodic(&self) -> bool {
            true
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            update(|ui, _| ui.strip.row.unmark());
        }

        #[unsafe(method(updateDraggingItemsForDrag:))]
        fn update_dragging_items(&self, info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            if let Some(info) = info {
                shrink(self, info);
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let mut accepted = false;
            update(|ui, _| {
                ui.strip.row.unmark();
                accepted = dropped(ui, info);
            });
            accepted
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct StripActions;

    unsafe impl NSObjectProtocol for StripActions {}

    impl StripActions {
        #[unsafe(method(load:))]
        fn load(&self, sender: &NSMenuItem) {
            let id = sender
                .representedObject()
                .and_then(|object| object.downcast::<NSString>().ok())
                .and_then(|id| id.to_string().parse::<PlaylistId>().ok());
            if let Some(id) = id {
                update(|ui, mtm| {
                    ui.filter.playlist = Some(id);
                    ui.refresh(mtm);
                });
            }
        }

        #[unsafe(method(create:))]
        fn create(&self, _sender: Option<&AnyObject>) {
            dialogs::new_playlist(self.mtm());
        }

        #[unsafe(method(rename:))]
        fn rename(&self, _sender: Option<&AnyObject>) {
            if let Some((id, name)) = named() {
                dialogs::rename_playlist(self.mtm(), id, &name);
            }
        }

        #[unsafe(method(clear:))]
        fn clear(&self, _sender: Option<&AnyObject>) {
            loaded(|_, list| {
                let entries = list.entries.iter().map(|entry| entry.id).collect();
                remove(list.model.id, entries);
            });
        }

        #[unsafe(method(delete:))]
        fn delete(&self, _sender: Option<&AnyObject>) {
            if let Some((id, name)) = named() {
                dialogs::delete_playlist(self.mtm(), id, name);
            }
        }

        #[unsafe(method(configure:))]
        fn configure(&self, sender: &NSButton) {
            if config::close() {
                return;
            }
            let mut popover = None;
            loaded(|ui, list| popover = Some(config::open(self.mtm(), &ui.library, list)));
            if let Some(popover) = popover {
                popover.showRelativeToRect_ofView_preferredEdge(
                    sender.bounds(),
                    sender,
                    NSRectEdge::MinY,
                );
            }
        }

        #[unsafe(method(step:))]
        fn step(&self, sender: &NSSegmentedControl) {
            step(if sender.selectedSegment() == 0 {
                Step::Previous
            } else {
                Step::Next
            });
        }

        #[unsafe(method(play:))]
        fn play(&self, _sender: Option<&AnyObject>) {
            loaded(play);
        }
    }
);

fn loaded(change: impl FnOnce(&Ui, &Playlist)) {
    update(|ui, _| {
        if let Some(list) = ui.library.playlist(ui.filter.playlist) {
            change(ui, list);
        }
    });
}

fn named() -> Option<(PlaylistId, String)> {
    let mut found = None;
    loaded(|_, list| found = Some((list.model.id, list.model.name.clone())));
    return found;
}

fn remove(id: PlaylistId, entries: Vec<EntryId>) {
    submit(move |app| Some(app.remove_from_playlist(id, &entries)));
}

fn step(step: Step) {
    loaded(|ui, list| {
        let targets = targets(ui, list.model.id);
        submit(move |app| each(&targets, |target| app.step_run(target, step, None)));
    });
}

fn play(ui: &Ui, list: &Playlist) {
    let id = list.model.id;
    let targets = targets(ui, id);
    if !targets.is_empty() {
        submit(move |app| each(&targets, |target| app.stop_playlist(target)));
        return;
    }
    if let Some(target) = ui.library.target(ui.filter.scope) {
        submit(move |app| Some(app.play_playlist(id, &target, None)));
    }
}

fn targets(ui: &Ui, id: PlaylistId) -> Vec<ApplyTarget> {
    return ui
        .library
        .playing(ui.filter.scope, id)
        .into_iter()
        .map(|run| run.target.clone())
        .collect();
}

fn each(targets: &[ApplyTarget], change: impl FnMut(&ApplyTarget) -> Response) -> Option<Response> {
    return targets
        .iter()
        .map(change)
        .fold(None, |failed, response| match failed {
            Some(Response { body, .. }) if matches!(body, proto::ResponseBody::Err(_)) => {
                Some(Response { body, ..response })
            }
            _ => Some(response),
        });
}

pub fn first(library: &Library, scope: Scope) -> Option<PlaylistId> {
    return library
        .runs(scope)
        .first()
        .map(|run| run.playlist)
        .or_else(|| library.playlists.first().map(|playlist| playlist.model.id));
}

pub fn create(name: String, items: Vec<ItemId>) {
    later(move |ui, mtm| {
        let Some(id) = app::with(|app| app.create_playlist(name, &items)) else {
            return;
        };
        ui.filter.playlist = Some(id);
        ui.reload(mtm);
    });
}

pub fn toggle(ui: &Ui, item: ItemId) {
    let Some(list) = ui.library.playlist(ui.filter.playlist) else {
        create(tr("New Playlist"), vec![item]);
        return;
    };
    let id = list.model.id;
    let held: Vec<EntryId> = list
        .entries
        .iter()
        .filter(|entry| ui.library.items[entry.item].id == item)
        .map(|entry| entry.id)
        .collect();
    if held.is_empty() {
        submit(move |app| Some(app.add_to_playlist(id, &[item], None)));
    } else {
        remove(id, held);
    }
}

fn track(info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
    let operation = if !context::dragged_entries(info).is_empty() {
        NSDragOperation::Move
    } else if !context::dragged_items(info).is_empty() {
        NSDragOperation::Copy
    } else {
        return NSDragOperation::None;
    };
    update(|ui, _| ui.strip.row.mark(info.draggingLocation()));
    return operation;
}

fn shrink(view: &NSView, info: &ProtocolObject<dyn NSDraggingInfo>) {
    let Some(id) = context::dragged_items(info).first().copied() else {
        return;
    };
    let image = UI.with_borrow(|ui| {
        let library = &ui.as_ref()?.library;
        return library.items[library.position(id)?].image.clone();
    });
    let Some(image) = image else {
        return;
    };
    let image = row::picture(image);
    let point = view.convertPoint_fromView(info.draggingLocation(), None);
    let size = image.size();
    let frame = CGRect::new(
        CGPoint::new(point.x - size.width / 2.0, point.y - size.height / 2.0),
        size,
    );
    let block = RcBlock::new(
        move |item: NonNull<NSDraggingItem>, _: isize, _: NonNull<Bool>| {
            unsafe { item.as_ref().setDraggingFrame_contents(frame, Some(&image)) };
        },
    );
    unsafe {
        info.enumerateDraggingItemsWithOptions_forView_classes_searchOptions_usingBlock(
            NSDraggingItemEnumerationOptions::empty(),
            Some(view),
            &NSArray::from_slice(&[NSPasteboardItem::class()]),
            &NSDictionary::new(),
            &block,
        );
    }
}

fn dropped(ui: &Ui, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    let entries = context::dragged_entries(info);
    let items = context::dragged_items(info);
    let Some(list) = ui.library.playlist(ui.filter.playlist) else {
        if items.is_empty() {
            return false;
        }
        create(tr("New Playlist"), items);
        return true;
    };
    let id = list.model.id;
    let at = list
        .entries
        .get(ui.strip.row.place(info.draggingLocation()))
        .map_or(list.model.entries.len(), |entry| entry.at);
    if !entries.is_empty() {
        submit(move |app| Some(app.reorder_playlist(id, &entries, at)));
        return true;
    }
    if !items.is_empty() {
        submit(move |app| Some(app.add_to_playlist(id, &items, Some(at))));
        return true;
    }
    return false;
}

#[derive(PartialEq)]
struct Named {
    id: PlaylistId,
    name: String,
    playing: bool,
}

#[derive(PartialEq, Default)]
struct Names {
    all: Vec<Named>,
    loaded: Option<PlaylistId>,
    empty: bool,
}

pub struct Strip {
    pub view: Retained<NSView>,
    names: Retained<NSPopUpButton>,
    shown: RefCell<Names>,
    count: Retained<NSTextField>,
    configure: Retained<NSButton>,
    steps: Retained<NSSegmentedControl>,
    play: Retained<NSButton>,
    row: Row,
    height: Retained<NSLayoutConstraint>,
    gap: Retained<NSLayoutConstraint>,
    hint: Retained<NSTextField>,
    actions: Retained<StripActions>,
}

fn button(
    mtm: MainThreadMarker,
    actions: &StripActions,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    return unsafe {
        NSButton::buttonWithTitle_target_action(&ns(""), Some(actions), Some(action), mtm)
    };
}

fn side(mtm: MainThreadMarker, views: &[&NSView]) -> Retained<NSStackView> {
    let side = controls::stack(mtm, views, NSUserInterfaceLayoutOrientation::Horizontal);
    side.setSpacing(GAP);
    side.setHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    side.setTranslatesAutoresizingMaskIntoConstraints(false);
    return side;
}

fn label(button: &NSButton, (title, symbol): Look) {
    let title = &tr(title);
    let text = ns(&format!(" {title}"));
    if *button.title() == *text {
        return;
    }
    button.setTitle(&text);
    button.setImage(controls::symbol(symbol).as_deref());
    button.setImagePosition(NSCellImagePosition::ImageLeading);
    button.setToolTip(Some(&ns(title)));
    button.setAccessibilityLabel(Some(&ns(title)));
}

impl Strip {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let actions: Retained<StripActions> = unsafe { msg_send![StripActions::alloc(mtm), init] };
        let names =
            NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, true);
        names.setAutoenablesItems(false);
        names
            .widthAnchor()
            .constraintLessThanOrEqualToConstant(NAME_WIDTH)
            .setActive(true);
        let count = controls::label(mtm, "");
        count.setTextColor(Some(&NSColor::secondaryLabelColor()));
        count.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            NSFont::systemFontSize(),
            unsafe { NSFontWeightRegular },
        )));
        let configure = button(mtm, &actions, sel!(configure:));
        let play = button(mtm, &actions, sel!(play:));
        label(&configure, CONFIGURE);
        let steps = steps(mtm, &actions);
        let hint = controls::label(mtm, &tr("Tick wallpapers above or drag them here."));
        hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
        for view in [&*names as &NSView, &hint] {
            view.setContentCompressionResistancePriority_forOrientation(
                250.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
        }
        let lead = side(mtm, &[&names, &count, &hint]);
        let tail = side(mtm, &[&configure, &steps, &play]);
        let row = Row::new(mtm);
        let line = NSBox::new(mtm);
        line.setBoxType(NSBoxType::Separator);
        line.setTranslatesAutoresizingMaskIntoConstraints(false);
        let root: Retained<Root> = unsafe { msg_send![Root::alloc(mtm), init] };
        root.registerForDraggedTypes(&NSArray::from_retained_slice(&context::strip_types()));
        for view in [&*line as &NSView, &lead, &tail, &row.scroll] {
            root.addSubview(view);
        }
        let scroll = &row.scroll;
        layout::pin_horizontal(&line, &root, 0.0);
        layout::pin_horizontal(scroll, &root, 0.0);
        let height = scroll.heightAnchor().constraintEqualToConstant(0.0);
        let gap = scroll
            .topAnchor()
            .constraintEqualToAnchor(&lead.bottomAnchor());
        for constraint in [
            line.topAnchor().constraintEqualToAnchor(&root.topAnchor()),
            lead.topAnchor()
                .constraintEqualToAnchor_constant(&root.topAnchor(), PADDING),
            lead.heightAnchor().constraintEqualToConstant(BAR),
            lead.leadingAnchor()
                .constraintEqualToAnchor_constant(&root.leadingAnchor(), INSET),
            tail.leadingAnchor()
                .constraintGreaterThanOrEqualToAnchor_constant(&lead.trailingAnchor(), GAP),
            root.trailingAnchor()
                .constraintEqualToAnchor_constant(&tail.trailingAnchor(), INSET),
            tail.centerYAnchor()
                .constraintEqualToAnchor(&lead.centerYAnchor()),
            root.bottomAnchor()
                .constraintEqualToAnchor_constant(&scroll.bottomAnchor(), PADDING),
            gap.clone(),
            height.clone(),
        ] {
            constraint.setActive(true);
        }
        return Self {
            view: Retained::into_super(root),
            names,
            shown: RefCell::new(Names::default()),
            count,
            configure,
            steps,
            play,
            row,
            height,
            gap,
            hint,
            actions,
        };
    }

    pub fn reload(&self, library: &Library, filter: &Filter, selected: Option<ItemId>) {
        let list = library.playlist(filter.playlist);
        let runs = list.map_or_else(Vec::new, |list| {
            library.playing(filter.scope, list.model.id)
        });
        let playing = !runs.is_empty();
        self.show_names(library, filter, list);
        let entries = list.map_or(0, |list| list.entries.len());
        self.count
            .setIntegerValue(isize::try_from(entries).unwrap_or(0));
        self.count.setHidden(entries == 0);
        self.count.setToolTip(Some(&ns(&trp(
            "%ld wallpapers",
            i64::try_from(entries).unwrap_or(0),
        ))));
        self.configure.setHidden(entries == 0);
        if entries == 0 {
            config::close();
        }
        self.play.setHidden(entries == 0 && !playing);
        self.steps
            .setHidden(!playing || list.is_none_or(|list| list.model.follows_schedule()));
        if playing {
            label(&self.play, STOP);
        } else {
            label(&self.play, PLAY);
        }
        let ready = playing || list.is_some_and(|list| list.playable > 1);
        self.play.setEnabled(ready);
        self.play
            .setBezelColor(ready.then(NSColor::controlAccentColor).as_deref());
        let captions = list.map(|list| when::captions(&list.model));
        let slots: Vec<Slot> = list
            .into_iter()
            .flat_map(|list| &list.entries)
            .map(|entry| {
                let item = &library.items[entry.item];
                return Slot {
                    id: entry.id,
                    item: item.id,
                    title: item.title.clone(),
                    image: item.image.clone(),
                    caption: captions
                        .as_ref()
                        .and_then(|captions| captions.get(&entry.id).cloned()),
                    showing: runs.iter().any(|run| run.entry == entry.id),
                };
            })
            .collect();
        self.hint.setHidden(!slots.is_empty());
        let (gap, height) = if slots.is_empty() {
            (0.0, 0.0)
        } else {
            (GAP, row::height(&slots))
        };
        self.gap.setConstant(gap);
        self.height.setConstant(height);
        self.row.reload(filter.playlist, slots, selected);
        config::sync(library);
    }

    pub fn select(&self, selected: Option<ItemId>) {
        self.row.select(selected);
    }

    fn show_names(&self, library: &Library, filter: &Filter, list: Option<&Playlist>) {
        let names = Names {
            all: library
                .playlists
                .iter()
                .map(|playlist| Named {
                    id: playlist.model.id,
                    name: playlist.model.name.clone(),
                    playing: !library.playing(Scope::All, playlist.model.id).is_empty(),
                })
                .collect(),
            loaded: filter.playlist,
            empty: list.is_none_or(|list| list.entries.is_empty()),
        };
        if *self.shown.borrow() == names && self.names.numberOfItems() > 0 {
            return;
        }
        if let Some(menu) = self.names.menu() {
            self.fill_names(&menu, &names);
        }
        self.shown.replace(names);
    }

    fn fill_names(&self, menu: &NSMenu, names: &Names) {
        let mtm = self.actions.mtm();
        let target: &AnyObject = &self.actions;
        menu.removeAllItems();
        let title = names
            .all
            .iter()
            .find(|named| Some(named.id) == names.loaded)
            .map_or_else(|| tr("No Playlist"), |named| named.name.clone());
        let head = controls::menu_item(mtm, &title, None, None);
        head.setAttributedTitle(Some(&semibold(&title)));
        menu.addItem(&head);
        for named in &names.all {
            let item = controls::menu_item(mtm, &named.name, Some(sel!(load:)), Some(target));
            item.setState(controls::state(Some(named.id) == names.loaded));
            unsafe { item.setRepresentedObject(Some(&ns(&named.id.to_string()))) };
            if named.playing {
                let badge =
                    NSMenuItemBadge::initWithString(NSMenuItemBadge::alloc(), &ns(&tr("Playing")));
                item.setBadge(Some(&badge));
            }
            menu.addItem(&item);
        }
        if !names.all.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        menu.addItem(&controls::menu_item(
            mtm,
            &tr("New Playlist…"),
            Some(sel!(create:)),
            Some(target),
        ));
        let none = names.loaded.is_none();
        for (title, action, off) in [
            (tr("Rename…"), sel!(rename:), none),
            (tr("Clear"), sel!(clear:), names.empty),
            (tr("Delete Playlist…"), sel!(delete:), none),
        ] {
            let item = controls::menu_item(mtm, &title, Some(action), Some(target));
            item.setEnabled(!off);
            menu.addItem(&item);
        }
    }
}

fn semibold(text: &str) -> Retained<NSAttributedString> {
    let font =
        NSFont::systemFontOfSize_weight(NSFont::systemFontSize(), unsafe { NSFontWeightSemibold });
    let attributes = NSDictionary::from_slices(
        &[unsafe { objc2_app_kit::NSFontAttributeName }],
        &[&*font as &AnyObject],
    );
    return unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &ns(text),
            Some(&attributes),
        )
    };
}

fn steps(mtm: MainThreadMarker, actions: &StripActions) -> Retained<NSSegmentedControl> {
    let parts = [
        ("backward.end.fill", tr("Previous")),
        ("forward.end.fill", tr("Next")),
    ];
    let images: Vec<_> = parts
        .iter()
        .filter_map(|(symbol, _)| controls::symbol(symbol))
        .collect();
    let steps = unsafe {
        NSSegmentedControl::segmentedControlWithImages_trackingMode_target_action(
            &NSArray::from_retained_slice(&images),
            NSSegmentSwitchTracking::Momentary,
            Some(actions),
            Some(sel!(step:)),
            mtm,
        )
    };
    for (index, (_, title)) in parts.iter().enumerate() {
        let title = ns(title);
        let index = isize::try_from(index).unwrap_or(0);
        steps.setToolTip_forSegment(Some(&title), index);
        if let Some(image) = steps.imageForSegment(index) {
            image.setAccessibilityDescription(Some(&title));
        }
    }
    return steps;
}
