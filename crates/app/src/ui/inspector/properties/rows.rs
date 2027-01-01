use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, sel};
use objc2_app_kit::{
    NSButton, NSCellImagePosition, NSColor, NSControl, NSControlSize, NSFont, NSImage,
    NSImageScaling, NSLayoutConstraintOrientation, NSLinkAttributeName, NSSlider, NSStackView,
    NSTextAlignment, NSTextField, NSUserInterfaceLayoutOrientation,
};
use objc2_core_foundation::CGFloat;
use objc2_foundation::{NSMutableAttributedString, NSRange};
use proto::PropertyReport;

use crate::i18n::tr;
use crate::ui::{controls, ns};

use super::super::font;

pub(super) fn wire(control: &NSControl, target: &AnyObject, action: objc2::runtime::Sel) {
    unsafe {
        control.setTarget(Some(target));
        control.setAction(Some(action));
    }
}

pub(super) fn tag_of(index: usize) -> isize {
    return isize::try_from(index).unwrap_or(isize::MAX);
}

pub(super) fn group_button(
    mtm: MainThreadMarker,
    title: &str,
    index: usize,
    target: &AnyObject,
) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &ns(title),
            Some(target),
            Some(sel!(propertyGroup:)),
            mtm,
        )
    };
    button.setBordered(false);
    button.setAlignment(NSTextAlignment::Left);
    button.setControlSize(NSControlSize::Small);
    button.setFont(Some(&NSFont::boldSystemFontOfSize(
        NSFont::smallSystemFontSize(),
    )));
    button.setTag(tag_of(index));
    if let Some(image) = controls::symbol("chevron.right") {
        button.setImage(Some(&image));
        button.setImagePosition(NSCellImagePosition::ImageLeading);
        button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    }
    button.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    return button;
}

pub(super) fn reset_button(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSButton> {
    let button = match controls::symbol("arrow.counterclockwise") {
        Some(image) => unsafe {
            NSButton::buttonWithImage_target_action(
                &image,
                Some(target),
                Some(sel!(propertyReset:)),
                mtm,
            )
        },
        None => unsafe {
            NSButton::buttonWithTitle_target_action(
                &ns("↺"),
                Some(target),
                Some(sel!(propertyReset:)),
                mtm,
            )
        },
    };
    button.setBordered(false);
    button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    button.setToolTip(Some(&ns(&tr("Reset"))));
    return button;
}

pub(super) fn wrapping(mtm: MainThreadMarker, text: &str, width: CGFloat) -> Retained<NSTextField> {
    let field = NSTextField::wrappingLabelWithString(&ns(text), mtm);
    field.setFont(Some(&font(NSFont::smallSystemFontSize())));
    field.setSelectable(true);
    field.setPreferredMaxLayoutWidth(width);
    return field;
}

pub(super) fn link_text(field: &NSTextField, report: &PropertyReport, color: &NSColor) {
    field.setTextColor(Some(color));
    field.setToolTip(report.help.as_deref().map(ns).as_deref());
    if report.links.is_empty() {
        return;
    }
    let text = NSMutableAttributedString::initWithAttributedString(
        NSMutableAttributedString::alloc(),
        &field.attributedStringValue(),
    );
    let mut from = 0;
    for link in &report.links {
        let Some(at) = report.title[from..].find(&link.text) else {
            continue;
        };
        let start = from + at;
        from = start + link.text.len();
        let range = NSRange::new(
            report.title[..start].encode_utf16().count(),
            link.text.encode_utf16().count(),
        );
        unsafe { text.addAttribute_value_range(NSLinkAttributeName, &ns(&link.url), range) };
    }
    field.setAllowsEditingTextAttributes(true);
    field.setAttributedStringValue(&text);
}

pub(super) fn slider_row(
    mtm: MainThreadMarker,
    target: &AnyObject,
    tag: isize,
    value: f64,
    min: f64,
    max: f64,
    precision: u32,
) -> (
    Retained<NSStackView>,
    Retained<NSSlider>,
    Retained<NSTextField>,
) {
    let slider = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(
            value,
            min,
            max,
            Some(target),
            Some(sel!(propertySlide:)),
            mtm,
        )
    };
    slider.setControlSize(NSControlSize::Small);
    slider.setContinuous(true);
    slider.setTag(tag);
    slider.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    let field = controls::value_field(mtm, "", "", precision.min(6) as usize);
    field.setTag(tag);
    wire(&field, target, sel!(propertyTyped:));
    let stack = controls::stack(
        mtm,
        &[&slider, &field],
        NSUserInterfaceLayoutOrientation::Horizontal,
    );
    stack.setSpacing(6.0);
    return (stack, slider, field);
}

pub(super) fn image_button(mtm: MainThreadMarker, file: &Path) -> Option<Retained<NSButton>> {
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &ns(&file.to_string_lossy()))?;
    let button = unsafe { NSButton::buttonWithImage_target_action(&image, None, None, mtm) };
    button.setBordered(false);
    button.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    button
        .setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    button
        .heightAnchor()
        .constraintLessThanOrEqualToConstant(120.0)
        .setActive(true);
    button
        .widthAnchor()
        .constraintLessThanOrEqualToConstant(250.0)
        .setActive(true);
    return Some(button);
}
