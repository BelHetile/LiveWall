use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSCollectionViewItem, NSColor, NSControlSize, NSDraggingImageComponent,
    NSDraggingImageComponentIconKey, NSFont, NSImage, NSImageView, NSLayoutConstraintOrientation,
    NSLineBreakMode, NSProgressIndicator, NSProgressIndicatorStyle, NSResponder, NSStackView,
    NSTextField, NSUserInterfaceLayoutOrientation, NSView, NSViewController,
};
use objc2_core_foundation::{CGFloat, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspectFill};

use crate::ui::controls;
use crate::ui::{layout, motion, ns};

use super::{Cell, GAP, INSET, Mark};

const ASPECT: CGFloat = 10.0 / 16.0;
const RADIUS: CGFloat = 8.0;
const RING: CGFloat = 3.0;
const RING_KEY: &str = "ring";
const TEXT_GAP: CGFloat = 6.0;
const BAR_INSET: CGFloat = 8.0;
const BAR: usize = 4;

define_class!(
    #[unsafe(super(NSCollectionViewItem, NSViewController, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    pub(super) struct Tile;

    unsafe impl NSObjectProtocol for Tile {}

    impl Tile {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            self.build();
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            let changed = self.isSelected() != selected;
            let _: () = unsafe { msg_send![super(self), setSelected: selected] };
            self.paint(changed);
        }

        #[unsafe(method_id(draggingImageComponents))]
        fn components(&self) -> Retained<NSArray<NSDraggingImageComponent>> {
            let base = unsafe { msg_send![super(self), draggingImageComponents] };
            with_thumbnail(&self.view(), base, RADIUS)
        }
    }
);

pub(super) fn with_thumbnail(
    view: &NSView,
    base: Retained<NSArray<NSDraggingImageComponent>>,
    radius: CGFloat,
) -> Retained<NSArray<NSDraggingImageComponent>> {
    let Some(thumb) = view
        .subviews()
        .iter()
        .find_map(|sub| sub.downcast::<Thumb>().ok())
    else {
        return base;
    };
    let image = thumb
        .layer()
        .and_then(|host| unsafe { host.sublayers() })
        .and_then(|layers| layers.firstObject())
        .and_then(|picture| unsafe { picture.contents() })
        .and_then(|contents| contents.downcast::<NSImage>().ok());
    let Some(image) = image else {
        return base;
    };
    let frame = thumb.frame();
    let component = NSDraggingImageComponent::draggingImageComponentWithKey(unsafe {
        NSDraggingImageComponentIconKey
    });
    unsafe { component.setContents(Some(&controls::filled(image, frame.size, radius))) };
    component.setFrame(frame);
    let mut all: Vec<Retained<NSDraggingImageComponent>> = vec![component];
    all.extend(base.iter());
    return NSArray::from_retained_slice(&all);
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub(super) struct Thumb;

    unsafe impl NSObjectProtocol for Thumb {}

    impl Thumb {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some(host) = self.layer()
                && let Some(layers) = unsafe { host.sublayers() }
            {
                for layer in &layers {
                    layer.setFrame(host.bounds());
                }
            }
            CATransaction::commit();
        }
    }
);

