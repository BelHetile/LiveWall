use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSBox, NSBoxType, NSButton, NSCellImagePosition, NSColor, NSControlSize,
    NSFont, NSFontWeightRegular, NSFontWeightSemibold, NSGridView, NSImage,
    NSLayoutConstraintOrientation, NSLineBreakMode, NSProgressIndicator, NSProgressIndicatorStyle,
    NSResponder, NSScrollView, NSStackView, NSTextField, NSUserInterfaceLayoutOrientation, NSView,
    NSViewController,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};

use workshop::Standing;

use crate::i18n::{self, tr};
use crate::ui::thumb::Thumb;
use crate::ui::workshop::bridge::Failure;
use crate::ui::workshop::format;
use crate::ui::workshop::preview::Preview;
use crate::ui::workshop::state::{CommentPhase, FACETS, Info, Primary, State};
use crate::ui::workshop::target;
use crate::ui::{controls, layout, ns};

pub const SIDE: CGFloat = 340.0;
const INSET: CGFloat = 16.0;
const WIDTH: CGFloat = SIDE - 2.0 * INSET;
const GAP: CGFloat = 11.0;
const CHIP_GAP: CGFloat = 6.0;

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    pub(super) struct Flipped;

    unsafe impl NSObjectProtocol for Flipped {}

    impl Flipped {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
    }
);

pub(super) fn flipped(mtm: MainThreadMarker) -> Retained<Flipped> {
    let view: Retained<Flipped> = unsafe { msg_send![Flipped::alloc(mtm), init] };
    return view;
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    pub(super) struct FlowView;

    unsafe impl NSObjectProtocol for FlowView {}

    impl FlowView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_size(&self) -> CGSize {
            return self.frame().size;
        }
    }
);

impl FlowView {
    pub fn new(mtm: MainThreadMarker, width: CGFloat) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), init] };
        view.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(width, 0.0)));
        return view;
    }

    pub fn arrange(&self, buttons: &[Retained<NSButton>], width: CGFloat) -> CGFloat {
        for old in &self.subviews() {
            old.removeFromSuperview();
        }
        self.setFrameSize(CGSize::new(width, 0.0));
        let mut x: CGFloat = 0.0;
        let mut y: CGFloat = 0.0;
        let mut row: CGFloat = 0.0;
        for button in buttons {
            let size = button.fittingSize();
            let w = size.width.ceil().max(24.0);
            let h = size.height.ceil().max(18.0);
            if x > 0.0 && x + w > width {
                x = 0.0;
                y += row + CHIP_GAP;
                row = 0.0;
            }
            button.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)));
            self.addSubview(button);
            x += w + CHIP_GAP;
            row = row.max(h);
        }
        let height = if buttons.is_empty() { 0.0 } else { y + row };
        self.setFrameSize(CGSize::new(width, height));
        self.invalidateIntrinsicContentSize();
        return height;
    }
}

pub(super) fn wrap_label(
    mtm: MainThreadMarker,
    text: &str,
    font: &NSFont,
    color: &NSColor,
    width: CGFloat,
) -> Retained<NSTextField> {
    let label = NSTextField::wrappingLabelWithString(&ns(text), mtm);
    label.setFont(Some(font));
    label.setTextColor(Some(color));
    label.setPreferredMaxLayoutWidth(width);
    label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    label.setMaximumNumberOfLines(0);
    return label;
}

pub(super) fn pill(
    mtm: MainThreadMarker,
    title: &str,
    action: objc2::runtime::Sel,
    active: bool,
    tag: isize,
) -> Retained<NSButton> {
    let button = crate::ui::workshop::button(&ns(title), Some(&target(mtm)), Some(action), mtm);
    button.setControlSize(NSControlSize::Small);
    button.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    button.setTag(tag);
    if active {
        button.setBezelColor(Some(&NSColor::controlAccentColor()));
    }
    return button;
}

pub struct DetailsPanel {
    pub controller: Retained<NSViewController>,
    scroll: Retained<NSScrollView>,
    doc: Retained<Flipped>,
    preview: Retained<Thumb>,
    stack: Retained<NSStackView>,
    empty: Retained<NSTextField>,
    actions: Retained<NSStackView>,
    primary: Retained<NSButton>,
    opinions: Retained<NSStackView>,
    favorite: Retained<NSButton>,
    up: Retained<NSButton>,
    down: Retained<NSButton>,
    progress: Retained<NSStackView>,
    bar: Retained<NSProgressIndicator>,
    percent: Retained<NSTextField>,
    failure: Retained<NSTextField>,
}

