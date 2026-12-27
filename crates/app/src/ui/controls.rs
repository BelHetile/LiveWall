use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSButton, NSColor, NSCompositingOperation, NSControl,
    NSControlSize, NSControlStateValue, NSControlStateValueOff, NSControlStateValueOn, NSEventType,
    NSFont, NSFontWeightRegular, NSImage, NSImageSymbolConfiguration, NSLayoutAttribute,
    NSMenuItem, NSStackView, NSTextAlignment, NSTextField, NSUserInterfaceLayoutOrientation,
    NSView,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSNumberFormatter, NSNumberFormatterStyle};

use crate::ui::{layout, ns};

pub const KEY_RETURN: u16 = 36;
pub const KEY_ENTER: u16 = 76;
pub const KEY_SPACE: u16 = 49;
pub const KEY_COMMA: u16 = 43;
pub const KEY_PERIOD: u16 = 47;
pub const KEY_GRAVE: u16 = 50;
pub const KEY_DELETE: u16 = 51;
pub const KEY_FORWARD_DELETE: u16 = 117;
pub const KEY_ESCAPE: u16 = 53;
pub const KEY_DIGITS: [u16; 9] = [18, 19, 20, 21, 23, 22, 26, 28, 25];
const VALUE_WIDTH: CGFloat = 56.0;
pub const SLIDER_WIDTH: CGFloat = 160.0;

pub fn view<T: AsRef<NSView>>(view: &Retained<T>) -> Retained<NSView> {
    let view: &NSView = (**view).as_ref();
    return view.retain();
}

pub fn control<T: AsRef<NSControl>>(control: &Retained<T>) -> Retained<NSControl> {
    let control: &NSControl = (**control).as_ref();
    return control.retain();
}

pub fn stack(
    mtm: MainThreadMarker,
    views: &[&NSView],
    orientation: NSUserInterfaceLayoutOrientation,
) -> Retained<NSStackView> {
    let stack = NSStackView::stackViewWithViews(&NSArray::from_slice(views), mtm);
    stack.setOrientation(orientation);
    stack.setAlignment(
        if orientation == NSUserInterfaceLayoutOrientation::Vertical {
            NSLayoutAttribute::Leading
        } else {
            NSLayoutAttribute::CenterY
        },
    );
    return stack;
}

pub fn label(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&ns(text), mtm);
    label.setAllowsExpansionToolTips(true);
    return label;
}

pub fn symbol(name: &str) -> Option<Retained<NSImage>> {
    return NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None);
}

pub fn glyph(name: &str, size: CGFloat, colors: &[&NSColor]) -> Option<Retained<NSImage>> {
    let sized = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, unsafe {
        NSFontWeightRegular
    });
    let painted =
        NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_slice(colors));
    return symbol(name)?
        .imageWithSymbolConfiguration(&sized.configurationByApplyingConfiguration(&painted));
}

pub fn filled(image: Retained<NSImage>, size: CGSize, radius: CGFloat) -> Retained<NSImage> {
    let draw = RcBlock::new(move |bounds: CGRect| -> Bool {
        let source = image.size();
        let scale = (bounds.size.width / source.width).max(bounds.size.height / source.height);
        let crop = CGSize::new(bounds.size.width / scale, bounds.size.height / scale);
        let from = CGRect::new(
            CGPoint::new(
                (source.width - crop.width) / 2.0,
                (source.height - crop.height) / 2.0,
            ),
            crop,
        );
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius).addClip();
        image.drawInRect_fromRect_operation_fraction(
            bounds,
            from,
            NSCompositingOperation::SourceOver,
            1.0,
        );
        return Bool::YES;
    });
    return NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw);
}

pub fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    target: Option<&AnyObject>,
) -> Retained<NSMenuItem> {
    let item = NSMenuItem::new(mtm);
    item.setTitle(&ns(title));
    unsafe {
        item.setTarget(target);
        item.setAction(action);
    }
    return item;
}

pub fn state(on: bool) -> NSControlStateValue {
    return if on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    };
}

pub fn is_on(button: &NSButton) -> bool {
    return button.state() == NSControlStateValueOn;
}

pub fn dragging(mtm: MainThreadMarker) -> bool {
    let event = NSApplication::sharedApplication(mtm).currentEvent();
    return event.is_some_and(|event| {
        matches!(
            event.r#type(),
            NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged
        )
    });
}

pub fn value_field(
    mtm: MainThreadMarker,
    prefix: &str,
    suffix: &str,
    digits: usize,
) -> Retained<NSTextField> {
    let formatter = NSNumberFormatter::new();
    formatter.setNumberStyle(NSNumberFormatterStyle::DecimalStyle);
    formatter.setUsesGroupingSeparator(false);
    formatter.setLenient(true);
    formatter.setMinimumFractionDigits(digits);
    formatter.setMaximumFractionDigits(digits);
    if !prefix.is_empty() {
        formatter.setPositivePrefix(Some(&ns(prefix)));
    }
    formatter.setPositiveSuffix(Some(&ns(suffix)));
    formatter.setNegativeSuffix(Some(&ns(suffix)));
    let field = NSTextField::textFieldWithString(&ns(""), mtm);
    field.setFormatter(Some(&formatter));
    field.setControlSize(NSControlSize::Small);
    let digits_font =
        NSFont::monospacedDigitSystemFontOfSize_weight(NSFont::smallSystemFontSize(), unsafe {
            NSFontWeightRegular
        });
    field.setFont(Some(&digits_font));
    field.setAlignment(NSTextAlignment::Right);
    layout::fixed_width(&field, VALUE_WIDTH);
    return field;
}
