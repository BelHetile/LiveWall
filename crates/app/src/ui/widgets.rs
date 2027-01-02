use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAlert, NSAnimatablePropertyContainer, NSAnimationContext, NSAppearance,
    NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSAutoresizingMaskOptions, NSBezelStyle, NSBox,
    NSBoxType, NSButton, NSCellImagePosition, NSColor, NSColorPanel, NSControl, NSControlBorderShape, NSControlSize,
    NSControlStateValueMixed, NSControlTextEditingDelegate, NSEventModifierFlags, NSFocusRingType, NSFont,
    NSFontAttributeName, NSFontWeight, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSGlassEffectView, NSImage, NSImageSymbolConfiguration, NSImageView,
    NSLayoutConstraintOrientation, NSLineBreakMode, NSMenuItem, NSModalResponse, NSModalResponseOK, NSSavePanel,
    NSScrollView, NSScrollerStyle, NSStackView, NSStackViewDistribution, NSText, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSTextView, NSTintProminence, NSTitlePosition, NSUserInterfaceLayoutOrientation, NSView,
    NSWindow,
};
use objc2_core_foundation::{CGFloat, CGPoint};
use objc2_core_graphics::CGColor;
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSDictionary, NSEdgeInsets, NSObjectProtocol, NSSize, NSString,
};
use objc2_quartz_core::{
    CALayer, CAMediaTiming, CAMediaTimingFunction, CATransition, kCAMediaTimingFunctionEaseInEaseOut,
    kCAMediaTimingFunctionEaseOut, kCATransitionFade,
};

use crate::engine::layer::without_actions;
use crate::ui::palette::Theme;
use crate::ui::state::Marker;

const ESCAPE: &str = "\u{1b}";

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct Flipped;

    impl Flipped {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl Flipped {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        return unsafe { msg_send![super(this), init] };
    }
}

define_class!(
    // For what has a fixed width: a classic scroll bar would take its own from it, or make it wider now and then.
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    pub struct OverlayScroll;

    impl OverlayScroll {
        // macOS calls it too, when the app has started and when a mouse is connected.
        #[unsafe(method(setScrollerStyle:))]
        fn set_scroller_style(&self, _style: NSScrollerStyle) {
            let () = unsafe { msg_send![super(self), setScrollerStyle: NSScrollerStyle::Overlay] };
        }
    }
);

impl OverlayScroll {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setScrollerStyle(NSScrollerStyle::Overlay);
        return this;
    }
}

define_class!(
    // Lies above or below other views without catching a click.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct Passive;

    impl Passive {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

impl Passive {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        return unsafe { msg_send![super(this), init] };
    }
}

/// `AppKit` gives Escape only to a button with its own word for "Cancel", and in Russian that is another one.
pub fn add_cancel(alert: &NSAlert) {
    alert.addButtonWithTitle(&ns("Cancel")).setKeyEquivalent(&raw(ESCAPE));
}

/// Asks and waits for the answer. Usually an app does not end while it asks, and `LiveWall` has already taken its
/// wallpapers away by then.
pub fn ask(alert: &NSAlert) -> NSModalResponse {
    alert.window().setPreventsApplicationTerminationWhenModal(false);
    return alert.runModal();
}

/// The same for a file panel. Whether something was chosen.
pub fn choose(panel: &NSSavePanel) -> bool {
    panel.setPreventsApplicationTerminationWhenModal(false);
    return panel.runModal() == NSModalResponseOK;
}

/// A button that deletes something. `AppKit` does not give it Return, so it has to be clicked.
pub fn add_removal(alert: &NSAlert, title: &str) {
    alert.addButtonWithTitle(&ns(title)).setHasDestructiveAction(true);
}

/// Escape for a button that already has Return. What is returned belongs into the same window.
pub fn escape_for(button: &NSButton) -> Retained<NSButton> {
    let escape = NSButton::new(button.mtm());
    escape.setTitle(&raw(""));
    escape.setBordered(false);
    escape.setRefusesFirstResponder(true);
    if let Some(cell) = escape.cell() {
        cell.setAccessibilityElement(false);
    }
    escape.setKeyEquivalent(&raw(ESCAPE));
    unsafe {
        escape.setTarget(Some(button));
        escape.setAction(Some(sel!(performClick:)));
    }
    return escape;
}

pub struct Units {
    pub step: f64,
    pub format: fn(f64) -> String,
    pub parse: fn(&str) -> Option<f64>,
}

pub struct NumberIvars {
    units: Units,
    // Shown or taken over last. Any other text in a field that is being edited is not finished yet.
    settled: RefCell<String>,
}

use super::inspector::input::unfinished;

/// Return takes over what is in the field, Escape brings back what was there before. Without this Return goes on to the
/// default button, which sets the wallpaper.
fn finished(field: &NSTextField, view: &NSTextView, command: Sel) -> bool {
    if command == sel!(insertNewline:) {
        send(field);
        unsafe { view.selectAll(None) };
    } else if command == sel!(cancelOperation:) {
        field.abortEditing();
    } else {
        return false;
    }
    return true;
}

fn send(field: &NSTextField) {
    unsafe { field.sendAction_to(field.action(), field.target().as_deref()) };
}

define_class!(
    #[unsafe(super(NSTextField))]
    #[thread_kind = MainThreadOnly]
    pub struct TextField;

    unsafe impl NSObjectProtocol for TextField {}

    unsafe impl NSControlTextEditingDelegate for TextField {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _control: &NSControl, view: &NSTextView, command: Sel) -> bool {
            finished(self, view, command)
        }
    }

    unsafe impl NSTextFieldDelegate for TextField {}
);

