use std::cell::RefCell;
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSCollectionView, NSColor, NSDragOperation, NSFont, NSFontTextStyleHeadline, NSImage,
    NSIndexPathNSCollectionViewAdditions, NSScrollView, NSStackView, NSTextField,
    NSUserInterfaceLayoutOrientation, NSView, NSViewController,
};
use objc2_core_foundation::{CGFloat, CGRect};
use objc2_foundation::{NSArray, NSCopying, NSDictionary, NSIndexPath, NSIndexSet, NSSet};

use crate::i18n::{self, tr};
use crate::model::{ItemId, ItemKind, Layout, SortBy};
use crate::ui::state::{Filter, Within, duration, markers};
use crate::ui::view::{Item, Library};
use crate::ui::{context, folders, inspector, layout, motion, ns};

use self::changes::Plan;
use self::header::Header;
use self::list::list_table;
use self::source::{Collection, Drop, GridSource};

mod changes;
mod header;
mod list;
mod source;
mod tile;

const LARGE: CGFloat = 190.0;
const SMALL: CGFloat = 140.0;
const GAP: CGFloat = 20.0;
const LINE_GAP: CGFloat = 24.0;
const INSET: CGFloat = 20.0;
const MOVES: usize = 300;
const EMPTY_GAP: CGFloat = 4.0;
const CLEAR_GAP: CGFloat = 12.0;

#[derive(Clone)]
struct Cell {
    title: String,
    meta: String,
    kind: String,
    size: String,
    folder: Option<Folder>,
    added: String,
    progress: Option<f64>,
    image: Option<Retained<NSImage>>,
    markers: Vec<Mark>,
    ticked: bool,
}

#[derive(Clone)]
struct Folder {
    name: String,
    icon: Option<String>,
    glyph: &'static str,
    image: Option<Retained<NSImage>>,
    tint: Option<Retained<NSColor>>,
}

impl PartialEq for Folder {
    fn eq(&self, other: &Self) -> bool {
        return self.name == other.name
            && self.icon == other.icon
            && self.glyph == other.glyph
            && self.tint == other.tint;
    }
}

#[derive(Clone, PartialEq)]
struct Mark {
    icon: &'static str,
    short: Option<String>,
    tip: String,
    active: bool,
}

impl Cell {
    fn same_shape(&self, other: &Cell) -> bool {
        return self.title == other.title
            && self.meta == other.meta
            && self.kind == other.kind
            && self.size == other.size
            && self.folder == other.folder
            && self.added == other.added
            && self.image == other.image
            && self.markers == other.markers
            && self.ticked == other.ticked
            && self.progress.is_some() == other.progress.is_some();
    }
}

pub struct Grid {
    pub controller: Retained<NSViewController>,
    source: Retained<GridSource>,
    collection: Retained<Collection>,
    scroll: Retained<NSScrollView>,
    list: Retained<NSScrollView>,
    header: Retained<Header>,
    empty: Empty,
    ghosts: RefCell<Vec<Retained<NSView>>>,
    within: std::cell::Cell<Within>,
    actions: Retained<context::ContextActions>,
}

fn size(item: &Item) -> String {
    return i18n::bytes(i64::try_from(item.bytes).unwrap_or(i64::MAX));
}

fn meta(item: &Item, by: SortBy) -> String {
    let kind = tr(inspector::kind_name(item.kind));
    let detail = match item.kind {
        _ if by == SortBy::Size => Some(size(item)),
        ItemKind::Video | ItemKind::Gif if item.duration > 0.0 => Some(duration(item.duration)),
        _ => inspector::resolution(item),
    };
    return match detail {
        Some(detail) => format!("{kind} · {detail}"),
        None => kind,
    };
}

struct Empty {
    view: Retained<NSStackView>,
    hint: Retained<NSTextField>,
    clear: Retained<NSButton>,
}

impl Empty {
    fn show(&self, empty: bool, narrowed: bool) {
        self.view.setHidden(!empty);
        self.clear.setHidden(!narrowed);
        self.hint.setStringValue(&ns(&if narrowed {
            tr("Nothing matches the search or filters.")
        } else {
            tr("Add wallpapers or drag files here.")
        }));
    }
}

