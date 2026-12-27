use std::cell::Cell;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBezelStyle, NSButton, NSColor, NSControl, NSEvent, NSEventModifierFlags,
    NSForegroundColorAttributeName, NSResponder, NSView,
};
use objc2_foundation::{
    NSAttributedString, NSAttributedStringKey, NSDictionary, NSObject, NSObjectProtocol,
};
use proto::{HotkeyAction, HotkeyScope, ResponseBody};
use serde_json::Value;

use crate::app;
use crate::hotkey;
use crate::i18n::tr;
use crate::model::ItemId;
use crate::playlist::PlaylistId;
use crate::ui::controls::{self, SLIDER_WIDTH};
use crate::ui::{changed, dialogs, ns, settings};

#[derive(Clone, Copy)]
pub(crate) enum Bind {
    Action(HotkeyAction),
    Item(ItemId),
    Playlist(PlaylistId),
}

pub(crate) struct RecorderIvars {
    bind: Bind,
    scope: Cell<HotkeyScope>,
    recording: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RecorderIvars]
    pub(crate) struct Recorder;

    unsafe impl NSObjectProtocol for Recorder {}

    impl Recorder {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeKeyView))]
        fn can_become_key_view(&self) -> bool {
            false
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            self.begin();
            true
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            self.end();
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if let Some(window) = self.window() {
                window.makeFirstResponder(Some(self));
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.key(event);
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            if self.ivars().recording.get() {
                self.key(event);
                true
            } else {
                false
            }
        }
    }
);

impl Recorder {
    pub(crate) fn new(mtm: MainThreadMarker, bind: Bind) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RecorderIvars {
            bind,
            scope: Cell::new(HotkeyScope::Desktop),
            recording: Cell::new(false),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setBezelStyle(NSBezelStyle::Push);
        this.widthAnchor()
            .constraintGreaterThanOrEqualToConstant(SLIDER_WIDTH)
            .setActive(true);
        return this;
    }

    pub(crate) fn show(&self, combo: Option<&proto::KeyCombo>) {
        self.show_text(combo.map(hotkey::display).as_deref());
    }

    pub(crate) fn show_text(&self, text: Option<&str>) {
        if self.ivars().recording.get() {
            return;
        }
        self.setHighlighted(false);
        self.setTitle(&ns(&text.map_or_else(|| tr("None"), str::to_owned)));
    }

    pub(crate) fn set_scope(&self, scope: HotkeyScope) {
        self.ivars().scope.set(scope);
    }

    pub(crate) fn bind(&self) -> Bind {
        return self.ivars().bind;
    }

    fn warn(&self, message: &str) {
        let key: &NSAttributedStringKey = unsafe { NSForegroundColorAttributeName };
        let color = NSColor::systemRedColor();
        let attributes = NSDictionary::from_slices(&[key], &[&*color as &AnyObject]);
        let title = unsafe {
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                &ns(message),
                Some(&attributes),
            )
        };
        self.setAttributedTitle(&title);
    }

    fn begin(&self) {
        self.ivars().recording.set(true);
        self.setHighlighted(true);
        self.setTitle(&ns(&tr("Type Shortcut…")));
        recording(true);
    }

    fn end(&self) {
        self.ivars().recording.set(false);
        recording(false);
    }

    fn finish(&self) {
        if let Some(window) = self.window() {
            window.makeFirstResponder(None);
        }
    }

    fn key(&self, event: &NSEvent) {
        let bind = self.ivars().bind;
        let scope = self.ivars().scope.get();
        let code = event.keyCode();
        match code {
            controls::KEY_ESCAPE => return self.finish(),
            controls::KEY_DELETE | controls::KEY_FORWARD_DELETE => {
                let _ = rebind(bind, scope, None);
                return self.finish();
            }
            _ => {}
        }
        let Some(name) = hotkey::key_name(u32::from(code)) else {
            return self.warn(&tr("Unsupported Key"));
        };
        let flags = event.modifierFlags();
        let mut parts: Vec<&str> = [
            (NSEventModifierFlags::Control, "ctrl"),
            (NSEventModifierFlags::Option, "opt"),
            (NSEventModifierFlags::Shift, "shift"),
            (NSEventModifierFlags::Command, "cmd"),
        ]
        .into_iter()
        .filter(|(flag, _)| flags.contains(*flag))
        .map(|(_, part)| part)
        .collect();
        parts.push(name);
        match rebind(bind, scope, Some(parts.join("+"))) {
            Ok(()) => self.finish(),
            Err(message) => self.warn(&message),
        }
    }
}

fn rebind(bind: Bind, scope: HotkeyScope, combo: Option<String>) -> Result<(), String> {
    let response = match bind {
        Bind::Action(action) => app::with(|app| app.set_hotkey(action, combo)),
        Bind::Item(item) => app::with(|app| app.set_item_hotkey(item, combo.as_deref(), scope)),
        Bind::Playlist(playlist) => {
            app::with(|app| app.set_playlist_hotkey(playlist, combo.as_deref()))
        }
    }
    .ok_or_else(|| tr("LiveWall is busy"))?;
    return match response.body {
        ResponseBody::Ok { data } => {
            if !matches!(bind, Bind::Action(_)) {
                if let Some(moved) = data.get("moved").and_then(Value::as_str) {
                    let moved = moved.to_owned();
                    DispatchQueue::main().exec_async(move || dialogs::notice(&moved));
                }
                DispatchQueue::main().exec_async(changed);
            }
            Ok(())
        }
        ResponseBody::Err(body) => Err(body.message),
    };
}

pub(crate) fn rescope(item: ItemId, scope: HotkeyScope) {
    DispatchQueue::main().exec_async(move || {
        let combo = app::with(|app| {
            app.library()
                .item(item)
                .and_then(|entry| entry.hotkey.as_ref())
                .map(|bound| hotkey::format(&bound.combo))
        })
        .flatten();
        let Some(combo) = combo else {
            return;
        };
        if let Err(message) = rebind(Bind::Item(item), scope, Some(combo)) {
            dialogs::notice(&message);
        }
    });
}

pub(crate) fn unbind(item: ItemId) {
    DispatchQueue::main().exec_async(move || {
        if let Err(message) = rebind(Bind::Item(item), HotkeyScope::Desktop, None) {
            dialogs::notice(&message);
        }
    });
}

fn recording(on: bool) {
    DispatchQueue::main().exec_async(move || {
        app::with(|app| app.record_hotkey(on));
        if !on {
            settings::sync();
            changed();
        }
    });
}