impl TextField {
    /// Its text is also taken over when the user goes on to something else.
    pub fn new(mtm: MainThreadMarker, width: CGFloat) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        unsafe { this.setDelegate(Some(ProtocolObject::from_ref(&*this))) };
        if let Some(cell) = this.cell() {
            cell.setSendsActionOnEndEditing(true);
        }
        one_line(&this, width);
        return this;
    }
}

define_class!(
    #[unsafe(super(NSTextField))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NumberIvars]
    pub struct NumberField;

    unsafe impl NSObjectProtocol for NumberField {}

    unsafe impl NSControlTextEditingDelegate for NumberField {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _control: &NSControl, view: &NSTextView, command: Sel) -> bool {
            self.step(view, command)
        }
    }

    unsafe impl NSTextFieldDelegate for NumberField {}
);

impl NumberField {
    fn step(&self, view: &NSTextView, command: Sel) -> bool {
        let direction = if command == sel!(moveUp:) {
            1.0
        } else if command == sel!(moveDown:) {
            -1.0
        } else {
            let done = finished(self, view, command);
            if !self.editing() {
                self.setStringValue(&raw(&self.ivars().settled.borrow()));
            }
            return done;
        };
        let units = &self.ivars().units;
        if let Some(value) = (units.parse)(&view.string().to_string()) {
            view.setString(&ns(&(units.format)(value + direction * units.step)));
            send(self);
        }
        return true;
    }

    pub fn new(
        mtm: MainThreadMarker,
        units: Units,
        tag: isize,
        width: CGFloat,
        action: Sel,
        target: &AnyObject,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(NumberIvars { units, settled: RefCell::default() });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        unsafe { this.setDelegate(Some(ProtocolObject::from_ref(&*this))) };
        this.setFont(Some(&digits()));
        this.setAlignment(NSTextAlignment::Right);
        this.setBezeled(false);
        this.setBordered(false);
        this.setDrawsBackground(true);
        this.setBackgroundColor(Some(&NSColor::quaternarySystemFillColor()));
        this.setFocusRingType(NSFocusRingType::None);
        this.setTextColor(Some(&NSColor::secondaryLabelColor()));
        this.setWantsLayer(true);
        if let Some(layer) = this.layer() {
            layer.setCornerRadius(5.0);
            layer.setMasksToBounds(true);
        }
        if let Some(cell) = this.cell() {
            cell.setSendsActionOnEndEditing(true);
            cell.setScrollable(true);
        }
        this.setTag(tag);
        unsafe {
            this.setTarget(Some(target));
            this.setAction(Some(action));
        }
        this.widthAnchor().constraintEqualToConstant(width).setActive(true);
        this.setContentCompressionResistancePriority_forOrientation(1000.0, NSLayoutConstraintOrientation::Horizontal);
        return this;
    }

    /// The number the user has entered; from now on the text may be replaced by what became of it.
    pub fn value(&self) -> Option<f64> {
        let ivars = self.ivars();
        let text = self.current_text();
        let value = (ivars.units.parse)(&text);
        *ivars.settled.borrow_mut() = text;
        return value;
    }

