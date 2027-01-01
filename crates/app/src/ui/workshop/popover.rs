use std::fmt::Write as _;

use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSColor, NSControlSize, NSFont, NSFontWeightSemibold, NSImageView, NSLayoutConstraint,
    NSLayoutConstraintOrientation, NSLineBreakMode, NSPopover, NSPopoverBehavior,
    NSPopoverDidCloseNotification, NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView,
    NSStackView, NSTextField, NSUserInterfaceLayoutOrientation, NSView, NSViewController,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol, NSRectEdge};

use crate::i18n::tr;
use crate::ui::thumb::Thumb;
use crate::ui::view::icon_file;
use crate::ui::workshop::bridge::{DownloadChange, Failure};
use crate::ui::workshop::details::{Flipped, flipped, wrap_label};
use crate::ui::workshop::format;
use crate::ui::workshop::preview::Preview;
use crate::ui::workshop::state::{PopoverKind, PopoverRow, State};
use crate::ui::workshop::{popover_closed, target};
use crate::ui::{controls, layout, ns};

const WIDTH: f64 = 400.0;
const INSET: f64 = 16.0;
const CONTENT: f64 = WIDTH - 2.0 * INSET;
const ROW_THUMB: f64 = 44.0;
const ROW_GAP: f64 = 12.0;
const ROW_TEXT: f64 = 190.0;
const MAX_ROWS: f64 = 420.0;

struct Meter {
    id: u64,
    bar: Retained<NSProgressIndicator>,
    text: Retained<NSTextField>,
}

