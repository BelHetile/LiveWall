use std::cell::RefCell;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSButton, NSColor, NSFont, NSImage, NSImageScaling,
    NSImageView, NSLayoutAttribute, NSModalResponse, NSSecureTextField, NSSegmentSwitchTracking,
    NSSegmentedControl, NSStackView, NSTextField, NSUserInterfaceLayoutOrientation, NSView,
    NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol};
use qrcode::QrCode;

use crate::i18n::tr;
use crate::ui::layout;
use crate::ui::ns;
use crate::ui::workshop::details::wrap_label;
use crate::ui::workshop::state::{SignIn, SignInMethod, SignInStep};
use crate::ui::workshop::target;

const WIDTH: f64 = 440.0;
const INSET: f64 = 22.0;
const CONTENT: f64 = WIDTH - 2.0 * INSET;
const QR_SIZE: f64 = 190.0;
const GAP: f64 = 10.0;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct SheetCloser;

    unsafe impl NSObjectProtocol for SheetCloser {}

    unsafe impl NSWindowDelegate for SheetCloser {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            dispatch2::DispatchQueue::main().exec_async(crate::ui::workshop::signin_dismissed);
        }
    }
);

pub struct SignInSheet {
    pub window: Retained<NSWindow>,
    parent: Retained<NSWindow>,
    method: Retained<NSSegmentedControl>,
    qr_panel: Retained<NSStackView>,
    qr_view: Retained<NSImageView>,
    qr_hint: Retained<NSTextField>,
    password_panel: Retained<NSStackView>,
    account: Retained<NSTextField>,
    password: Retained<NSSecureTextField>,
    password_error: Retained<NSTextField>,
    password_submit: Retained<NSButton>,
    guard_panel: Retained<NSStackView>,
    guard_hint: Retained<NSTextField>,
    guard_code: Retained<NSTextField>,
    guard_error: Retained<NSTextField>,
    guard_submit: Retained<NSButton>,
    shown_url: RefCell<Option<String>>,
    _delegate: Retained<SheetCloser>,
}

fn field(mtm: MainThreadMarker, placeholder: &str) -> Retained<NSTextField> {
    let frame = CGRect::new(CGPoint::ZERO, CGSize::new(CONTENT, 24.0));
    let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), frame);
    field.setPlaceholderString(Some(&ns(placeholder)));
    field.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    field.setTranslatesAutoresizingMaskIntoConstraints(false);
    field
        .widthAnchor()
        .constraintEqualToConstant(CONTENT)
        .setActive(true);
    field
        .heightAnchor()
        .constraintEqualToConstant(24.0)
        .setActive(true);
    return field;
}

