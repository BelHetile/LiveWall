use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSControlSize, NSEvent, NSImage, NSImageView, NSLayoutConstraint, NSLayoutConstraintOrientation,
    NSLineBreakMode, NSPopUpButton, NSStackViewDistribution, NSStackViewVisibilityPriorityDetachOnlyIfNecessary,
    NSTextField, NSView,
};
use objc2_core_foundation::{CGFloat, CGRect, CGSize};
use objc2_quartz_core::{CALayer, kCAGravityResizeAspectFill};
use proto::HotkeyAction;

use crate::app::{PlayState, Sound};
use crate::i18n::{Arg, text, tr, trf};
use crate::ui::palette::Theme;
use crate::ui::state::{Filter, lock_tip};
use crate::ui::toolbar::scope_menu;
use crate::ui::view::{Library, Status, Target};
use crate::ui::widgets::{self, Weight};

pub const HEIGHT: CGFloat = 62.0;
pub const MARGIN: CGFloat = 14.0;
// What the player covers at the bottom of a page.
pub const ROOM: CGFloat = HEIGHT + MARGIN * 2.0;
const WIDTH: CGFloat = 720.0;
// A playlist also names the wallpaper that comes next.
const WIDTH_WITH_NEXT: CGFloat = 940.0;
const ART: CGFloat = 44.0;
const THUMB: CGSize = CGSize::new(42.0, 27.0);
const TITLE: CGFloat = 176.0;
const SCOPE: CGFloat = 150.0;

pub struct ArtIvars {
    index: Cell<Option<usize>>,
    image: Retained<CALayer>,
    shown: RefCell<Option<Retained<NSImage>>>,
}

define_class!(
    // A small picture of a wallpaper; a click finds the wallpaper in the library.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ArtIvars]
    pub struct ArtView;

    impl ArtView {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let () = unsafe { msg_send![super(self), layout] };
            self.ivars().image.setFrame(self.bounds());
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if let Some(index) = self.ivars().index.get() {
                crate::ui::find_in_library(index);
            }
        }
    }
);

impl ArtView {
    pub fn new(mtm: MainThreadMarker, size: CGSize, radius: CGFloat) -> Retained<Self> {
        let image = CALayer::new();
        image.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
        let ivars = ArtIvars { index: Cell::new(None), image, shown: RefCell::new(None) };
        let this = Self::alloc(mtm).set_ivars(ivars);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        if let Some(layer) = this.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
            layer.setBorderWidth(0.5);
            layer.setBorderColor(Some(&widgets::cg(mtm, &NSColor::separatorColor())));
            layer.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
            layer.addSublayer(&this.ivars().image);
        }
        this.widthAnchor().constraintEqualToConstant(size.width).setActive(true);
        this.heightAnchor().constraintEqualToConstant(size.height).setActive(true);
        return this;
    }

    fn release_artwork(&self) {
        let ivars = self.ivars();
        crate::engine::layer::without_actions(|| unsafe { ivars.image.setContents(None) });
        ivars.shown.borrow_mut().take();
    }

    pub fn show(&self, index: Option<usize>, image: Option<&NSImage>) {
        let ivars = self.ivars();
        ivars.index.set(index);
        let known = ivars.shown.borrow().as_ref().map(Retained::as_ptr);
        if image.map(std::ptr::from_ref) == known {
            return;
        }
        widgets::fade(self);
        unsafe {
            match image {
                Some(image) => ivars.image.setContents(Some(image)),
                None => ivars.image.setContents(None),
            }
        }
        *ivars.shown.borrow_mut() = image.map(Retained::from);
    }
}

pub struct Player {
    menu_revision: super::revisions::Revision<super::toolbar::ScopeKey>,
    pub view: Retained<NSView>,
    width: Retained<NSLayoutConstraint>,
    art: Retained<ArtView>,
    title: Retained<NSTextField>,
    light: Retained<NSImageView>,
    status: Retained<NSTextField>,
    next_group: Retained<NSView>,
    next_art: Retained<ArtView>,
    next_title: Retained<NSTextField>,
    toggle: Retained<NSButton>,
    navigation: [Retained<NSButton>; 3],
    scope: Retained<NSPopUpButton>,
    desktop: Retained<ArtView>,
    link: Retained<NSButton>,
    lock: Retained<ArtView>,
    mute: Retained<NSButton>,
}