pub(super) fn primary_title(primary: &Primary) -> (String, &'static str) {
    return match primary {
        Primary::Download => (tr("Download"), "arrow.down.circle"),
        Primary::Downloading(_) => (tr("Cancel"), "xmark.circle"),
        Primary::Update => (tr("Update"), "arrow.triangle.2.circlepath"),
        Primary::SetWallpaper(_) => (tr("Set as Wallpaper"), "photo.on.rectangle"),
    };
}

pub(super) fn favorite_title(standing: Standing) -> (String, &'static str) {
    return if standing.favorite {
        (tr("Remove from Favorites"), "star.slash")
    } else {
        (tr("Add to Favorites"), "star")
    };
}

fn opinion(mtm: MainThreadMarker, action: objc2::runtime::Sel) -> Retained<NSButton> {
    let button = crate::ui::workshop::button(&ns(""), Some(&target(mtm)), Some(action), mtm);
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    layout::fixed_width(&button, 44.0);
    return button;
}

fn show_opinion(button: &NSButton, icon: &str, on: bool, label: &str) {
    let name = if on {
        format!("{icon}.fill")
    } else {
        icon.to_string()
    };
    button.setImage(controls::symbol(&name).as_deref());
    button.setToolTip(Some(&ns(label)));
    button.setAccessibilityLabel(Some(&ns(label)));
}

fn section(mtm: MainThreadMarker, title: &str) -> Retained<NSTextField> {
    let label = controls::label(mtm, title);
    label.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, unsafe {
        NSFontWeightSemibold
    })));
    return label;
}

fn facts(mtm: MainThreadMarker, info: &Info) -> Retained<NSGridView> {
    let grid = NSGridView::gridViewWithNumberOfColumns_rows(2, 0, mtm);
    grid.setRowSpacing(5.0);
    grid.setColumnSpacing(10.0);
    let rows = [
        (tr("Type"), format::kind_title(info.kind)),
        (tr("Size"), format::megabytes(info.size)),
        (tr("Rating"), format::rating(info.stars, Some(info.votes))),
        (tr("Subscribers"), format::compact(info.subscriptions)),
        (tr("Updated"), format::date(info.updated)),
    ];
    for (name, value) in rows {
        let name = controls::label(mtm, &name);
        name.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let value = controls::label(mtm, &value);
        for label in [&name, &value] {
            label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        }
        grid.addRowWithViews(&NSArray::from_slice(&[&*name as &NSView, &value]));
    }
    grid.setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    return grid;
}

