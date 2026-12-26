use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSLineBreakMode, NSTabViewController, NSTabViewControllerTabStyle,
    NSTabViewItem, NSTextField, NSView, NSViewController, NSWindow, NSWindowStyleMask,
    NSWindowToolbarStyle,
};
use objc2_core_foundation::{CGFloat, CGSize};

use proto::HotkeyAction;

use super::form::{Builder, Form, row, titles};
use super::{
    APPEARANCE, CHECKBOX_INDENT, COVERED, DURATION, EVERY, FRAME_RATE, FRAME_RATES, FULLSCREEN,
    HIDE_DESKTOP, HOT, IDLE_AFTER, IDLE_MINUTES, INTERVALS, LOCK_IDLE, LOCK_LINKED, LOCK_SCREEN,
    LOGIN, MODES, NOTE_WIDTH, OPEN_LIBRARY, OPTIMIZE, PAUSE, Panel, RELEASE, RELEASES, ROTATE,
    SHUFFLE, SOUND, STYLE, STYLES, TRANSITION, VOLUME, target,
};
use crate::app;
use crate::hotkey;
use crate::i18n::tr;
use crate::ui::controls::{self, control, view};
use crate::ui::recorder::{Bind, Recorder};
use crate::ui::{ns, windows};

fn general(build: &mut Builder, location: &str) -> Retained<NSTabViewItem> {
    let mtm = build.mtm;
    let mut form = Form::new(mtm);
    let modes: Vec<String> = MODES.iter().map(|(_, _, title)| tr(title)).collect();
    form.section(&tr("Appearance"), &build.choice(&modes, APPEARANCE));
    form.section(&tr("Startup"), &build.check(&tr("Open at Login"), LOGIN));
    form.row(&build.check(&tr("Open Library at Launch"), OPEN_LIBRARY));
    form.note(&tr("Not when LiveWall starts at login"), CHECKBOX_INDENT);
    form.section(
        &tr("Pause Playback"),
        &build.check(&tr("Pause Automatically"), PAUSE),
    );
    let fullscreen = build.check(&tr("When an App Is Full Screen"), FULLSCREEN);
    let covered = build.check(&tr("When the Desktop Is Covered"), COVERED);
    let hot = build.check(&tr("When the Mac Gets Hot"), HOT);
    form.indented(&fullscreen);
    form.indented(&covered);
    form.note(
        &tr("Uses more battery to keep track of windows"),
        CHECKBOX_INDENT * 2.0,
    );
    form.indented(&hot);
    build.group(
        PAUSE,
        vec![control(&fullscreen), control(&covered), control(&hot)],
    );
    form.line(
        &tr("Free Memory When Paused"),
        &build.choice(&titles(&RELEASES), RELEASE),
    );
    form.note(&tr("Swaps a paused video for a still frame"), 0.0);
    let place = NSTextField::labelWithString(&ns(location), mtm);
    place.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    place.setAllowsExpansionToolTips(true);
    place
        .widthAnchor()
        .constraintLessThanOrEqualToConstant(NOTE_WIDTH - 80.0)
        .setActive(true);
    let change =
        unsafe { NSButton::buttonWithTitle_target_action(&ns(&tr("Change…")), None, None, mtm) };
    change.setEnabled(false);
    form.section(&tr("Location"), &row(mtm, &[&place, &change]));
    let copy = unsafe {
        NSButton::checkboxWithTitle_target_action(
            &ns(&tr("Copy Added Files into Library")),
            None,
            None,
            mtm,
        )
    };
    copy.setState(controls::state(true));
    copy.setEnabled(false);
    form.line(&tr("Library"), &copy);
    form.row(&build.check(&tr("Optimize on Import"), OPTIMIZE));
    form.note(
        &tr("Convert videos that need it for smooth playback"),
        CHECKBOX_INDENT,
    );
    let rates: Vec<String> = FRAME_RATES
        .iter()
        .map(|rate| format!("{rate} fps"))
        .collect();
    form.line(&tr("Frame Rate Limit"), &build.choice(&rates, FRAME_RATE));
    return form.page(&tr("General"), "gearshape");
}

fn playback(build: &mut Builder) -> Retained<NSTabViewItem> {
    let mut form = Form::new(build.mtm);
    form.section(
        &tr("Sound"),
        &build.check(&tr("Play Wallpaper Sound"), SOUND),
    );
    let (volume, _) = build.knob(0.0, 100.0, "%", VOLUME);
    form.line(&tr("Default Volume"), &volume);
    form.section(
        &tr("Transitions"),
        &build.check(&tr("Animate Wallpaper Changes"), TRANSITION),
    );
    let style = build.choice(&titles(&STYLES), STYLE);
    form.line(&tr("Style"), &style);
    let (length, mut controls) =
        build.knob(200.0, 3000.0, &format!("\u{a0}{}", tr("ms")), DURATION);
    form.line(&tr("Duration"), &length);
    controls.push(control(&style));
    build.group(TRANSITION, controls);
    form.section(
        &tr("Rotation"),
        &build.check(&tr("Change Wallpaper"), ROTATE),
    );
    form.note(&tr("Cycles through the current folder"), CHECKBOX_INDENT);
    let every = build.choice(&titles(&INTERVALS), EVERY);
    form.line(&tr("Every"), &every);
    let shuffle = build.check(&tr("Shuffle"), SHUFFLE);
    form.row(&shuffle);
    build.group(ROTATE, vec![control(&every), control(&shuffle)]);
    form.section(
        &tr("Lock Screen"),
        &build.check(&tr("Link Wallpaper and Lock Screen"), LOCK_LINKED),
    );
    form.note(
        &tr("Double-clicking a wallpaper sets both"),
        CHECKBOX_INDENT,
    );
    return form.page(&tr("Playback"), "play.rectangle");
}