    pub fn show(&self, value: f64) {
        let ivars = self.ivars();
        let text = (ivars.units.format)(value);
        let current = self.current_text();
        // A refresh must not replace unfinished input or move the cursor.
        if current == text || unfinished(self.editing(), &current, &ivars.settled.borrow()) {
            return;
        }
        self.setStringValue(&ns(&text));
        *ivars.settled.borrow_mut() = text;
    }

    fn current_text(&self) -> String {
        self.currentEditor().map_or_else(|| self.stringValue().to_string(), |editor| editor.string().to_string())
    }

    pub fn editing(&self) -> bool {
        return self.currentEditor().is_some();
    }
}

/// The field whose text is being edited now, if it only takes the text over at the end.
pub fn typing_in(window: &NSWindow) -> Option<Retained<NSTextField>> {
    let focus = window.firstResponder()?;
    let editor = focus.downcast_ref::<NSText>().filter(|text| text.isFieldEditor())?;
    let field = unsafe { editor.delegate() }?;
    let field: &NSTextField = AsRef::<AnyObject>::as_ref(&*field).downcast_ref()?;
    let ours = [NumberField::class(), TextField::class()].iter().any(|class| field.isKindOfClass(class));
    return ours.then(|| Retained::from(field));
}

pub enum Weight {
    Regular,
    Medium,
    Semibold,
}

impl Weight {
    fn value(&self) -> NSFontWeight {
        return unsafe {
            match self {
                Weight::Regular => NSFontWeightRegular,
                Weight::Medium => NSFontWeightMedium,
                Weight::Semibold => NSFontWeightSemibold,
            }
        };
    }
}

pub fn ns(text: &str) -> Retained<NSString> {
    return NSString::from_str(&crate::i18n::tr(text));
}

pub fn raw(text: &str) -> Retained<NSString> {
    return NSString::from_str(text);
}

pub fn font(size: CGFloat, weight: &Weight) -> Retained<NSFont> {
    return NSFont::systemFontOfSize_weight(size, weight.value());
}

pub fn digits() -> Retained<NSFont> {
    return NSFont::monospacedDigitSystemFontOfSize_weight(11.0, unsafe { NSFontWeightRegular });
}

pub fn label(
    mtm: MainThreadMarker,
    text: &str,
    size: CGFloat,
    weight: &Weight,
    color: &NSColor,
) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&ns(text), mtm);
    field.setFont(Some(&font(size, weight)));
    field.setTextColor(Some(color));
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    field.setMaximumNumberOfLines(1);
    field.setContentCompressionResistancePriority_forOrientation(250.0, NSLayoutConstraintOrientation::Horizontal);
    return field;
}

pub fn raw_label(
    mtm: MainThreadMarker,
    text: &str,
    size: CGFloat,
    weight: &Weight,
    color: &NSColor,
) -> Retained<NSTextField> {
    let field = label(mtm, "", size, weight, color);
    field.setStringValue(&raw(text));
    return field;
}

pub fn input(mtm: MainThreadMarker, placeholder: &str, width: CGFloat) -> Retained<NSTextField> {
    let field = NSTextField::textFieldWithString(&ns(""), mtm);
    field.setPlaceholderString(Some(&ns(placeholder)));
    one_line(&field, width);
    return field;
}

fn one_line(field: &NSTextField, width: CGFloat) {
    field.setUsesSingleLineMode(true);
    field.setLineBreakMode(NSLineBreakMode::ByClipping);
    if let Some(cell) = field.cell() {
        cell.setWraps(false);
        cell.setScrollable(true);
    }
    field.setFrameSize(NSSize::new(width, field.fittingSize().height));
    field.widthAnchor().constraintEqualToConstant(width).setActive(true);
}

pub fn styled(text: &str, font: &NSFont, color: &NSColor) -> Retained<NSAttributedString> {
    let keys: [&NSAttributedStringKey; 2] = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [font, color];
    let attributes = NSDictionary::from_slices(&keys, &values);
    return unsafe {
        NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &ns(text), Some(&attributes))
    };
}

pub fn symbol(name: &str, size: CGFloat) -> Option<Retained<NSImage>> {
    return described_symbol(name, size, None);
}

fn described_symbol(name: &str, size: CGFloat, description: Option<&NSString>) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&raw(name), description)?;
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, unsafe { NSFontWeightMedium });
    return image.imageWithSymbolConfiguration(&config);
}