impl DetailsPanel {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);
        let doc = flipped(mtm);
        scroll.setDocumentView(Some(&doc));
        let preview = Thumb::new(mtm, 11.0);
        preview.setTranslatesAutoresizingMaskIntoConstraints(true);
        doc.addSubview(&preview);
        let stack = NSStackView::new(mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        stack.setAlignment(objc2_app_kit::NSLayoutAttribute::Leading);
        stack.setSpacing(GAP);
        doc.addSubview(&stack);

        let primary = crate::ui::workshop::button(
            &ns(""),
            Some(&target(mtm)),
            Some(sel!(detailsPrimary:)),
            mtm,
        );
        primary.setControlSize(NSControlSize::Large);
        primary.setImagePosition(NSCellImagePosition::ImageLeading);
        primary.setImageHugsTitle(true);
        primary.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let more =
            crate::ui::workshop::button(&ns(""), Some(&target(mtm)), Some(sel!(detailsMore:)), mtm);
        more.setImage(controls::symbol("ellipsis").as_deref());
        more.setImagePosition(NSCellImagePosition::ImageOnly);
        more.setControlSize(NSControlSize::Large);
        more.setToolTip(Some(&ns(&tr("More actions"))));
        more.setAccessibilityLabel(Some(&ns(&tr("More actions"))));
        let actions = controls::stack(
            mtm,
            &[&primary, &more],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        layout::fixed_width(&actions, WIDTH);

        let favorite = opinion(mtm, sel!(detailsFavorite:));
        let up = opinion(mtm, sel!(rateUp:));
        let down = opinion(mtm, sel!(rateDown:));
        let opinions = controls::stack(
            mtm,
            &[&favorite, &up, &down],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );

        let bar = NSProgressIndicator::new(mtm);
        bar.setStyle(NSProgressIndicatorStyle::Bar);
        bar.setControlSize(NSControlSize::Small);
        bar.setIndeterminate(false);
        bar.setMaxValue(100.0);
        let percent = controls::label(mtm, "");
        percent.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            11.0,
            unsafe { NSFontWeightRegular },
        )));
        percent.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let progress = controls::stack(
            mtm,
            &[&bar, &percent],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        layout::fixed_width(&progress, WIDTH);

        let failure = wrap_label(
            mtm,
            "",
            &NSFont::systemFontOfSize(12.0),
            &NSColor::systemRedColor(),
            WIDTH,
        );
        failure.setHidden(true);

        let root = NSView::new(mtm);
        scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&scroll);
        layout::pin(&scroll, &root, 0.0);
        let empty = controls::label(mtm, &tr("Select a wallpaper to see its details."));
        empty.setTextColor(Some(&NSColor::secondaryLabelColor()));
        empty.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&empty);
        layout::center(&empty, &root);
        let controller = NSViewController::new(mtm);
        controller.setView(&root);
        return Self {
            controller,
            scroll,
            doc,
            preview,
            stack,
            empty,
            actions,
            primary,
            opinions,
            favorite,
            up,
            down,
            progress,
            bar,
            percent,
            failure,
        };
    }

    pub fn show_primary(&self, primary: &Primary) {
        let (title, icon) = primary_title(primary);
        self.primary.setTitle(&ns(&title));
        self.primary.setImage(controls::symbol(icon).as_deref());
        let busy = matches!(primary, Primary::Downloading(_));
        let accent = NSColor::controlAccentColor();
        self.primary
            .setBezelColor((!busy).then_some(accent.as_ref()));
        if let Primary::Downloading(percent) = primary {
            self.bar.setDoubleValue(f64::from(*percent));
            self.percent.setStringValue(&ns(&format!("{percent}%")));
        } else {
            self.bar.setDoubleValue(0.0);
        }
        if self.progress.isHidden() == busy {
            self.progress.setHidden(!busy);
            self.arrange();
        }
    }

    pub fn show_failure(&self, failure: Option<&Failure>) {
        let text = failure.map(Failure::text).unwrap_or_default();
        if self.failure.stringValue().to_string() != text {
            self.failure.setStringValue(&ns(&text));
            self.failure.setHidden(text.is_empty());
            self.arrange();
        }
    }

    pub fn show_standing(&self, standing: Standing, enabled: bool) {
        for button in [&self.favorite, &self.up, &self.down] {
            button.setEnabled(enabled);
        }
        let (title, _) = favorite_title(standing);
        show_opinion(&self.favorite, "star", standing.favorite, &title);
        let (up, down) = (standing.vote == Some(true), standing.vote == Some(false));
        show_opinion(&self.up, "hand.thumbsup", up, &tr("Rate Up"));
        show_opinion(&self.down, "hand.thumbsdown", down, &tr("Rate Down"));
    }

    pub fn preview_visible(&self) -> bool {
        let rect = self.preview.visibleRect();
        return rect.size.height > 4.0 && rect.size.width > 4.0;
    }

    pub fn show_preview_image(&self, image: Option<&NSImage>) {
        self.preview.show(image);
    }

    pub fn render(&self, state: &State, preview: &mut Preview, reset_scroll: bool) {
        let selected = state.selected_info();
        self.empty.setHidden(selected.is_some());
        self.scroll.setHidden(selected.is_none());
        let Some(info) = selected else {
            return;
        };
        let mtm = MainThreadMarker::new().expect("main thread");
        let image = preview.detail(&info.preview);
        self.preview.show(image.as_deref());
        let detail = state.details.get(&info.id);

        for old in &self.stack.arrangedSubviews() {
            self.stack.removeArrangedSubview(&old);
            old.removeFromSuperview();
        }
        let title = wrap_label(
            mtm,
            &info.title,
            &NSFont::boldSystemFontOfSize(15.0),
            &NSColor::labelColor(),
            WIDTH,
        );
        self.stack.addArrangedSubview(&title);

        let by = controls::label(mtm, &tr("by"));
        by.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        by.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let author_title = if info.author.is_empty() {
            tr("Unknown creator")
        } else {
            info.author.clone()
        };
        let author = crate::ui::workshop::button(
            &ns(&author_title),
            Some(&target(mtm)),
            Some(sel!(detailsAuthor:)),
            mtm,
        );
        author.setBordered(false);
        author.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        author.setContentTintColor(Some(&NSColor::linkColor()));
        author.setToolTip(Some(&ns(&tr("Show more from this creator"))));
        let author_row =
            NSStackView::stackViewWithViews(&NSArray::from_slice(&[&*by as &NSView, &author]), mtm);
        author_row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        author_row.setSpacing(4.0);
        self.stack.addArrangedSubview(&author_row);

        self.stack.addArrangedSubview(&self.actions);
        self.stack.addArrangedSubview(&self.progress);
        self.stack.addArrangedSubview(&self.failure);
        self.stack.addArrangedSubview(&self.opinions);
        self.stack.addArrangedSubview(&facts(mtm, &info));

        if let Some(detail) = detail {
            if let Some(failure) = &detail.failed {
                let failed = wrap_label(
                    mtm,
                    &failure.text(),
                    &NSFont::systemFontOfSize(12.0),
                    &NSColor::secondaryLabelColor(),
                    WIDTH,
                );
                self.stack.addArrangedSubview(&failed);
                let retry = crate::ui::workshop::button(
                    &ns(&tr("Try Again")),
                    Some(&target(mtm)),
                    Some(sel!(detailsRetry:)),
                    mtm,
                );
                retry.setControlSize(NSControlSize::Small);
                self.stack.addArrangedSubview(&retry);
            } else if detail.loading && detail.info.is_none() {
                let loading = wrap_label(
                    mtm,
                    &tr("Loading details…"),
                    &NSFont::systemFontOfSize(12.0),
                    &NSColor::secondaryLabelColor(),
                    WIDTH,
                );
                self.stack.addArrangedSubview(&loading);
            }
        }

        if !info.description.trim().is_empty() {
            self.stack.addArrangedSubview(&section(mtm, &tr("About")));
            let about = wrap_label(
                mtm,
                info.description.trim(),
                &NSFont::systemFontOfSize(12.0),
                &NSColor::labelColor(),
                WIDTH,
            );
            about.setSelectable(true);
            self.stack.addArrangedSubview(&about);
        }

        if !info.tags.is_empty() {
            self.stack.addArrangedSubview(&section(mtm, &tr("Tags")));
            let flow = FlowView::new(mtm, WIDTH);
            let mut buttons = Vec::new();
            for (index, tag) in info.tags.iter().enumerate() {
                let active = FACETS.iter().any(|facet| state.filters.has(*facet, tag));
                buttons.push(pill(
                    mtm,
                    &tr(tag),
                    sel!(detailsTag:),
                    active,
                    isize::try_from(index).unwrap_or(0),
                ));
            }
            flow.arrange(&buttons, WIDTH);
            self.stack.addArrangedSubview(&flow);
        }

        if let Some(detail) = detail {
            let separator = NSBox::new(mtm);
            separator.setBoxType(NSBoxType::Separator);
            separator.setFrameSize(CGSize::new(WIDTH, 1.0));
            self.stack.addArrangedSubview(&separator);
            let open_title = i18n::trf(
                "Comments (%ld)",
                &[i18n::Arg::Int(
                    i64::try_from(info.comments).unwrap_or(i64::MAX),
                )],
            );
            let toggle = crate::ui::workshop::button(
                &ns(&open_title),
                Some(&target(mtm)),
                Some(sel!(detailsComments:)),
                mtm,
            );
            toggle.setBordered(false);
            let icon = if detail.comments_open {
                "chevron.down"
            } else {
                "chevron.right"
            };
            toggle.setImage(controls::symbol(icon).as_deref());
            toggle.setImagePosition(NSCellImagePosition::ImageLeading);
            toggle.setImageHugsTitle(true);
            toggle.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, unsafe {
                NSFontWeightSemibold
            })));
            toggle.setContentTintColor(Some(&NSColor::labelColor()));
            self.stack.addArrangedSubview(&toggle);
            if detail.comments_open {
                self.render_comments(mtm, detail);
            }
        }

        self.arrange();
        if reset_scroll {
            let clip = self.scroll.contentView();
            let top = -self.scroll.contentInsets().top;
            clip.scrollToPoint(CGPoint::new(0.0, top));
            self.scroll.reflectScrolledClipView(&clip);
        }
    }

    fn arrange(&self) {
        let height = self.stack.fittingSize().height.max(1.0);
        self.preview.setFrame(CGRect::new(
            CGPoint::new(INSET, INSET),
            CGSize::new(WIDTH, WIDTH),
        ));
        self.preview.setNeedsLayout(true);
        let top = INSET + WIDTH + 14.0;
        self.stack.setFrame(CGRect::new(
            CGPoint::new(INSET, top),
            CGSize::new(WIDTH, height),
        ));
        self.stack.layoutSubtreeIfNeeded();
        self.doc.setFrame(CGRect::new(
            CGPoint::ZERO,
            CGSize::new(SIDE, top + height + 20.0),
        ));
    }

    fn render_comments(&self, mtm: MainThreadMarker, detail: &crate::ui::workshop::state::Detail) {
        let comments = &detail.comments;
        match &comments.phase {
            CommentPhase::Loading | CommentPhase::Idle => {
                let loading = wrap_label(
                    mtm,
                    &tr("Loading comments…"),
                    &NSFont::systemFontOfSize(12.0),
                    &NSColor::secondaryLabelColor(),
                    WIDTH,
                );
                self.stack.addArrangedSubview(&loading);
            }
            CommentPhase::Failed(failure) => {
                let failed = wrap_label(
                    mtm,
                    &failure.text(),
                    &NSFont::systemFontOfSize(12.0),
                    &NSColor::secondaryLabelColor(),
                    WIDTH,
                );
                self.stack.addArrangedSubview(&failed);
                let retry = crate::ui::workshop::button(
                    &ns(&tr("Try Again")),
                    Some(&target(mtm)),
                    Some(sel!(commentsRetry:)),
                    mtm,
                );
                retry.setControlSize(NSControlSize::Small);
                self.stack.addArrangedSubview(&retry);
            }
            CommentPhase::Ready | CommentPhase::LoadingMore | CommentPhase::MoreFailed(_) => {
                if comments.items.is_empty() {
                    let none = wrap_label(
                        mtm,
                        &tr("No comments yet."),
                        &NSFont::systemFontOfSize(12.0),
                        &NSColor::secondaryLabelColor(),
                        WIDTH,
                    );
                    self.stack.addArrangedSubview(&none);
                }
                for comment in &comments.items {
                    let author = wrap_label(
                        mtm,
                        &format!("{} · {}", comment.author, format::date(comment.timestamp)),
                        &NSFont::systemFontOfSize(11.0),
                        &NSColor::secondaryLabelColor(),
                        WIDTH,
                    );
                    self.stack.addArrangedSubview(&author);
                    let text = wrap_label(
                        mtm,
                        &comment.text,
                        &NSFont::systemFontOfSize(12.0),
                        &NSColor::labelColor(),
                        WIDTH,
                    );
                    text.setSelectable(true);
                    self.stack.addArrangedSubview(&text);
                }
                if let CommentPhase::MoreFailed(failure) = &comments.phase {
                    let failed = wrap_label(
                        mtm,
                        &failure.text(),
                        &NSFont::systemFontOfSize(12.0),
                        &NSColor::secondaryLabelColor(),
                        WIDTH,
                    );
                    self.stack.addArrangedSubview(&failed);
                    let retry = crate::ui::workshop::button(
                        &ns(&tr("Try Again")),
                        Some(&target(mtm)),
                        Some(sel!(commentsRetry:)),
                        mtm,
                    );
                    retry.setControlSize(NSControlSize::Small);
                    self.stack.addArrangedSubview(&retry);
                } else if comments.phase == CommentPhase::LoadingMore {
                    let loading = wrap_label(
                        mtm,
                        &tr("Loading comments…"),
                        &NSFont::systemFontOfSize(12.0),
                        &NSColor::secondaryLabelColor(),
                        WIDTH,
                    );
                    self.stack.addArrangedSubview(&loading);
                } else if (comments.items.len() as u64) < comments.total {
                    let more = crate::ui::workshop::button(
                        &ns(&tr("Load More Comments")),
                        Some(&target(mtm)),
                        Some(sel!(commentsMore:)),
                        mtm,
                    );
                    more.setControlSize(NSControlSize::Small);
                    self.stack.addArrangedSubview(&more);
                }
            }
        }
    }
}
