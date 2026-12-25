use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSLayoutAttribute, NSLineBreakMode, NSTextAlignment, NSTextField, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_quartz_core::{CALayer, kCAFilterNearest, kCAGravityResize};
use workshop::depot::Code;

use crate::engine::layer::{set_image, without_actions};
use crate::media::orient;
use crate::ui::widgets::{self, Weight};

const SIDE: CGFloat = 240.0;
const WIDTH: CGFloat = 380.0;
const RADIUS: CGFloat = 12.0;

// Shown while the downloader waits for the Steam app on the phone to scan its code.
pub struct SignIn {
    window: Retained<NSWindow>,
    parent: Retained<NSWindow>,
    picture: Retained<CALayer>,
    code: Code,
}

fn wrapped(mtm: MainThreadMarker, text: &str, size: CGFloat, color: &NSColor) -> Retained<NSTextField> {
    let label = widgets::label(mtm, text, size, &Weight::Regular, color);
    label.setMaximumNumberOfLines(0);
    label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    label.setPreferredMaxLayoutWidth(WIDTH - 48.0);
    label.setAlignment(NSTextAlignment::Center);
    return label;
}

fn pixels(code: &Code) -> Vec<u8> {
    let module = |row: usize, column: usize| if code.dark(column, row) { [0, 0, 0, 255] } else { [255; 4] };
    return (0..code.size).flat_map(|row| (0..code.size).flat_map(move |column| module(row, column))).collect();
}

impl SignIn {
    pub fn open(mtm: MainThreadMarker, parent: &NSWindow, code: &Code, target: &AnyObject) -> Self {
        let board = NSView::new(mtm);
        board.setWantsLayer(true);
        board.widthAnchor().constraintEqualToConstant(SIDE).setActive(true);
        board.heightAnchor().constraintEqualToConstant(SIDE).setActive(true);
        let picture = CALayer::new();
        picture.setContentsGravity(unsafe { kCAGravityResize });
        picture.setMagnificationFilter(unsafe { kCAFilterNearest });
        picture.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIDE, SIDE)));
        if let Some(layer) = board.layer() {
            layer.setCornerRadius(RADIUS);
            layer.setMasksToBounds(true);
            layer.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::whiteColor())));
            layer.addSublayer(&picture);
        }
        let title = widgets::label(mtm, "Sign In to Steam", 17.0, &Weight::Semibold, &NSColor::labelColor());
        let steps = wrapped(
            mtm,
            "On your phone, open the Steam app, tap the shield (Steam Guard) and scan this code.",
            13.0,
            &NSColor::labelColor(),
        );
        let hint = wrapped(
            mtm,
            "LiveWall never sees your password. The sign-in stays on this Mac, so you do this once.",
            11.0,
            &NSColor::secondaryLabelColor(),
        );
        let cancel = widgets::button(mtm, "Cancel", None, sel!(cancelSignIn:), target);
        cancel.setKeyEquivalent(&widgets::raw("\u{1b}"));
        let body = widgets::stack(mtm, &[&title, &steps, &board, &hint, &cancel], true, 14.0);
        body.setAlignment(NSLayoutAttribute::CenterX);
        body.setEdgeInsets(widgets::insets(24.0, 24.0, 20.0, 24.0));
        body.widthAnchor().constraintEqualToConstant(WIDTH).setActive(true);
        let size = body.fittingSize();
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                CGRect::new(CGPoint::ZERO, size),
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setPreventsApplicationTerminationWhenModal(false);
        window.setContentView(Some(&body));
        window.setContentSize(size);
        let mut this =
            Self { window, parent: Retained::from(parent), picture, code: Code { size: 0, rows: Vec::new() } };
        this.show(code);
        this.parent.beginSheet_completionHandler(&this.window, None);
        return this;
    }

    pub fn show(&mut self, code: &Code) {
        if self.code == *code {
            return;
        }
        let side = u32::try_from(code.size).unwrap_or(0);
        if let Some(image) = orient::image_from_pixels(side, side, &pixels(code)) {
            without_actions(|| set_image(&self.picture, &image));
        }
        self.code = code.clone();
    }

    pub fn is_open(&self) -> bool {
        return self.parent.sheets().to_vec().contains(&self.window);
    }

    pub fn close(&self) {
        self.parent.endSheet(&self.window);
        self.window.orderOut(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_becomes_black_and_white_pixels() {
        let code = Code { size: 2, rows: vec!["10".into(), "01".into()] };
        let dark = [0, 0, 0, 255];
        assert_eq!(pixels(&code), [dark, [255; 4], [255; 4], dark].concat());
    }
}