fn command(
    mtm: MainThreadMarker,
    action: HotkeyAction,
    icon: &str,
    size: CGFloat,
    target: &AnyObject,
) -> Retained<NSButton> {
    let button = widgets::icon_button(mtm, icon, sel!(command:), target);
    button.setImage(widgets::symbol(icon, size).as_deref());
    button.setContentTintColor(Some(&NSColor::labelColor()));
    let tag = HotkeyAction::ALL.iter().position(|other| *other == action);
    button.setTag(tag.and_then(|tag| isize::try_from(tag).ok()).unwrap_or(0));
    button.setToolTip(Some(&widgets::ns(crate::ui::settings::action_title(action))));
    return button;
}

impl Player {
    pub fn discard_projection(&self) {
        for art in [&self.art, &self.next_art, &self.desktop, &self.lock] {
            art.show(None, None);
            art.setToolTip(None);
        }
        for field in [&self.title, &self.status, &self.next_title] {
            field.setStringValue(&widgets::raw(""));
            field.setToolTip(None);
        }
        self.next_group.setHidden(true);
        self.menu_revision.clear();
        self.scope.setMenu(None);
        self.link.setToolTip(None);
    }

    pub fn release_artwork(&self) {
        self.art.release_artwork();
        self.next_art.release_artwork();
        self.desktop.release_artwork();
        self.lock.release_artwork();
    }

    pub fn new(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject) -> Self {
        let art = ArtView::new(mtm, CGSize::new(ART, ART), ART / 2.0);
        let title = widgets::label(mtm, "", 13.0, &Weight::Semibold, &NSColor::labelColor());
        let light = NSImageView::new(mtm);
        light.setImage(widgets::symbol("circle.fill", 6.0).as_deref());
        let status = widgets::label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        for label in [&title, &status] {
            label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        }
        let status_row = widgets::stack(mtm, &[&light, &status], false, 5.0);
        let words = widgets::stack(mtm, &[&title, &status_row], true, 2.0);
        words.setAlignment(objc2_app_kit::NSLayoutAttribute::Leading);
        words.widthAnchor().constraintLessThanOrEqualToConstant(TITLE).setActive(true);
        words.widthAnchor().constraintGreaterThanOrEqualToConstant(80.0).setActive(true);
        // Where there is room, the buttons stay under the pointer when the text changes its length.
        let steady = words.widthAnchor().constraintEqualToConstant(TITLE);
        steady.setPriority(400.0);
        steady.setActive(true);

        let previous = command(mtm, HotkeyAction::Previous, "backward.fill", 14.0, target);
        let toggle = command(mtm, HotkeyAction::TogglePause, "pause.circle.fill", 32.0, target);
        for constraint in toggle.constraints() {
            constraint.setActive(false);
        }
        let next = command(mtm, HotkeyAction::Next, "forward.fill", 14.0, target);
        let random = command(mtm, HotkeyAction::Random, "shuffle", 13.0, target);
        random.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        let transport = widgets::stack(mtm, &[&previous, &toggle, &next, &random], false, 9.0);

        let scope = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, true);
        scope.setBordered(false);
        scope.setControlSize(NSControlSize::Regular);
        scope.setFont(Some(&widgets::font(12.0, &Weight::Medium)));
        scope.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        scope.setToolTip(Some(&widgets::ns("Where the wallpapers you choose go")));
        scope.widthAnchor().constraintLessThanOrEqualToConstant(SCOPE).setActive(true);

