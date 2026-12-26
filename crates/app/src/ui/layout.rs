use objc2_app_kit::NSView;
use objc2_core_foundation::CGFloat;

pub fn pin_horizontal(view: &NSView, to: &NSView, inset: CGFloat) {
    view.leadingAnchor()
        .constraintEqualToAnchor_constant(&to.leadingAnchor(), inset)
        .setActive(true);
    view.trailingAnchor()
        .constraintEqualToAnchor_constant(&to.trailingAnchor(), -inset)
        .setActive(true);
}

pub fn pin(view: &NSView, to: &NSView, inset: CGFloat) {
    pin_horizontal(view, to, inset);
    view.topAnchor()
        .constraintEqualToAnchor_constant(&to.topAnchor(), inset)
        .setActive(true);
    view.bottomAnchor()
        .constraintEqualToAnchor_constant(&to.bottomAnchor(), -inset)
        .setActive(true);
}

pub fn fixed_width(view: &NSView, width: CGFloat) {
    view.widthAnchor()
        .constraintEqualToConstant(width)
        .setActive(true);
}

pub fn aspect_ratio(view: &NSView, ratio: CGFloat) {
    view.heightAnchor()
        .constraintEqualToAnchor_multiplier(&view.widthAnchor(), ratio)
        .setActive(true);
}

pub fn center(view: &NSView, to: &NSView) {
    view.centerXAnchor()
        .constraintEqualToAnchor(&to.centerXAnchor())
        .setActive(true);
    view.centerYAnchor()
        .constraintEqualToAnchor(&to.centerYAnchor())
        .setActive(true);
}