pub fn symbol_view(mtm: MainThreadMarker, name: &str, size: CGFloat, tint: &NSColor) -> Retained<NSView> {
    let Some(image) = symbol(name, size) else {
        return NSView::new(mtm);
    };
    let view = NSImageView::imageViewWithImage(&image, mtm);
    view.setContentTintColor(Some(tint));
    return self::view(&view);
}

pub fn view(view: &NSView) -> Retained<NSView> {
    return Retained::from(view);
}

fn same(left: CGFloat, right: CGFloat) -> bool {
    return (left - right).abs() < 1e-6;
}

pub fn animate(duration: CGFloat, body: impl Fn()) {
    let changes = RcBlock::new(move |context: NonNull<NSAnimationContext>| {
        let context = unsafe { context.as_ref() };
        context.setDuration(duration);
        context.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe {
            kCAMediaTimingFunctionEaseInEaseOut
        })));
        context.setAllowsImplicitAnimation(true);
        body();
    });
    NSAnimationContext::runAnimationGroup_completionHandler(&changes, None);
}

pub fn fade(view: &NSView) {
    let Some(layer) = view.layer() else {
        return;
    };
    let transition = CATransition::new();
    transition.setType(unsafe { kCATransitionFade });
    transition.setDuration(0.2);
    transition
        .setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseOut })));
    layer.addAnimation_forKey(&transition, None);
}

// A view without a layer of its own tells its old values while a change is on its way, and "show" and then "hide" in the
// same moment would leave it on the screen.
pub fn alpha(view: &NSView, value: CGFloat) {
    view.setWantsLayer(true);
    if same(view.alphaValue(), value) {
        return;
    }
    animate(0.2, || view.animator().setAlphaValue(value));
}

pub fn reveal(view: &NSView, visible: bool) {
    let value = if visible { 1.0 } else { 0.0 };
    view.setWantsLayer(true);
    if view.isHidden() != visible && same(view.alphaValue(), value) {
        return;
    }
    animate(0.2, || {
        view.animator().setHidden(!visible);
        view.animator().setAlphaValue(value);
    });
}

pub fn stack(mtm: MainThreadMarker, views: &[&NSView], vertical: bool, spacing: CGFloat) -> Retained<NSStackView> {
    let list: Vec<Retained<NSView>> = views.iter().map(|view| Retained::from(*view)).collect();
    let stack = NSStackView::stackViewWithViews(&NSArray::from_retained_slice(&list), mtm);
    stack.setOrientation(if vertical {
        NSUserInterfaceLayoutOrientation::Vertical
    } else {
        NSUserInterfaceLayoutOrientation::Horizontal
    });
    stack.setSpacing(spacing);
    return stack;
}

pub fn insets(top: CGFloat, left: CGFloat, bottom: CGFloat, right: CGFloat) -> NSEdgeInsets {
    return NSEdgeInsets { top, left, bottom, right };
}

pub fn spacer(mtm: MainThreadMarker) -> Retained<NSView> {
    let view = NSView::new(mtm);
    view.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    return view;
}

const ROW_NAME_WIDTH: CGFloat = 92.0;