        let desktop = ArtView::new(mtm, THUMB, 7.0);
        let link = widgets::icon_button(mtm, "link", sel!(lockFollow:), target);
        let lock = ArtView::new(mtm, THUMB, 7.0);
        let glyph = widgets::symbol_view(mtm, "lock.fill", 11.0, &NSColor::whiteColor());
        lock.addSubview(&glyph);
        glyph.setTranslatesAutoresizingMaskIntoConstraints(false);
        glyph.centerXAnchor().constraintEqualToAnchor(&lock.centerXAnchor()).setActive(true);
        glyph.centerYAnchor().constraintEqualToAnchor(&lock.centerYAnchor()).setActive(true);
        let pair = widgets::stack(mtm, &[&desktop, &link, &lock], false, 3.0);
        let mute = command(mtm, HotkeyAction::ToggleMute, "speaker.wave.2.fill", 13.0, target);

        let next_art = ArtView::new(mtm, THUMB, 7.0);
        let next_title = widgets::raw_label(mtm, "", 10.0, &Weight::Medium, &NSColor::secondaryLabelColor());
        next_title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        next_title.widthAnchor().constraintLessThanOrEqualToConstant(112.0).setActive(true);
        // In a narrow window the picture is enough, the words about the current wallpaper matter more.
        next_title
            .setContentCompressionResistancePriority_forOrientation(300.0, NSLayoutConstraintOrientation::Horizontal);
        let next_group = widgets::view(&widgets::stack(mtm, &[&next_art, &next_title], false, 5.0));
        next_group.setHidden(true);
        let gap = widgets::spacer(mtm);
        let views: [&NSView; 8] = [&art, &words, &transport, &next_group, &gap, &scope, &pair, &mute];
        let row = widgets::stack(mtm, &views, false, 14.0);
        row.setDistribution(NSStackViewDistribution::Fill);
        row.setCustomSpacing_afterView(10.0, &art);
        row.setEdgeInsets(widgets::insets(0.0, 9.0, 0.0, 16.0));
        // In a narrow window what comes next goes first, then the words and the destination get shorter. Otherwise the bar
        // would make the window wider when the inspector opens.
        row.setClippingResistancePriority_forOrientation(490.0, NSLayoutConstraintOrientation::Horizontal);
        row.setVisibilityPriority_forView(NSStackViewVisibilityPriorityDetachOnlyIfNecessary, &next_group);
        scope.setContentCompressionResistancePriority_forOrientation(420.0, NSLayoutConstraintOrientation::Horizontal);
        for view in [&*transport as &NSView, &pair, &mute] {
            view.setContentCompressionResistancePriority_forOrientation(
                999.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
        }
        let view = widgets::surface(mtm, &row, HEIGHT / 2.0, &theme.chrome, None);
        view.heightAnchor().constraintEqualToConstant(HEIGHT).setActive(true);
        let width = view.widthAnchor().constraintEqualToConstant(WIDTH);
        // Below the priority the panes keep their widths with, or the bar pushes the inspector out of the window.
        width.setPriority(240.0);
        width.setActive(true);
        return Self {
            menu_revision: super::revisions::Revision::default(),
            view,
            width,
            art,
            title,
            light,
            status,
            next_group,
            next_art,
            next_title,
            toggle,
            navigation: [previous, next, random],
            scope,
            desktop,
            link,
            lock,
            mute,
        };
    }

    pub fn paint(&self, theme: &Theme) {
        widgets::retint(&self.view, &theme.chrome, None);
    }