#[allow(clippy::cast_precision_loss)]
fn qr_image(url: &str) -> Option<Retained<NSImage>> {
    let code = QrCode::new(url.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2usize;
    let modules = width + quiet * 2;
    let draw = RcBlock::new(move |bounds: CGRect| -> Bool {
        NSColor::whiteColor().setFill();
        NSBezierPath::fillRect(bounds);
        NSColor::blackColor().setFill();
        let cell = bounds.size.width / modules as f64;
        for (index, color) in colors.iter().enumerate() {
            if *color == qrcode::Color::Dark {
                let x = (index % width) + quiet;
                let y = (index / width) + quiet;
                let rect = CGRect::new(
                    CGPoint::new(
                        bounds.origin.x + x as f64 * cell,
                        bounds.origin.y + (modules - 1 - y) as f64 * cell,
                    ),
                    CGSize::new(cell + 0.3, cell + 0.3),
                );
                NSBezierPath::fillRect(rect);
            }
        }
        return Bool::YES;
    });
    return Some(NSImage::imageWithSize_flipped_drawingHandler(
        CGSize::new(QR_SIZE, QR_SIZE),
        false,
        &draw,
    ));
}

fn vertical(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let stack = NSStackView::new(mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    stack.setAlignment(NSLayoutAttribute::Leading);
    stack.setSpacing(spacing);
    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    return stack;
}

fn hint(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    return wrap_label(
        mtm,
        text,
        &NSFont::systemFontOfSize(12.0),
        &NSColor::secondaryLabelColor(),
        CONTENT,
    );
}

impl SignInSheet {
    pub fn new(mtm: MainThreadMarker, parent: &NSWindow) -> Self {
        let owner = target(mtm);
        let root = NSView::new(mtm);
        let stack = vertical(mtm, GAP);
        let title = NSTextField::labelWithString(&ns(&tr("Sign in to Steam")), mtm);
        title.setFont(Some(&NSFont::boldSystemFontOfSize(16.0)));
        stack.addArrangedSubview(&title);
        stack.addArrangedSubview(&hint(
            mtm,
            &tr("Scan the QR code with the Steam mobile app, or enter your account name and password."),
        ));
        let method = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_slice(&[&*ns(&tr("QR Code")), &*ns(&tr("Password"))]),
                NSSegmentSwitchTracking::SelectOne,
                Some(&owner),
                Some(objc2::sel!(signInMethod:)),
                mtm,
            )
        };
        method.setSelectedSegment(0);
        stack.addArrangedSubview(&method);

        let qr_panel = vertical(mtm, 8.0);
        qr_panel.setAlignment(NSLayoutAttribute::CenterX);
        qr_panel
            .widthAnchor()
            .constraintEqualToConstant(CONTENT)
            .setActive(true);
        let qr_view = NSImageView::new(mtm);
        qr_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        qr_view.setTranslatesAutoresizingMaskIntoConstraints(false);
        qr_view
            .widthAnchor()
            .constraintEqualToConstant(QR_SIZE)
            .setActive(true);
        qr_view
            .heightAnchor()
            .constraintEqualToConstant(QR_SIZE)
            .setActive(true);
        qr_panel.addArrangedSubview(&qr_view);
        let qr_hint = hint(mtm, &tr("Open the Steam mobile app and scan this code."));
        qr_hint.setAlignment(objc2_app_kit::NSTextAlignment::Center);
        qr_panel.addArrangedSubview(&qr_hint);
        let qr_again = crate::ui::workshop::button(
            &ns(&tr("New QR Code")),
            Some(&owner),
            Some(objc2::sel!(signInQrAgain:)),
            mtm,
        );
        qr_again.setControlSize(objc2_app_kit::NSControlSize::Small);
        qr_panel.addArrangedSubview(&qr_again);
        stack.addArrangedSubview(&qr_panel);

        let password_panel = vertical(mtm, 6.0);
        password_panel.addArrangedSubview(&hint(mtm, &tr("Account name")));
        let account = field(mtm, &tr("Steam account name"));
        unsafe {
            account.setTarget(Some(&owner));
            account.setAction(Some(objc2::sel!(signInSubmitPassword:)));
        }
        password_panel.addArrangedSubview(&account);
        password_panel.addArrangedSubview(&hint(mtm, &tr("Password")));
        let password = NSSecureTextField::initWithFrame(
            NSSecureTextField::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(CONTENT, 24.0)),
        );
        password.setPlaceholderString(Some(&ns(&tr("Password"))));
        password.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        password.setTranslatesAutoresizingMaskIntoConstraints(false);
        password
            .widthAnchor()
            .constraintEqualToConstant(CONTENT)
            .setActive(true);
        password
            .heightAnchor()
            .constraintEqualToConstant(24.0)
            .setActive(true);
        unsafe {
            password.setTarget(Some(&owner));
            password.setAction(Some(objc2::sel!(signInSubmitPassword:)));
        }
        password_panel.addArrangedSubview(&password);
        let password_error = hint(mtm, "");
        password_error.setTextColor(Some(&NSColor::systemRedColor()));
        password_error.setHidden(true);
        password_panel.addArrangedSubview(&password_error);
        let password_submit = crate::ui::workshop::button(
            &ns(&tr("Sign In")),
            Some(&owner),
            Some(objc2::sel!(signInSubmitPassword:)),
            mtm,
        );
        stack.addArrangedSubview(&password_panel);

        let guard_panel = vertical(mtm, 6.0);
        let guard_hint = hint(
            mtm,
            &tr("Enter the Steam Guard code from your email or mobile authenticator."),
        );
        guard_panel.addArrangedSubview(&guard_hint);
        let guard_code = field(mtm, &tr("Steam Guard code"));
        unsafe {
            guard_code.setTarget(Some(&owner));
            guard_code.setAction(Some(objc2::sel!(signInSubmitGuard:)));
        }
        guard_panel.addArrangedSubview(&guard_code);
        let guard_error = hint(mtm, "");
        guard_error.setTextColor(Some(&NSColor::systemRedColor()));
        guard_error.setHidden(true);
        guard_panel.addArrangedSubview(&guard_error);
        let guard_submit = crate::ui::workshop::button(
            &ns(&tr("Continue")),
            Some(&owner),
            Some(objc2::sel!(signInSubmitGuard:)),
            mtm,
        );
        stack.addArrangedSubview(&guard_panel);
        password_panel.setHidden(true);
        guard_panel.setHidden(true);

        let cancel = crate::ui::workshop::button(
            &ns(&tr("Cancel")),
            Some(&owner),
            Some(objc2::sel!(signInClose:)),
            mtm,
        );
        let footer = NSStackView::new(mtm);
        footer.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        footer.setAlignment(NSLayoutAttribute::CenterY);
        footer.setTranslatesAutoresizingMaskIntoConstraints(false);
        footer
            .widthAnchor()
            .constraintEqualToConstant(CONTENT)
            .setActive(true);
        let spacer = NSView::new(mtm);
        spacer.setContentHuggingPriority_forOrientation(
            1.0,
            objc2_app_kit::NSLayoutConstraintOrientation::Horizontal,
        );
        footer.addArrangedSubview(&spacer);
        footer.addArrangedSubview(&cancel);
        for submit in [&password_submit, &guard_submit] {
            submit.setKeyEquivalent(&ns("\r"));
            submit.setHidden(true);
            footer.addArrangedSubview(submit);
        }
        cancel.setKeyEquivalent(&ns("\u{1b}"));
        stack.addArrangedSubview(&footer);
        stack.setCustomSpacing_afterView(14.0, &footer);

        root.addSubview(&stack);
        layout::pin(&stack, &root, INSET);
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                CGRect::new(CGPoint::ZERO, CGSize::new(WIDTH, 480.0)),
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&ns(&tr("Sign in to Steam")));
        window.setContentView(Some(&root));
        let closer: Retained<SheetCloser> = unsafe { msg_send![SheetCloser::alloc(mtm), init] };
        window.setDelegate(Some(ProtocolObject::from_ref(&*closer)));
        let height = (stack.fittingSize().height + 2.0 * INSET).max(120.0).ceil();
        window.setContentSize(CGSize::new(WIDTH, height));
        return Self {
            window,
            parent: parent.retain(),
            method,
            qr_panel,
            qr_view,
            qr_hint,
            password_panel,
            account,
            password,
            password_error,
            password_submit,
            guard_panel,
            guard_hint,
            guard_code,
            guard_error,
            guard_submit,
            shown_url: RefCell::new(None),
            _delegate: closer,
        };
    }

    pub fn present(&self, parent: &NSWindow) {
        let none: Option<&block2::DynBlock<dyn Fn(NSModalResponse)>> = None;
        parent.beginSheet_completionHandler(&self.window, none);
    }

    pub fn close(&self) {
        if self
            .parent
            .attachedSheet()
            .is_some_and(|sheet| std::ptr::eq(&raw const *sheet, &raw const *self.window))
        {
            self.parent.endSheet(&self.window);
        }
        self.window.orderOut(None);
    }

    pub fn credentials(&self) -> (String, String) {
        return (
            self.account.stringValue().to_string(),
            self.password.stringValue().to_string(),
        );
    }

    pub fn guard_code(&self) -> String {
        return self.guard_code.stringValue().to_string();
    }

    pub fn clear_password(&self) {
        self.password.setStringValue(&ns(""));
    }

    pub fn clear_guard(&self) {
        self.guard_code.setStringValue(&ns(""));
    }

    pub fn sync(&self, signin: &SignIn) {
        let method_index = match signin.method {
            SignInMethod::Qr => 0,
            SignInMethod::Password => 1,
        };
        self.method.setSelectedSegment(method_index);
        let (show_qr, show_password, show_guard) = match &signin.step {
            SignInStep::Qr { .. } => (true, false, false),
            SignInStep::Password { .. } => (false, true, false),
            SignInStep::Guard { .. } => (false, false, true),
        };
        self.method.setHidden(show_guard);
        self.qr_panel.setHidden(!show_qr);
        self.password_panel.setHidden(!show_password);
        self.guard_panel.setHidden(!show_guard);
        self.password_submit.setHidden(!show_password);
        self.guard_submit.setHidden(!show_guard);
        match &signin.step {
            SignInStep::Qr { url, scanned } => {
                let current = url.clone();
                let changed = *self.shown_url.borrow() != current;
                if changed {
                    self.shown_url.replace(current.clone());
                    match current.as_deref().and_then(qr_image) {
                        Some(image) => self.qr_view.setImage(Some(&image)),
                        None => self.qr_view.setImage(None),
                    }
                }
                let hint_text = if let Some(failure) = &signin.failure {
                    failure.text()
                } else if *scanned {
                    tr("Scanned — confirm the sign in on your phone.")
                } else {
                    tr("Open the Steam mobile app and scan this code.")
                };
                self.qr_hint.setStringValue(&ns(&hint_text));
            }
            SignInStep::Password { error, busy } => {
                self.password_error
                    .setStringValue(&ns(error.as_deref().unwrap_or("")));
                self.password_error.setHidden(error.is_none());
                self.password_submit.setEnabled(!busy);
                self.account.setEnabled(!busy);
                self.password.setEnabled(!busy);
            }
            SignInStep::Guard {
                accepts_code,
                accepts_confirmation,
                error,
                busy,
                ..
            } => {
                let text = if !*accepts_code && *accepts_confirmation {
                    tr("Confirm the sign in in the Steam mobile app.")
                } else if *accepts_confirmation {
                    tr(
                        "Approve the sign in in the Steam mobile app, or enter the Steam Guard code.",
                    )
                } else {
                    tr("Enter the Steam Guard code from your email or mobile authenticator.")
                };
                self.guard_hint.setStringValue(&ns(&text));
                self.guard_code.setHidden(!*accepts_code);
                self.guard_submit.setHidden(!*accepts_code);
                self.guard_code.setEnabled(!busy);
                self.guard_submit.setEnabled(!busy);
                self.guard_error
                    .setStringValue(&ns(error.as_deref().unwrap_or("")));
                self.guard_error.setHidden(error.is_none());
            }
        }
        if let Some(root) = self.window.contentView()
            && let Some(stack) = root.subviews().firstObject()
        {
            let height = (stack.fittingSize().height + 2.0 * INSET).max(120.0).ceil();
            self.window.setContentSize(CGSize::new(WIDTH, height));
        }
    }
}