pub fn row(mtm: MainThreadMarker, title: &str, control: &NSView) -> Retained<NSStackView> {
    let name = label(mtm, title, 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
    name.widthAnchor().constraintEqualToConstant(ROW_NAME_WIDTH).setActive(true);
    let gap = spacer(mtm);
    let row = stack(mtm, &[&name, &gap, control], false, 8.0);
    row.setDistribution(NSStackViewDistribution::Fill);
    row.heightAnchor().constraintEqualToConstant(26.0).setActive(true);
    return row;
}

pub fn section(mtm: MainThreadMarker, title: &str, rows: &[&NSView]) -> Retained<NSStackView> {
    let header =
        raw_label(mtm, &crate::i18n::tr(title).to_uppercase(), 11.0, &Weight::Semibold, &NSColor::tertiaryLabelColor());
    let mut views: Vec<&NSView> = vec![&header];
    views.extend_from_slice(rows);
    let section = stack(mtm, &views, true, 2.0);
    section.setAlignment(objc2_app_kit::NSLayoutAttribute::Leading);
    section.setCustomSpacing_afterView(4.0, &header);
    for view in rows {
        view.leadingAnchor().constraintEqualToAnchor(&section.leadingAnchor()).setActive(true);
        view.trailingAnchor().constraintEqualToAnchor(&section.trailingAnchor()).setActive(true);
    }
    return section;
}

pub fn divider(mtm: MainThreadMarker, theme: &Theme) -> Retained<NSView> {
    let line = card(mtm, &theme.hairline, 0.0);
    line.heightAnchor().constraintEqualToConstant(1.0).setActive(true);
    return Retained::into_super(line);
}

pub fn pin(view: &NSView, to: &NSView, inset: CGFloat) {
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    view.leadingAnchor().constraintEqualToAnchor_constant(&to.leadingAnchor(), inset).setActive(true);
    view.trailingAnchor().constraintEqualToAnchor_constant(&to.trailingAnchor(), -inset).setActive(true);
    view.topAnchor().constraintEqualToAnchor_constant(&to.topAnchor(), inset).setActive(true);
    view.bottomAnchor().constraintEqualToAnchor_constant(&to.bottomAnchor(), -inset).setActive(true);
}

pub fn dark() -> Option<Retained<NSAppearance>> {
    return NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
}

pub fn cg(mtm: MainThreadMarker, color: &NSColor) -> Retained<CGColor> {
    let appearance = NSApplication::sharedApplication(mtm).effectiveAppearance();
    let out = std::cell::RefCell::new(None);
    appearance.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
        *out.borrow_mut() = Some(color.CGColor());
    }));
    return out.into_inner().unwrap_or_else(|| NSColor::clearColor().CGColor());
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    Fill,
    Border,
}

struct Coat {
    layer: Weak<CALayer>,
    part: Part,
    color: Retained<NSColor>,
}

/// The layers whose colors are not the same in light and dark.
#[derive(Default)]
struct Painted {
    coats: HashMap<(*const CALayer, Part), Coat>,
    crowded: usize,
}

thread_local! {
    static PAINTED: RefCell<Painted> = RefCell::default();
}

/// A view takes the color for light or dark by itself, a layer keeps the one it got until `repaint`.
pub fn fill(mtm: MainThreadMarker, layer: &CALayer, color: &NSColor) {
    paint(mtm, layer, Part::Fill, color);
}

/// The same for the border of a layer.
pub fn border(mtm: MainThreadMarker, layer: &CALayer, color: &NSColor) {
    paint(mtm, layer, Part::Border, color);
}

fn paint(mtm: MainThreadMarker, layer: &CALayer, part: Part, color: &NSColor) {
    lay(mtm, layer, part, color);
    let coat = Coat { layer: Weak::new(layer), part, color: color.retain() };
    PAINTED.with_borrow_mut(|painted| {
        if painted.coats.len() >= painted.crowded {
            painted.coats.retain(|_, coat| coat.layer.load().is_some());
            painted.crowded = (painted.coats.len() * 2).max(256);
        }
        painted.coats.insert((std::ptr::from_ref(layer), part), coat);
    });
}

fn lay(mtm: MainThreadMarker, layer: &CALayer, part: Part, color: &NSColor) {
    let color = cg(mtm, color);
    match part {
        Part::Fill => layer.setBackgroundColor(Some(&color)),
        Part::Border => layer.setBorderColor(Some(&color)),
    }
}

/// After a change between light and dark.
pub fn repaint(mtm: MainThreadMarker) {
    let alive = |coat: &Coat| Some((coat.layer.load()?, coat.part, coat.color.clone()));
    let painted: Vec<_> = PAINTED.with_borrow(|painted| painted.coats.values().filter_map(alive).collect());
    without_actions(|| {
        for (layer, part, color) in &painted {
            lay(mtm, layer, *part, color);
        }
    });
}

pub fn card(mtm: MainThreadMarker, fill: &NSColor, radius: CGFloat) -> Retained<NSBox> {
    let card = NSBox::new(mtm);
    card.setBoxType(NSBoxType::Custom);
    card.setTitlePosition(NSTitlePosition::NoTitle);
    card.setBorderWidth(0.0);
    card.setCornerRadius(radius);
    card.setFillColor(fill);
    card.setContentViewMargins(NSSize::ZERO);
    return card;
}

pub fn liquid_glass() -> bool {
    return AnyClass::get(c"NSGlassEffectView").is_some();
}