    pub fn sync_status(&self, library: &Library) {
        use super::view::PlaylistBinding;
        if library.primary_playback_protected {
            let protected = widgets::ns("The wallpaper is private.");
            self.light.setContentTintColor(Some(&Light::Off.color()));
            self.status.setStringValue(&protected);
            self.status.setToolTip(Some(&protected));
            return;
        }
        if !library.primary_scope_available {
            let unavailable = widgets::ns("Waiting for a connected display");
            self.light.setContentTintColor(Some(&Light::Off.color()));
            self.status.setStringValue(&unavailable);
            self.status.setToolTip(Some(&unavailable));
            return;
        }
        let (light, mut label, mut tip) = match &library.status {
            None if library.current_wallpaper().is_some() => {
                (Light::Off, tr("Not shown yet"), tr("The wallpaper is chosen, but it is not on the desktop yet."))
            }
            None => (Light::Off, tr("No wallpaper"), tr("No wallpaper on this desktop")),
            Some(status) => describe(status),
        };
        match library.playback_binding() {
            PlaylistBinding::Visible(id) => {
                if let Some(list) = library.playlist(id) {
                    let current = library.current_wallpaper().map(|index| library.items[index].id);
                    let position = current.and_then(|id| list.items.iter().position(|candidate| *candidate == id));
                    label = position.map_or_else(
                        || list.name.clone(),
                        |index| {
                            trf(
                                "%@ · %ld of %ld",
                                &[
                                    text(list.name.clone()),
                                    Arg::Int(i64::try_from(index + 1).unwrap_or_default()),
                                    Arg::Int(i64::try_from(list.items.len()).unwrap_or_default()),
                                ],
                            )
                        },
                    );
                    tip = format!("{label} · {tip}");
                }
            }
            PlaylistBinding::Sealed => label = tr("Private Playlist Locked"),
            PlaylistBinding::Unbound => {}
        }
        if library.waiting_playlist_video {
            label = format!("{label} · {}", tr("Waiting for video to finish"));
        } else if let Some(seconds) = library.next_change {
            label = format!("{label} · {}", next_in(seconds));
        }
        self.light.setContentTintColor(Some(&light.color()));
        self.status.setStringValue(&widgets::raw(&label));
        self.status.setToolTip(Some(&widgets::raw(&format!("{label} · {tip}"))));
    }

    pub fn sync_next(&self, library: &Library) {
        let next =
            library.next_playlist_item.filter(|_| library.transport_available()).and_then(|id| library.position(id));
        self.next_group.setHidden(next.is_none());
        self.width.setConstant(if next.is_some() { WIDTH_WITH_NEXT } else { WIDTH });
        self.next_art.show(next, next.and_then(|index| library.items[index].image.as_deref()));
        if let Some(index) = next {
            let label = trf("Next: %@", &[text(library.items[index].title.clone())]);
            self.next_title.setStringValue(&widgets::raw(&label));
            self.next_title.setToolTip(Some(&widgets::raw(&label)));
        } else {
            self.next_title.setStringValue(&widgets::raw(""));
            self.next_title.setToolTip(None);
        }
    }

    pub fn sync_artwork(&self, library: &Library) {
        let index = library.current_wallpaper();
        self.art.show(index, library.current_picture());
        self.desktop.show(index, library.current_picture());
        self.lock.show(library.shown(Target::Lock), library.picture(Target::Lock));
        self.sync_next(library);
    }

    pub fn sync(&self, library: &Library, filter: &Filter, theme: &Theme, muted: bool, target: &AnyObject) {
        let mtm = self.view.mtm();
        let index = library.current_wallpaper();
        let item = index.map(|index| &library.items[index]);
        self.art.show(index, library.current_picture());
        let name = if library.primary_scope_available {
            item.map_or_else(|| tr("No wallpaper is shown"), |item| item.title.clone())
        } else {
            tr("Waiting for a connected display")
        };
        self.title.setStringValue(&widgets::raw(&name));
        self.title.setToolTip(Some(&widgets::raw(&name)));
        self.sync_status(library);
        self.sync_next(library);
        let resting = library.paused_by_user;
        let icon = if resting { "play.circle.fill" } else { "pause.circle.fill" };
        self.toggle.setImage(widgets::symbol(icon, 32.0).as_deref());
        self.toggle.setToolTip(Some(&widgets::ns(if resting { "Resume" } else { "Pause" })));
        self.toggle.setEnabled(library.pause_available());
        for button in &self.navigation {
            button.setEnabled(library.transport_available());
        }

        let title = filter.scope.title();
        self.menu_revision.changed(super::toolbar::scope_key(library, filter.scope), || {
            self.scope.setMenu(Some(&scope_menu(mtm, library, filter.scope, &title, sel!(scope:), target)));
        });

        self.desktop.show(index, library.current_picture());
        self.desktop.setToolTip(Some(&widgets::raw(&name)));
        self.lock.show(library.shown(Target::Lock), library.picture(Target::Lock));
        self.lock.setToolTip(Some(&widgets::raw(&lock_tip(library))));
        let follows = !library.lock_explicit;
        let tint = if follows { theme.accent.clone() } else { NSColor::tertiaryLabelColor() };
        self.link.setContentTintColor(Some(&tint));
        self.link.setEnabled(!follows || library.current_wallpaper().is_some());
        self.link.setToolTip(Some(&widgets::ns(if follows {
            "The Lock Screen follows the desktop. Click to keep the picture it has now."
        } else {
            "The Lock Screen has its own wallpaper. Click to follow the desktop again."
        })));

        let (icon, light, tip) = sound(library.status.as_ref().and_then(|status| status.sound), muted);
        self.mute.setImage(widgets::symbol(icon, 13.0).as_deref());
        self.mute.setContentTintColor(Some(&light.color()));
        self.mute.setToolTip(Some(&widgets::ns(tip)));
    }
}

