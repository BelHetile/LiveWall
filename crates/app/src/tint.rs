use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAutoresizingMaskOptions, NSColor, NSView, NSViewLayerContentsRedrawPolicy,
};
use objc2_core_foundation::CGPoint;

use crate::ui::palette::is_dark;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Tint {
    #[default]
    Original,
    MacosAccent,
    Theme {
        light: [f64; 3],
        dark: [f64; 3],
    },
}

impl Tint {
    // Deliberately translucent: detail and motion remain visible without decoding or filtering frames.
    fn color(self, dark_appearance: bool) -> Option<Retained<NSColor>> {
        let opacity = if dark_appearance { 0.18 } else { 0.12 };
        match self {
            Self::Original => None,
            Self::MacosAccent => Some(NSColor::controlAccentColor().colorWithAlphaComponent(opacity)),
            Self::Theme { light, dark } => {
                let [r, g, b] = if dark_appearance { dark } else { light };
                Some(NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, opacity))
            }
        }
    }
}

define_class!(
    // Only a solid composited layer, with no display link/timer and no backing bitmap.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Tint>]
    pub(crate) struct TintView;

    impl TintView {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> Option<Retained<NSView>> {
            None
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            let () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            let Some(layer) = self.layer() else { return };
            let appearance = self.effectiveAppearance();
            let style = self.ivars().get();
            let dark = is_dark(&appearance);
            appearance.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
                let color = style.color(dark).map(|color| color.CGColor());
                layer.setBackgroundColor(color.as_deref());
            }));
        }
    }
);

impl TintView {
    pub(crate) fn attach(mtm: MainThreadMarker, parent: &NSView) -> Retained<Self> {
        let view = Self::alloc(mtm).set_ivars(Cell::new(Tint::Original));
        let view: Retained<Self> = unsafe { msg_send![super(view), initWithFrame: parent.bounds()] };
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::OnSetNeedsDisplay);
        view.setHidden(true);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        parent.addSubview(&view);
        view
    }

    pub(crate) fn set_style(&self, style: Tint) {
        if self.ivars().replace(style) != style {
            self.setHidden(style == Tint::Original);
            self.setNeedsDisplay(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_is_clear_and_theme_tints_are_translucent_in_both_appearances() {
        let light = [0.2, 0.3, 0.4];
        let dark = [0.6, 0.7, 0.8];
        for (is_dark, rgb) in [(false, light), (true, dark)] {
            assert!(Tint::Original.color(is_dark).is_none());
            let color = (Tint::Theme { light, dark }).color(is_dark).expect("enabled tint");
            let actual = [color.redComponent(), color.greenComponent(), color.blueComponent()];
            for (lhs, rhs) in actual.into_iter().zip(rgb) {
                assert!((lhs - rhs).abs() < 1e-5);
            }
            assert!(color.alphaComponent() > 0.0 && color.alphaComponent() < 0.25);
        }
    }
}