fn empty(mtm: MainThreadMarker, target: &AnyObject) -> Empty {
    let headline = unsafe {
        NSFont::preferredFontForTextStyle_options(NSFontTextStyleHeadline, &NSDictionary::new())
    };
    let secondary = NSColor::secondaryLabelColor();
    let heading = NSTextField::labelWithString(&ns(&tr("No Wallpapers")), mtm);
    heading.setFont(Some(&headline));
    heading.setTextColor(Some(&secondary));
    let hint = NSTextField::labelWithString(&ns(""), mtm);
    hint.setTextColor(Some(&secondary));
    let clear = unsafe {
        NSButton::buttonWithTitle_target_action(
            &ns(&tr("Clear Filters")),
            Some(target),
            Some(sel!(clearFilters:)),
            mtm,
        )
    };
    let empty = NSStackView::new(mtm);
    empty.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    empty.setSpacing(EMPTY_GAP);
    empty.addArrangedSubview(&heading);
    empty.addArrangedSubview(&hint);
    empty.addArrangedSubview(&clear);
    empty.setCustomSpacing_afterView(CLEAR_GAP, &hint);
    empty.setHidden(true);
    empty.setTranslatesAutoresizingMaskIntoConstraints(false);
    return Empty {
        view: empty,
        hint,
        clear,
    };
}

fn cells(library: &Library, filter: &Filter, visible: &[usize]) -> Vec<Cell> {
    let places: Vec<Folder> = library
        .folders
        .iter()
        .enumerate()
        .map(|(index, name)| Folder {
            name: name.clone(),
            icon: library.icons.get(index).cloned().flatten(),
            glyph: folders::default_glyph(library, index),
            image: folders::image(library, index),
            tint: folders::tint(library, index),
        })
        .collect();
    let playlist = library.playlist(filter.playlist);
    return visible
        .iter()
        .map(|index| {
            let item = &library.items[*index];
            return Cell {
                title: item.title.clone(),
                meta: meta(item, filter.sort.by),
                kind: tr(inspector::kind_name(item.kind)),
                size: size(item),
                folder: item.folder.and_then(|index| places.get(index)).cloned(),
                added: i18n::date(item.added),
                progress: item.progress,
                image: item.image.clone(),
                markers: item
                    .favorite
                    .then(|| Mark {
                        icon: "heart.fill",
                        short: None,
                        tip: tr("Favorites"),
                        active: false,
                    })
                    .into_iter()
                    .chain(
                        markers(library, *index, filter.scope)
                            .into_iter()
                            .map(|marker| Mark {
                                icon: marker.icon,
                                short: marker.short,
                                tip: marker.tip,
                                active: marker.active,
                            }),
                    )
                    .collect(),
                ticked: playlist.is_some_and(|playlist| playlist.holds(*index)),
            };
        })
        .collect();
}

