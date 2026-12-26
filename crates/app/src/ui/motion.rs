use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSView, NSWorkspace};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::{NSNumber, NSValue};
use objc2_quartz_core::{
    CABasicAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction, CATransform3D, CATransition,
    NSValueCATransform3DAdditions, kCAFillModeForwards, kCAMediaTimingFunctionEaseOut,
};

use crate::ui::ns;

pub const DURATION: f64 = 0.12;
const FADE: &str = "fade";
const SLIDE: &str = "slide";
const APPEAR: &str = "appear";
const RAISE: &str = "raise";

thread_local! {
    static STILL: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Copy)]
pub struct Seen {
    pub frame: CGRect,
    pub opacity: f32,
}

pub fn instantly(change: impl FnOnce()) {
    let before = STILL.replace(true);
    change();
    STILL.set(before);
}

pub fn live(view: &NSView) -> bool {
    return !STILL.get() && !reduced() && view.window().is_some_and(|window| window.isVisible());
}

fn reduced() -> bool {
    return NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
}

pub fn timing() -> Retained<CAMediaTimingFunction> {
    return CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseOut });
}

pub fn crossfade(view: &NSView) {
    let Some(layer) = view.layer() else {
        return;
    };
    layer.removeAnimationForKey(&ns(FADE));
    if !live(view) {
        return;
    }
    let fade = CATransition::new();
    fade.setDuration(DURATION);
    fade.setTimingFunction(Some(&timing()));
    layer.addAnimation_forKey(&fade, Some(&ns(FADE)));
}

pub fn from(layer: &CALayer, path: &str, key: &str, value: &AnyObject) {
    let animation = CABasicAnimation::animationWithKeyPath(Some(&ns(path)));
    unsafe { animation.setFromValue(Some(value)) };
    animation.setDuration(DURATION);
    animation.setTimingFunction(Some(&timing()));
    layer.addAnimation_forKey(&animation, Some(&ns(key)));
}

pub fn seen(layer: &CALayer) -> Seen {
    let shown = unsafe { layer.presentationLayer() };
    let layer = shown.as_deref().unwrap_or(layer);
    return Seen {
        frame: layer.frame(),
        opacity: layer.opacity(),
    };
}

pub fn settle(layer: &CALayer) {
    layer.removeAnimationForKey(&ns(SLIDE));
    layer.removeAnimationForKey(&ns(APPEAR));
    layer.removeAnimationForKey(&ns(RAISE));
}

pub fn opacity(layer: &CALayer, value: f32) {
    from(layer, "opacity", APPEAR, &NSNumber::new_f32(value));
}

pub fn slide(layer: &CALayer, old: CGRect) {
    let new = layer.frame();
    if old == new || new.size.width <= 0.0 {
        return;
    }
    let scale = old.size.width / new.size.width;
    let position = layer.position();
    let shift = CGPoint::new(
        old.origin.x - position.x + scale * (position.x - new.origin.x),
        old.origin.y - position.y + scale * (position.y - new.origin.y),
    );
    let transform = CATransform3D::new_translation(shift.x, shift.y, 0.0);
    let transform = transform.scale(scale, scale, 1.0);
    let value = unsafe { NSValue::valueWithCATransform3D(transform) };
    from(layer, "transform", SLIDE, &value);
    from(layer, "zPosition", RAISE, &NSNumber::new_f64(1.0));
}

pub fn vanish(layer: &CALayer, opacity: f32) {
    let animation = CABasicAnimation::animationWithKeyPath(Some(&ns("opacity")));
    unsafe {
        animation.setFromValue(Some(&NSNumber::new_f32(opacity)));
        animation.setToValue(Some(&NSNumber::new_f32(0.0)));
        animation.setFillMode(kCAFillModeForwards);
    }
    animation.setRemovedOnCompletion(false);
    animation.setDuration(DURATION);
    animation.setTimingFunction(Some(&timing()));
    layer.addAnimation_forKey(&animation, Some(&ns(APPEAR)));
}