pub struct Popover {
    sheet: Retained<NSPopover>,
    status: Retained<NSTextField>,
    check: Retained<objc2_app_kit::NSButton>,
    stack: Retained<NSStackView>,
    scroll: Retained<NSScrollView>,
    document: Retained<Flipped>,
    rows_height: Retained<NSLayoutConstraint>,
    meters: Vec<Meter>,
    controller: Retained<NSViewController>,
    _observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

struct Action {
    title: String,
    selector: Sel,
}

struct Row {
    title: String,
    text: String,
    failure: Option<Failure>,
    progress: Option<u32>,
    actions: Vec<Action>,
}

fn action(title: String, selector: Sel) -> Action {
    return Action { title, selector };
}

fn assets_text(change: &DownloadChange) -> String {
    return match change {
        DownloadChange::Queued => tr("Starting…"),
        DownloadChange::Running { done, total } => format!(
            "{} ({}%)",
            tr("Downloading shared files…"),
            format::percent(*done, *total)
        ),
        DownloadChange::Importing | DownloadChange::Done => tr("Done"),
        DownloadChange::Failed(_) => String::new(),
        DownloadChange::Cancelled => tr("Cancelled"),
    };
}

fn installed_text(update: bool) -> String {
    return if update {
        tr("Update available")
    } else {
        tr("In Library")
    };
}

fn describe(row: &PopoverRow) -> Row {
    let title = if row.title.is_empty() {
        row.id.to_string()
    } else {
        row.title.clone()
    };
    return match &row.kind {
        PopoverKind::Job {
            stage,
            percent,
            update,
            library,
        } => {
            let (text, progress) = match stage {
                DownloadChange::Queued => (tr("Starting…"), Some(0)),
                DownloadChange::Running { .. } => (format!("{percent}%"), Some(*percent)),
                DownloadChange::Importing => (tr("Adding to Library…"), Some(100)),
                DownloadChange::Done => (installed_text(*update), None),
                DownloadChange::Failed(_) | DownloadChange::Cancelled => (String::new(), None),
            };
            let mut actions = Vec::new();
            match stage {
                DownloadChange::Done => {
                    if *update {
                        actions.push(action(tr("Update"), sel!(downloadRetry:)));
                    }
                    if library.is_some() {
                        actions.push(action(tr("Show"), sel!(downloadShow:)));
                    }
                }
                DownloadChange::Failed(_) => {
                    actions.push(action(tr("Retry"), sel!(downloadRetry:)));
                }
                _ => actions.push(action(tr("Cancel"), sel!(downloadCancel:))),
            }
            Row {
                title,
                text,
                failure: stage.failure().cloned(),
                progress,
                actions,
            }
        }
        PopoverKind::Assets(change) => {
            let (progress, failure, button) = match change {
                DownloadChange::Queued => {
                    (Some(0), None, Some((tr("Cancel"), sel!(assetsCancel:))))
                }
                DownloadChange::Running { done, total } => (
                    Some(format::percent(*done, *total)),
                    None,
                    Some((tr("Cancel"), sel!(assetsCancel:))),
                ),
                DownloadChange::Failed(failure) => (
                    None,
                    Some(failure.clone()),
                    Some((tr("Retry"), sel!(assetsRetry:))),
                ),
                DownloadChange::Importing | DownloadChange::Done | DownloadChange::Cancelled => {
                    (None, None, None)
                }
            };
            Row {
                title: tr("Wallpaper Engine files"),
                text: assets_text(change),
                failure,
                progress,
                actions: button
                    .map(|(title, selector)| action(title, selector))
                    .into_iter()
                    .collect(),
            }
        }
        PopoverKind::Installed { update, .. } => {
            let mut actions = Vec::new();
            if *update {
                actions.push(action(tr("Update"), sel!(downloadRetry:)));
            }
            actions.push(action(tr("Show"), sel!(downloadShow:)));
            Row {
                title,
                text: installed_text(*update),
                failure: None,
                progress: None,
                actions,
            }
        }
    };
}

fn listed(state: &State) -> Vec<PopoverRow> {
    let mut rows = state.popover_rows();
    rows.retain(|row| {
        return !matches!(
            row.kind,
            PopoverKind::Assets(DownloadChange::Done | DownloadChange::Cancelled)
        );
    });
    return rows;
}

pub fn signature(state: &State) -> String {
    let mut sig = String::new();
    for row in listed(state) {
        let shown = describe(&row);
        write!(
            sig,
            "|{}:{}:{}:{:?}:{}",
            row.id,
            shown.title,
            shown.progress.is_some(),
            shown.failure.map(|failure| failure.text()),
            if shown.progress.is_some() {
                ""
            } else {
                &shown.text
            },
        )
        .expect("writing to a string");
        for entry in &shown.actions {
            sig.push_str(&entry.title);
        }
    }
    return sig;
}

fn secondary(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    let label = controls::label(mtm, text);
    label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    return label;
}

fn small_button(
    mtm: MainThreadMarker,
    title: &str,
    selector: Sel,
) -> Retained<objc2_app_kit::NSButton> {
    let button = crate::ui::workshop::button(&ns(title), Some(&target(mtm)), Some(selector), mtm);
    button.setControlSize(NSControlSize::Small);
    button.setFont(Some(&NSFont::systemFontOfSize(
        NSFont::smallSystemFontSize(),
    )));
    button.setContentCompressionResistancePriority_forOrientation(
        999.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    return button;
}

fn spacer(mtm: MainThreadMarker) -> Retained<NSView> {
    let spacer = NSView::new(mtm);
    spacer.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    return spacer;
}

fn vertical(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let stack = controls::stack(mtm, &[], NSUserInterfaceLayoutOrientation::Vertical);
    stack.setSpacing(spacing);
    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    return stack;
}

impl Popover {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let title = controls::label(mtm, &tr("Downloads"));
        title.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
            NSFontWeightSemibold
        })));
        let check = small_button(mtm, &tr("Check for Updates"), sel!(checkUpdates:));
        let header = controls::stack(
            mtm,
            &[&title, &spacer(mtm), &check],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        layout::fixed_width(&header, CONTENT);
        let status = secondary(mtm, "");
        status.setHidden(true);

        let document = flipped(mtm);
        document.setTranslatesAutoresizingMaskIntoConstraints(false);
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);
        scroll.setDocumentView(Some(&document));
        scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        layout::fixed_width(&scroll, CONTENT);
        layout::fixed_width(&document, CONTENT);
        let clip = scroll.contentView();
        document
            .leadingAnchor()
            .constraintEqualToAnchor(&clip.leadingAnchor())
            .setActive(true);
        document
            .topAnchor()
            .constraintEqualToAnchor(&clip.topAnchor())
            .setActive(true);
        let rows_height = scroll.heightAnchor().constraintEqualToConstant(0.0);
        rows_height.setActive(true);

        let stack = vertical(mtm, 12.0);
        stack.addArrangedSubview(&header);
        stack.addArrangedSubview(&status);
        stack.addArrangedSubview(&scroll);
        let root = NSView::new(mtm);
        root.addSubview(&stack);
        stack
            .topAnchor()
            .constraintEqualToAnchor_constant(&root.topAnchor(), INSET)
            .setActive(true);
        stack
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&root.leadingAnchor(), INSET)
            .setActive(true);

        let controller = NSViewController::new(mtm);
        controller.setView(&root);
        let sheet = NSPopover::new(mtm);
        sheet.setBehavior(NSPopoverBehavior::Transient);
        sheet.setContentViewController(Some(&controller));
        let block = block2::RcBlock::new(|_: std::ptr::NonNull<NSNotification>| {
            dispatch2::DispatchQueue::main().exec_async(popover_closed);
        });
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSPopoverDidCloseNotification),
                Some(&*sheet),
                None,
                &block,
            )
        };
        return Self {
            sheet,
            status,
            check,
            stack,
            scroll,
            document,
            rows_height,
            meters: Vec::new(),
            controller,
            _observer: observer,
        };
    }

    pub fn present(&self, anchor: &NSView) {
        self.sheet.showRelativeToRect_ofView_preferredEdge(
            anchor.bounds(),
            anchor,
            NSRectEdge::MinY,
        );
    }

    pub fn is_shown(&self) -> bool {
        return self.sheet.isShown();
    }

    pub fn close(&self) {
        self.sheet.close();
    }

    pub fn render(&mut self, mtm: MainThreadMarker, state: &State, preview: &mut Preview) {
        let clip = self.scroll.contentView();
        let origin = clip.bounds().origin;
        for view in &self.document.subviews() {
            view.removeFromSuperview();
        }
        self.meters.clear();
        let rows = listed(state);
        let list = vertical(mtm, ROW_GAP);
        if rows.is_empty() {
            list.addArrangedSubview(&secondary(mtm, &tr("No downloads yet.")));
        }
        for row in &rows {
            let view = self.row(mtm, row, preview);
            list.addArrangedSubview(&view);
        }
        self.document.addSubview(&list);
        layout::pin(&list, &self.document, 0.0);
        self.rows_height
            .setConstant(list.fittingSize().height.ceil().min(MAX_ROWS));
        self.document.layoutSubtreeIfNeeded();
        let bounds = CGRect::new(origin, clip.bounds().size);
        clip.scrollToPoint(clip.constrainBoundsRect(bounds).origin);
        self.scroll.reflectScrolledClipView(&clip);
        self.update(state);
    }

    pub fn update(&self, state: &State) {
        for row in listed(state) {
            let shown = describe(&row);
            if let Some(meter) = self.meters.iter().find(|meter| meter.id == row.id)
                && let Some(percent) = shown.progress
            {
                meter.bar.setDoubleValue(f64::from(percent));
                meter.text.setStringValue(&ns(&shown.text));
            }
        }
        let text = state.downloads.footer();
        self.status.setHidden(text.is_empty());
        self.status.setStringValue(&ns(&text));
        self.check
            .setEnabled(state.downloads.can_check(state.library.len()));
        let height = self.stack.fittingSize().height.ceil() + 2.0 * INSET;
        let size = CGSize::new(WIDTH, height);
        if self.controller.preferredContentSize() != size {
            self.controller.setPreferredContentSize(size);
        }
    }

    fn row(
        &mut self,
        mtm: MainThreadMarker,
        row: &PopoverRow,
        preview: &mut Preview,
    ) -> Retained<NSStackView> {
        let shown = describe(row);
        let thumb = Thumb::new(mtm, 7.0);
        layout::fixed_width(&thumb, ROW_THUMB);
        layout::aspect_ratio(&thumb, 1.0);
        let image = if row.preview.is_empty() {
            None
        } else {
            preview.card(&row.preview)
        };
        let image = image.or_else(|| row.thumb.as_deref().and_then(icon_file));
        thumb.show(image.as_deref());
        if matches!(row.kind, PopoverKind::Assets(_)) {
            let color = NSColor::secondaryLabelColor();
            let icon = NSImageView::new(mtm);
            icon.setImage(controls::glyph("shippingbox", 18.0, &[&color]).as_deref());
            icon.setTranslatesAutoresizingMaskIntoConstraints(false);
            thumb.addSubview(&icon);
            layout::center(&icon, &thumb);
        }

        let title = controls::label(mtm, &shown.title);
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        title.setContentCompressionResistancePriority_forOrientation(
            250.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let middle = vertical(mtm, 3.0);
        middle.addArrangedSubview(&title);
        let text = secondary(mtm, &shown.text);
        if shown.progress.is_some() {
            let bar = NSProgressIndicator::initWithFrame(
                <NSProgressIndicator as objc2::MainThreadOnly>::alloc(mtm),
                CGRect::new(CGPoint::ZERO, CGSize::new(ROW_TEXT, 6.0)),
            );
            bar.setStyle(NSProgressIndicatorStyle::Bar);
            bar.setControlSize(NSControlSize::Small);
            bar.setIndeterminate(false);
            bar.setMaxValue(100.0);
            middle.addArrangedSubview(&bar);
            bar.widthAnchor()
                .constraintEqualToAnchor(&middle.widthAnchor())
                .setActive(true);
            self.meters.push(Meter {
                id: row.id,
                bar,
                text: text.clone(),
            });
        }
        if let Some(failure) = &shown.failure {
            middle.addArrangedSubview(&wrap_label(
                mtm,
                &failure.text(),
                &NSFont::systemFontOfSize(11.0),
                &NSColor::systemRedColor(),
                ROW_TEXT,
            ));
        } else {
            middle.addArrangedSubview(&text);
        }

        let line = controls::stack(
            mtm,
            &[&*thumb as &NSView, &middle, &spacer(mtm)],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        line.setSpacing(10.0);
        for entry in &shown.actions {
            let button = small_button(mtm, &entry.title, entry.selector);
            button.setTag(isize::try_from(row.id).unwrap_or(0));
            line.addArrangedSubview(&button);
        }
        layout::fixed_width(&line, CONTENT);
        return line;
    }
}