impl Grid {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let collection = Collection::new(mtm);
        let view: Retained<NSCollectionView> = Retained::into_super(collection.clone());
        let table = list_table(mtm);
        let source = GridSource::new(mtm, &view, &table);
        let header = Header::new(mtm, &table, &source);
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setDocumentView(Some(&view));
        let list = NSScrollView::new(mtm);
        list.setHasVerticalScroller(true);
        list.setDocumentView(Some(&table));
        list.setHidden(true);
        table.setDraggingSourceOperationMask_forLocal(
            NSDragOperation::Move | NSDragOperation::Copy,
            true,
        );
        table.setDraggingSourceOperationMask_forLocal(NSDragOperation::None, false);
        let root: Retained<Drop> = unsafe { msg_send![Drop::alloc(mtm), init] };
        root.registerForDraggedTypes(&NSArray::from_retained_slice(&[unsafe {
            objc2_app_kit::NSPasteboardTypeFileURL
        }
        .copy()]));
        for pane in [&scroll, &list] {
            pane.setTranslatesAutoresizingMaskIntoConstraints(false);
            root.addSubview(pane);
            layout::pin(pane, &root, 0.0);
        }
        let object: &AnyObject = &source;
        let empty = empty(mtm, object);
        root.addSubview(&empty.view);
        layout::center(&empty.view, &root);
        unsafe {
            table.setTarget(Some(object));
            table.setDoubleAction(Some(sel!(open:)));
        }
        let controller = NSViewController::new(mtm);
        controller.setView(&root);
        return Self {
            controller,
            source,
            collection,
            scroll,
            list,
            header,
            empty,
            ghosts: RefCell::new(Vec::new()),
            within: std::cell::Cell::new(Within::All),
            actions: context::ContextActions::new(mtm),
        };
    }

    pub fn actions(&self) -> &objc2::runtime::AnyObject {
        return &self.actions;
    }

    fn pick(&self, index: usize) -> Option<ItemId> {
        let position = isize::try_from(index).ok()?;
        let id = self.source.id(position)?;
        let ivars = self.source.ivars();
        ivars.syncing.set(true);
        let path = NSIndexPath::indexPathForItem_inSection(position, 0);
        ivars
            .view
            .setSelectionIndexPaths(&NSSet::from_retained_slice(&[path]));
        ivars
            .table
            .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(index), false);
        ivars.syncing.set(false);
        return Some(id);
    }

    pub fn select(&self, id: Option<ItemId>, reveal: bool) {
        let ivars = self.source.ivars();
        let position = id.and_then(|id| ivars.ids.borrow().iter().position(|other| *other == id));
        ivars.syncing.set(true);
        if let Some((row, item)) = position
            .and_then(|position| isize::try_from(position).ok().map(|item| (position, item)))
        {
            let path = NSIndexPath::indexPathForItem_inSection(item, 0);
            ivars
                .view
                .setSelectionIndexPaths(&NSSet::from_slice(&[&*path]));
            ivars
                .table
                .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
            if reveal {
                if let Some(attributes) = ivars
                    .view
                    .collectionViewLayout()
                    .and_then(|layout| layout.layoutAttributesForItemAtIndexPath(&path))
                {
                    ivars.view.scrollRectToVisible(attributes.frame());
                }
                ivars.table.scrollRowToVisible(item);
            }
        } else {
            ivars.view.setSelectionIndexPaths(&NSSet::new());
            ivars
                .table
                .selectRowIndexes_byExtendingSelection(&NSIndexSet::new(), false);
        }
        ivars.syncing.set(false);
    }

    pub fn responder(&self, layout: Layout) -> Retained<NSView> {
        let ivars = self.source.ivars();
        if layout == Layout::List {
            return Retained::into_super(Retained::into_super(ivars.table.clone()));
        }
        return Retained::into_super(ivars.view.clone());
    }

    pub fn set_layout(&self, layout: Layout, selected: Option<ItemId>) {
        self.select(selected, false);
        let anchor = self.anchor(selected);
        let list = layout == Layout::List;
        let slides = !list && self.list.isHidden();
        let before = if slides {
            self.visible_tiles()
        } else {
            motion::crossfade(&self.controller.view());
            Vec::new()
        };
        self.clear_ghosts();
        self.scroll.setHidden(list);
        self.list.setHidden(!list);
        let minimum = if layout == Layout::Small {
            SMALL
        } else {
            LARGE
        };
        let (text, _) = self.collection.ivars().get();
        self.collection.ivars().set((text, minimum));
        self.collection.resize(self.collection.frame().size.width);
        self.controller.view().layoutSubtreeIfNeeded();
        if list {
            self.source.ivars().table.sizeToFit();
        }
        if let Some(anchor) = anchor {
            self.restore(&anchor);
        }
        if slides {
            let ivars = self.source.ivars();
            let cells: HashMap<ItemId, Cell> = ivars
                .ids
                .borrow()
                .iter()
                .copied()
                .zip(ivars.cells.borrow().iter().cloned())
                .collect();
            self.slide(&before, &cells);
        }
    }

    fn show_filter(&self, filter: &Filter) {
        let ivars = self.source.ivars();
        ivars.syncing.set(true);
        self.header.show(&ivars.table, filter);
        ivars.syncing.set(false);
    }

    fn pane(&self) -> &NSScrollView {
        return if self.list.isHidden() {
            &self.scroll
        } else {
            &self.list
        };
    }

    fn rect(&self, index: usize) -> Option<CGRect> {
        let ivars = self.source.ivars();
        let index = isize::try_from(index).ok()?;
        if !self.list.isHidden() {
            return Some(ivars.table.rectOfRow(index));
        }
        let path = NSIndexPath::indexPathForItem_inSection(index, 0);
        return ivars
            .view
            .collectionViewLayout()
            .and_then(|layout| layout.layoutAttributesForItemAtIndexPath(&path))
            .map(|attributes| attributes.frame());
    }

    fn anchor(&self, selected: Option<ItemId>) -> Option<Anchor> {
        let clip = self.pane().contentView();
        let bounds = clip.bounds();
        let top = bounds.origin.y + clip.contentInsets().top;
        let bottom = bounds.origin.y + bounds.size.height;
        let ids = self.source.ivars().ids.borrow();
        let whole = |index: usize| {
            let rect = self.rect(index)?;
            let inside = rect.origin.y >= top && rect.origin.y + rect.size.height <= bottom;
            return inside.then_some(Anchor {
                index,
                offset: rect.origin.y - top,
            });
        };
        let chosen = selected
            .and_then(|id| ids.iter().position(|other| *other == id))
            .and_then(whole);
        if chosen.is_some() {
            return chosen;
        }
        let first = (0..ids.len()).find_map(whole)?;
        return (first.index > 0).then_some(first);
    }

    fn restore(&self, anchor: &Anchor) {
        let Some(rect) = self.rect(anchor.index) else {
            return;
        };
        let pane = self.pane();
        let clip = pane.contentView();
        let mut bounds = clip.bounds();
        let top = clip.contentInsets().top;
        let room = (bounds.size.height - top - rect.size.height).max(0.0);
        bounds.origin.y = rect.origin.y - top - anchor.offset.min(room);
        clip.scrollToPoint(clip.constrainBoundsRect(bounds).origin);
        pane.reflectScrolledClipView(&clip);
        self.controller.view().layoutSubtreeIfNeeded();
    }

    pub fn reload(&self, library: &Library, filter: &Filter, selected: Option<ItemId>) {
        self.show_filter(filter);
        let visible = filter.visible(library);
        let cells = cells(library, filter, &visible);
        let ids: Vec<ItemId> = visible
            .iter()
            .map(|index| library.items[*index].id)
            .collect();
        let position = selected.and_then(|id| ids.iter().position(|other| *other == id));
        let ivars = self.source.ivars();
        let switched = self.within.replace(filter.within) != filter.within;
        let shows = !self.list.isHidden();
        let before = self.visible_tiles();
        let old_cells = ivars.cells.replace(cells);
        let old_ids = ivars.ids.replace(ids);
        self.empty.show(visible.is_empty(), filter.narrowed());
        if *ivars.ids.borrow() == old_ids {
            self.refill(&old_cells);
            self.update_progress();
            return;
        }
        self.clear_ghosts();
        let plan = (motion::live(&self.controller.view())
            && !switched
            && !old_ids.is_empty()
            && !visible.is_empty())
        .then(|| {
            Plan::new(
                &old_ids,
                &ivars.ids.borrow(),
                &old_cells,
                &ivars.cells.borrow(),
            )
        })
        .filter(|plan| !shows || plan.moved.len() <= MOVES);
        if plan.is_none() {
            motion::crossfade(&self.controller.view());
        }
        ivars.view.reloadData();
        ivars.syncing.set(true);
        match &plan {
            Some(plan) if shows => self.move_rows(plan),
            _ => ivars.table.reloadData(),
        }
        if let Some(position) = position.and_then(|position| isize::try_from(position).ok()) {
            let path = NSIndexPath::indexPathForItem_inSection(position, 0);
            ivars
                .view
                .setSelectionIndexPaths(&NSSet::from_retained_slice(&[path]));
            if let Ok(row) = usize::try_from(position) {
                ivars.table.selectRowIndexes_byExtendingSelection(
                    &NSIndexSet::indexSetWithIndex(row),
                    false,
                );
            }
        }
        ivars.syncing.set(false);
        if plan.is_some() && !shows {
            self.controller.view().layoutSubtreeIfNeeded();
            let old: HashMap<ItemId, Cell> = old_ids.into_iter().zip(old_cells).collect();
            self.slide(&before, &old);
        }
    }
}

struct Anchor {
    index: usize,
    offset: CGFloat,
}