pub(super) fn label(
    mtm: MainThreadMarker,
    font: &NSFont,
    color: &NSColor,
) -> Retained<NSTextField> {
    let label = controls::label(mtm, "");
    label.setFont(Some(font));
    label.setTextColor(Some(color));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    label.setContentCompressionResistancePriority_forOrientation(
        1.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    label.setTranslatesAutoresizingMaskIntoConstraints(false);
    return label;
}

pub(super) fn progress_bar(mtm: MainThreadMarker) -> Retained<NSProgressIndicator> {
    let bar = NSProgressIndicator::new(mtm);
    bar.setStyle(NSProgressIndicatorStyle::Bar);
    bar.setIndeterminate(false);
    bar.setMinValue(0.0);
    bar.setMaxValue(1.0);
    bar.setControlSize(NSControlSize::Small);
    bar.setTranslatesAutoresizingMaskIntoConstraints(false);
    return bar;
}

pub(super) fn title_font() -> Retained<NSFont> {
    return NSFont::systemFontOfSize(NSFont::systemFontSize());
}

pub(super) fn meta_font() -> Retained<NSFont> {
    return NSFont::systemFontOfSize(NSFont::smallSystemFontSize());
}

pub(super) fn mark_view(mtm: MainThreadMarker, mark: &Mark) -> Option<Retained<NSView>> {
    let image = controls::symbol(mark.icon)?;
    let tint = if mark.active {
        NSColor::controlAccentColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    let glyph = NSImageView::imageViewWithImage(&image, mtm);
    glyph.setContentTintColor(Some(&tint));
    let Some(short) = &mark.short else {
        glyph.setToolTip(Some(&ns(&mark.tip)));
        return Some(Retained::into_super(Retained::into_super(glyph)));
    };
    let text = NSTextField::labelWithString(&ns(short), mtm);
    text.setFont(Some(&meta_font()));
    text.setTextColor(Some(&tint));
    let row =
        NSStackView::stackViewWithViews(&NSArray::from_slice(&[&*glyph as &NSView, &text]), mtm);
    row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    row.setSpacing(2.0);
    row.setToolTip(Some(&ns(&mark.tip)));
    return Some(Retained::into_super(row));
}

impl Tile {
    fn build(&self) {
        let mtm = self.mtm();
        let root = NSView::new(mtm);
        let thumb: Retained<Thumb> = unsafe { msg_send![Thumb::alloc(mtm), init] };
        thumb.setWantsLayer(true);
        if let Some(host) = thumb.layer() {
            host.setCornerRadius(RADIUS);
            host.setMasksToBounds(true);
            host.setBackgroundColor(Some(&NSColor::quaternaryLabelColor().CGColor()));
            let picture = CALayer::new();
            picture.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            host.addSublayer(&picture);
        }
        thumb.setTranslatesAutoresizingMaskIntoConstraints(false);
        let title = label(mtm, &title_font(), &NSColor::labelColor());
        let meta = label(mtm, &meta_font(), &NSColor::secondaryLabelColor());
        let marks = NSStackView::new(mtm);
        marks.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        marks.setSpacing(4.0);
        marks.setTranslatesAutoresizingMaskIntoConstraints(false);
        marks.setContentHuggingPriority_forOrientation(
            750.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        marks.setContentCompressionResistancePriority_forOrientation(
            1000.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let bar = progress_bar(mtm);
        bar.setHidden(true);
        for view in [&*thumb as &NSView, &title, &meta, &marks, &bar] {
            root.addSubview(view);
        }
        layout::pin_horizontal(&thumb, &root, 0.0);
        thumb
            .topAnchor()
            .constraintEqualToAnchor(&root.topAnchor())
            .setActive(true);
        layout::aspect_ratio(&thumb, ASPECT);
        title
            .topAnchor()
            .constraintEqualToAnchor_constant(&thumb.bottomAnchor(), TEXT_GAP)
            .setActive(true);
        title
            .leadingAnchor()
            .constraintEqualToAnchor(&root.leadingAnchor())
            .setActive(true);
        title
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor(&root.trailingAnchor())
            .setActive(true);
        meta.topAnchor()
            .constraintEqualToAnchor(&title.bottomAnchor())
            .setActive(true);
        meta.leadingAnchor()
            .constraintEqualToAnchor(&root.leadingAnchor())
            .setActive(true);
        meta.trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&marks.leadingAnchor(), -6.0)
            .setActive(true);
        marks
            .trailingAnchor()
            .constraintEqualToAnchor(&root.trailingAnchor())
            .setActive(true);
        marks
            .centerYAnchor()
            .constraintEqualToAnchor(&meta.centerYAnchor())
            .setActive(true);
        layout::pin_horizontal(&bar, &thumb, BAR_INSET);
        bar.bottomAnchor()
            .constraintEqualToAnchor_constant(&thumb.bottomAnchor(), -BAR_INSET)
            .setActive(true);
        self.setView(&root);
        self.setTextField(Some(&title));
    }

    fn part(&self, index: usize) -> Option<Retained<NSView>> {
        let views = self.view().subviews();
        return (index < views.count()).then(|| views.objectAtIndex(index));
    }

    pub(super) fn refill(&self, old: &Cell, cell: &Cell) {
        if old.image != cell.image
            && let Some(thumb) = self.part(0)
        {
            motion::crossfade(&thumb);
        }
        if old.markers != cell.markers
            && let Some(marks) = self.part(3)
        {
            motion::crossfade(&marks);
        }
        self.fill(cell);
    }

    pub(super) fn fill(&self, cell: &Cell) {
        let mtm = self.mtm();
        if let Some(title) = self.textField() {
            title.setStringValue(&ns(&cell.title));
        }
        if let Some(meta) = self
            .part(2)
            .and_then(|view| view.downcast::<NSTextField>().ok())
        {
            meta.setStringValue(&ns(&cell.meta));
        }
        if let Some(thumb) = self.part(0)
            && let Some(host) = thumb.layer()
            && let Some(layers) = unsafe { host.sublayers() }
            && let Some(picture) = layers.firstObject()
        {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            unsafe {
                picture.setContents(
                    cell.image
                        .as_deref()
                        .map(|image| image as &objc2::runtime::AnyObject),
                );
            };
            CATransaction::commit();
        }
        if let Some(marks) = self
            .part(3)
            .and_then(|view| view.downcast::<NSStackView>().ok())
        {
            let views: Vec<Retained<NSView>> = cell
                .markers
                .iter()
                .filter_map(|mark| mark_view(mtm, mark))
                .collect();
            let refs: Vec<&NSView> = views.iter().map(AsRef::as_ref).collect();
            marks.setViews_inGravity(
                &NSArray::from_slice(&refs),
                objc2_app_kit::NSStackViewGravity::Trailing,
            );
        }
        self.show_progress(cell.progress);
        self.paint(false);
    }

    pub(super) fn show_progress(&self, progress: Option<f64>) {
        if let Some(bar) = self
            .part(BAR)
            .and_then(|view| view.downcast::<NSProgressIndicator>().ok())
        {
            bar.setHidden(progress.is_none());
            bar.setDoubleValue(progress.unwrap_or(0.0));
        }
    }

    fn paint(&self, animated: bool) {
        if let Some(thumb) = self.part(0)
            && let Some(host) = thumb.layer()
        {
            let accent = NSColor::controlAccentColor();
            let color = if self.isSelected() {
                accent.CGColor()
            } else {
                accent.colorWithAlphaComponent(0.0).CGColor()
            };
            let before = unsafe { host.presentationLayer() }.and_then(|shown| shown.borderColor());
            host.removeAnimationForKey(&ns(RING_KEY));
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            host.setBorderWidth(RING);
            host.setBorderColor(Some(&color));
            CATransaction::commit();
            if animated
                && motion::live(&thumb)
                && let Some(before) = before
            {
                motion::from(&host, "borderColor", RING_KEY, before.as_ref());
            }
        }
    }
}

pub(super) fn tile_size(available: CGFloat, minimum: CGFloat, text: CGFloat) -> CGSize {
    let width = (available - 2.0 * INSET).max(minimum);
    let columns = ((width + GAP) / (minimum + GAP)).floor().max(1.0);
    let tile = ((width - GAP * (columns - 1.0)) / columns).floor();
    return CGSize::new(tile, (tile * ASPECT).round() + TEXT_GAP + text);
}