pub fn glass_bezel(button: &NSButton) {
    if !liquid_glass() {
        button.setBezelStyle(NSBezelStyle::Push);
        return;
    }
    button.setBezelStyle(NSBezelStyle::Glass);
    if button.respondsToSelector(sel!(setBorderShape:)) {
        button.setBorderShape(NSControlBorderShape::Capsule);
    }
}

pub fn glass(mtm: MainThreadMarker, content: &NSView, radius: CGFloat, tint: Option<&NSColor>) -> Retained<NSView> {
    if liquid_glass() {
        let glass = NSGlassEffectView::new(mtm);
        glass.setCornerRadius(radius);
        glass.setTintColor(tint);
        glass.setContentView(Some(content));
        pin(content, &glass, 0.0);
        return Retained::into_super(glass);
    }
    let fill = tint.map_or_else(|| NSColor::colorWithWhite_alpha(0.1, 0.55), |tint| tint.colorWithAlphaComponent(0.85));
    let card = card(mtm, &fill, radius);
    card.addSubview(content);
    pin(content, &card, 0.0);
    return Retained::into_super(card);
}

// A panel behind `content`: Liquid Glass where the system has it, a flat card in `fill` before macOS 26.
// The backdrop stays out of Auto Layout and only follows the holder: a glass view's own constraints
// win over the padding of rows without a fixed height.
pub fn surface(
    mtm: MainThreadMarker,
    content: &NSView,
    radius: CGFloat,
    fill: &NSColor,
    tint: Option<&NSColor>,
) -> Retained<NSView> {
    let holder = NSView::new(mtm);
    let backdrop: Retained<NSView> = if liquid_glass() {
        let glass = NSGlassEffectView::new(mtm);
        glass.setCornerRadius(radius);
        glass.setTintColor(tint);
        Retained::into_super(glass)
    } else {
        Retained::into_super(card(mtm, fill, radius))
    };
    backdrop.setTranslatesAutoresizingMaskIntoConstraints(true);
    backdrop.setFrame(holder.bounds());
    backdrop.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    holder.addSubview(&backdrop);
    holder.addSubview(content);
    pin(content, &holder, 0.0);
    return holder;
}

pub fn retint(surface: &NSView, fill: &NSColor, tint: Option<&NSColor>) {
    let Some(backdrop) = surface.subviews().firstObject() else {
        return;
    };
    let glass = if liquid_glass() { backdrop.downcast_ref::<NSGlassEffectView>() } else { None };
    if let Some(glass) = glass {
        glass.setTintColor(tint);
    } else if let Some(card) = backdrop.downcast_ref::<NSBox>() {
        card.setFillColor(fill);
    }
}

pub fn chip(mtm: MainThreadMarker, marker: &Marker, theme: &Theme) -> Retained<NSView> {
    let white = NSColor::whiteColor();
    let glyph = symbol_view(mtm, marker.icon, 10.0, &white);
    let text = label(mtm, &marker.text, 11.0, &Weight::Semibold, &white);
    text.setContentCompressionResistancePriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    let content = stack(mtm, &[&glyph, &text], false, 4.0);
    content.setEdgeInsets(insets(0.0, 8.0, 0.0, 8.0));
    content.heightAnchor().constraintEqualToConstant(22.0).setActive(true);
    let tint = marker.active.then(|| theme.accent.colorWithAlphaComponent(0.85));
    let view = glass(mtm, &content, 11.0, tint.as_deref());
    view.setAppearance(dark().as_deref());
    view.setToolTip(Some(&ns(&marker.tip)));
    return view;
}

pub fn button(
    mtm: MainThreadMarker,
    title: &str,
    icon: Option<&str>,
    action: Sel,
    target: &AnyObject,
) -> Retained<NSButton> {
    let button = unsafe { NSButton::buttonWithTitle_target_action(&ns(title), Some(target), Some(action), mtm) };
    glass_bezel(&button);
    button.setControlSize(NSControlSize::Large);
    if let Some(image) = icon.and_then(|name| symbol(name, 13.0)) {
        button.setImage(Some(&image));
        button.setImagePosition(if title.is_empty() {
            NSCellImagePosition::ImageOnly
        } else {
            NSCellImagePosition::ImageLeading
        });
    }
    return button;
}

pub fn secondary(button: &NSButton) {
    button.setBordered(true);
    glass_bezel(button);
    button.setControlSize(NSControlSize::Regular);
    button.setFont(Some(&font(12.0, &Weight::Regular)));
    button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
}