fn next_in(seconds: f64) -> String {
    #[allow(clippy::cast_possible_truncation)]
    let minutes = (seconds / 60.0).ceil().max(1.0) as i64;
    let (days, hours, remainder) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    if days > 0 {
        return trf("next in %ld d %ld h", &[Arg::Int(days), Arg::Int(hours)]);
    }
    if hours > 0 {
        return trf("next in %ld h %ld min", &[Arg::Int(hours), Arg::Int(remainder)]);
    }
    return trf("next in %ld min", &[Arg::Int(minutes)]);
}

fn sound(sound: Option<Sound>, muted: bool) -> (&'static str, Light, &'static str) {
    return match sound {
        Some(Sound::Preview { here: true }) => (
            "headphones",
            Light::Accent,
            "Listening to the inspector preview; this desktop's copy is muted until you stop",
        ),
        Some(Sound::Preview { here: false }) => {
            ("headphones", Light::Accent, "Listening to a preview of another wallpaper in the inspector")
        }
        _ if muted => ("speaker.slash.fill", Light::Red, "All wallpapers are muted from the menu bar or hotkey"),
        Some(Sound::ItemMuted) => ("speaker.slash.fill", Light::Yellow, "This wallpaper is muted in the inspector"),
        Some(_) => ("speaker.wave.2.fill", Light::Plain, "Sound is on"),
        None => ("speaker.wave.2.fill", Light::Off, "This wallpaper has no sound"),
    };
}

#[derive(Clone, Copy)]
enum Light {
    Off,
    Plain,
    Green,
    Yellow,
    Red,
    Accent,
}

impl Light {
    fn color(self) -> Retained<NSColor> {
        return match self {
            Self::Off => NSColor::tertiaryLabelColor(),
            Self::Plain => NSColor::labelColor(),
            Self::Green => NSColor::systemGreenColor(),
            Self::Yellow => NSColor::systemYellowColor(),
            Self::Red => NSColor::systemRedColor(),
            Self::Accent => NSColor::controlAccentColor(),
        };
    }
}

fn describe(status: &Status) -> (Light, String, String) {
    let reason = status.reason.as_ref();
    let brief = |word: &str| {
        let word = tr(word);
        return reason.map_or_else(|| word.clone(), |(brief, _)| format!("{word} · {}", tr(brief)));
    };
    let full = reason.map_or_else(String::new, |(_, full)| full.clone());
    return match status.state {
        PlayState::Still => (Light::Green, tr("Image"), tr("This desktop shows a still image")),
        PlayState::Playing => (Light::Green, tr("Playing"), tr("The wallpaper on this desktop is playing")),
        PlayState::Paused if full.is_empty() => (Light::Yellow, brief("Paused"), tr("Paused")),
        PlayState::Paused => (Light::Yellow, brief("Paused"), trf("Paused: %@", &[text(full)])),
        PlayState::Unloaded => {
            let reason =
                if full.is_empty() { String::new() } else { format!("{}. ", trf("Paused: %@", &[text(full)])) };
            (
                Light::Red,
                brief("Unloaded"),
                format!("{reason}{}", tr("Unloaded to free memory; the desktop shows the paused frame.")),
            )
        }
    };
}
