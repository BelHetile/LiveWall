use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSBezierPath, NSButton, NSCompositingOperation, NSControl, NSControlStateValue,
    NSControlStateValueOff, NSControlStateValueOn, NSImage, NSLayoutAttribute, NSMenuItem,
    NSStackView, NSTextField, NSUserInterfaceLayoutOrientation, NSView,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::NSArray;

use crate::ui::ns;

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