pub fn prominent(button: &NSButton, theme: &Theme) {
    button.setBezelColor(Some(&theme.accent_fill));
    if liquid_glass() && button.respondsToSelector(sel!(setTintProminence:)) {
        button.setTintProminence(NSTintProminence::Primary);
        return;
    }
    button.setContentTintColor(Some(&theme.accent_text));
    let current = button.font().unwrap_or_else(|| font(13.0, &Weight::Regular));
    button.setAttributedTitle(&styled(&button.title().to_string(), &current, &theme.accent_text));
    let tint = NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_slice(&[&*theme.accent_text]));
    if let Some(image) = button.image().and_then(|image| image.imageWithSymbolConfiguration(&tint)) {
        button.setImage(Some(&image));
    }
}

pub fn compact(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    target: Option<&AnyObject>,
) -> Retained<NSButton> {
    let button = unsafe { NSButton::buttonWithTitle_target_action(&ns(title), target, action, mtm) };
    glass_bezel(&button);
    button.setControlSize(NSControlSize::Small);
    return button;
}

pub fn icon_button(mtm: MainThreadMarker, name: &str, action: Sel, target: &AnyObject) -> Retained<NSButton> {
    let image = symbol(name, 13.0).unwrap_or_default();
    let button = unsafe { NSButton::buttonWithImage_target_action(&image, Some(target), Some(action), mtm) };
    button.setBordered(false);
    button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    button.widthAnchor().constraintEqualToConstant(22.0).setActive(true);
    return button;
}

/// The color panel of macOS stays open after the color it was opened for is gone, and comes back with the next window.
pub fn close_color_panel(mtm: MainThreadMarker) {
    if NSColorPanel::sharedColorPanelExists(mtm) {
        NSColorPanel::sharedColorPanel(mtm).orderOut(None);
    }
}

pub fn set_icon(button: &NSButton, (name, action): (&str, &str)) {
    let description = ns(action);
    if button.toolTip().as_deref() == Some(&description) {
        return;
    }
    if let Some(image) = described_symbol(name, 13.0, Some(&description)) {
        button.setImage(Some(&image));
    }
    button.setToolTip(Some(&description));
}

pub fn lock_mark(item: &NSMenuItem, icon: Option<&str>, checked: bool) {
    item.setState(isize::from(checked));
    let Some(image) = icon.and_then(|name| symbol(name, 12.0)) else {
        return;
    };
    unsafe {
        item.setOnStateImage(Some(&image));
        item.setMixedStateImage(Some(&image));
    }
    if !checked {
        item.setState(NSControlStateValueMixed);
    }
}

pub fn bind_menu_id(item: &NSMenuItem, id: uuid::Uuid) {
    unsafe { item.setRepresentedObject(Some(&raw(&id.to_string()))) };
}

pub fn menu_id(item: &NSMenuItem) -> Option<uuid::Uuid> {
    let value = item.representedObject()?.downcast::<NSString>().ok()?;
    return value.to_string().parse().ok();
}

pub fn bind_folder_choice(item: &NSMenuItem, choice: super::state::FolderChoice) {
    let (tag, represented) = choice.encode();
    item.setTag(tag);
    unsafe { item.setRepresentedObject(Some(&raw(&represented))) };
}

pub fn folder_choice(item: &NSMenuItem) -> Option<super::state::FolderChoice> {
    let value = item.representedObject()?.downcast::<NSString>().ok()?;
    return super::state::FolderChoice::decode(item.tag(), &value.to_string());
}

pub fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Sel,
    target: Option<&AnyObject>,
    tag: isize,
    shortcut: Option<(&str, NSEventModifierFlags)>,
) -> Retained<NSMenuItem> {
    let key = shortcut.map_or_else(NSString::new, |(key, _)| ns(key));
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &ns(title), Some(action), &key)
    };
    if let Some((_, modifiers)) = shortcut {
        item.setKeyEquivalentModifierMask(modifiers);
    }
    unsafe { item.setTarget(target) };
    item.setTag(tag);
    return item;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_leaves_unfinished_input_alone_but_a_taken_over_number_is_replaced() {
        assert!(unfinished(true, "12", "50%"));
        assert!(!unfinished(true, "500", "500"), "the number was taken over, its limit may be shown now");
        assert!(!unfinished(false, "12", "50%"), "nobody types any more");
    }
}