fn shortcuts(build: &mut Builder) -> Retained<NSTabViewItem> {
    let mtm = build.mtm;
    let mut form = Form::new(mtm);
    for (position, action) in HotkeyAction::ALL.iter().enumerate() {
        let recorder = Recorder::new(mtm, Bind::Action(*action));
        let title = tr(hotkey::title(*action));
        if position == 0 {
            form.section(&title, &recorder);
        } else {
            form.line(&title, &recorder);
        }
        build.recorders.push(recorder);
    }
    form.note(
        &tr("Click, then press a shortcut. ⌫ clears it, ⎋ cancels."),
        0.0,
    );
    form.note(&tr("Work in any app, on the current desktop."), 0.0);
    let restore = unsafe {
        NSButton::buttonWithTitle_target_action(
            &ns(&tr("Restore Defaults")),
            Some(&build.target),
            Some(sel!(restoreShortcuts:)),
            mtm,
        )
    };
    form.row(&restore);
    let keys = |text: &str| -> Retained<NSView> {
        let label = NSTextField::labelWithString(&ns(text), mtm);
        label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        return view(&label);
    };
    form.section(&tr("Set on Desktop"), &keys("1 – 9"));
    form.line(&tr("Set on All Desktops"), &keys("`"));
    return form.page(&tr("Shortcuts"), "keyboard");
}

fn privacy(build: &mut Builder) -> Retained<NSTabViewItem> {
    let mut form = Form::new(build.mtm);
    form.section(
        &tr("Lock Automatically"),
        &build.check(&tr("Screen Locks or Sleeps"), LOCK_SCREEN),
    );
    form.note(&tr("Includes the screen saver"), CHECKBOX_INDENT);
    form.row(&build.check(&tr("After Inactivity"), LOCK_IDLE));
    let after = build.choice(&titles(&IDLE_MINUTES), IDLE_AFTER);
    form.line(&tr("Inactive For"), &after);
    build.group(LOCK_IDLE, vec![control(&after)]);
    form.section(
        &tr("While Locked"),
        &build.check(&tr("Take Private Wallpapers off the Desktop"), HIDE_DESKTOP),
    );
    form.note(
        &tr("Off: the desktop and the lock screen keep showing them; the library and the menu bar hide them"),
        CHECKBOX_INDENT,
    );
    form.note(
        &tr("Always locked at launch and quit. Unlocking needs Touch ID or your password."),
        0.0,
    );
    return form.page(&tr("Privacy"), "lock");
}

fn location() -> String {
    return app::with(|app| app.paths().wallpapers_dir())
        .and_then(|path| {
            path.parent()
                .map(|parent| parent.to_string_lossy().into_owned())
        })
        .map(|path| match std::env::var("HOME") {
            Ok(home) if path.starts_with(&home) => path.replacen(&home, "~", 1),
            _ => path,
        })
        .unwrap_or_default();
}

pub(super) fn build(mtm: MainThreadMarker) -> Panel {
    let mut build = Builder {
        mtm,
        target: target(mtm),
        checks: Vec::new(),
        popups: Vec::new(),
        knobs: Vec::new(),
        groups: Vec::new(),
        recorders: Vec::new(),
    };
    let items = [
        general(&mut build, &location()),
        playback(&mut build),
        shortcuts(&mut build),
        privacy(&mut build),
    ];
    let pages: Vec<Retained<NSViewController>> = items
        .iter()
        .filter_map(|item| item.viewController(mtm))
        .collect();
    let width = pages
        .iter()
        .map(|page| page.view().fittingSize().width)
        .fold(0.0, CGFloat::max);
    for page in &pages {
        page.setPreferredContentSize(CGSize::new(width, page.view().fittingSize().height));
    }
    let tabs = NSTabViewController::new(mtm);
    tabs.setTabStyle(NSTabViewControllerTabStyle::Toolbar);
    for item in &items {
        tabs.addTabViewItem(item);
    }
    let window = NSWindow::windowWithContentViewController(&tabs);
    window.setStyleMask(NSWindowStyleMask::Titled | NSWindowStyleMask::Closable);
    window.setToolbarStyle(NSWindowToolbarStyle::Preference);
    unsafe { window.setReleasedWhenClosed(false) };
    window.setDelegate(Some(ProtocolObject::from_ref(&*windows::delegate(mtm))));
    window.center();
    return Panel {
        window,
        checks: build.checks,
        popups: build.popups,
        knobs: build.knobs,
        groups: build.groups,
        recorders: build.recorders,
    };
}
