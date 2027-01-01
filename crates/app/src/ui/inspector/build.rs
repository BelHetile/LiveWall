use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSBox, NSBoxType, NSButton, NSColor, NSControl, NSControlSize, NSFont, NSFontTextStyleHeadline,
    NSFontWeightRegular, NSForegroundColorAttributeName, NSGridCellPlacement, NSGridView,
    NSLayoutConstraintOrientation, NSLineBreakMode, NSPopUpButton, NSSlider, NSStackView,
    NSTextAlignment, NSTextField, NSUserInterfaceLayoutOrientation, NSView,
};
use objc2_core_foundation::{CGFloat, CGRect};
use objc2_foundation::{NSArray, NSAttributedString, NSAttributedStringKey, NSDictionary};

use crate::i18n::tr;
use crate::model::ItemKind;
use crate::ui::recorder::{Bind, Recorder};
use crate::ui::state::{duration, wallpaper_title};
use crate::ui::view::Item;
use crate::ui::{controls, layout, ns};

use super::properties::PropertyPanel;
use super::text::facts;
use super::{
    Controls, HORIZONTAL, INSET, Inspector, MODES, SCOPES, SPEED, VERTICAL, VOLUME, ZOOM, font,
    label,
};

const PREVIEW_ASPECT: CGFloat = 10.0 / 16.0;
const TIME_WIDTH: CGFloat = 64.0;
const ZOOM_MIN: f64 = 1.0;
const ZOOM_MAX: f64 = 4.0;

struct Transport {
    view: Retained<NSStackView>,
    play: Retained<NSButton>,
    scrub: Retained<NSSlider>,
    time: Retained<NSTextField>,
    listen: Retained<NSButton>,
}

struct Header {
    view: Retained<NSStackView>,
    favorite: Retained<NSButton>,
    markers: Retained<NSStackView>,
}

struct ActionsSection {
    view: Retained<NSStackView>,
    wallpaper: Retained<NSButton>,
    destination: Retained<NSPopUpButton>,
}

struct Playback {
    view: Retained<NSGridView>,
    mute: Retained<NSButton>,
    volume: Retained<NSSlider>,
    volume_value: Retained<NSTextField>,
    speed: Retained<NSSlider>,
    speed_value: Retained<NSTextField>,
}

struct Placement {
    view: Retained<NSStackView>,
    offset_rows: Retained<NSGridView>,
    mode: Retained<NSPopUpButton>,
    offsets: [(Retained<NSSlider>, Retained<NSTextField>); 3],
}

struct LibrarySection {
    view: Retained<NSStackView>,
    folder: Retained<NSPopUpButton>,
    reset: Retained<NSButton>,
    buttons: Retained<NSStackView>,
}

struct Shortcut {
    view: Retained<NSStackView>,
    recorder: Retained<Recorder>,
    clear: Retained<NSButton>,
    scope: Retained<NSPopUpButton>,
}

fn separator(mtm: MainThreadMarker) -> Retained<NSBox> {
    let line = NSBox::new(mtm);
    line.setBoxType(NSBoxType::Separator);
    return line;
}

fn slider(mtm: MainThreadMarker, min: f64, max: f64) -> Retained<NSSlider> {
    let slider = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(min, min, max, None, None, mtm)
    };
    slider.setControlSize(NSControlSize::Small);
    slider.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    return slider;
}

fn symbol_button(mtm: MainThreadMarker, name: &str) -> Retained<NSButton> {
    let image = controls::symbol(name);
    let button = match image {
        Some(image) => unsafe { NSButton::buttonWithImage_target_action(&image, None, None, mtm) },
        None => NSButton::new(mtm),
    };
    button.setBordered(false);
    return button;
}

fn wide_button(
    mtm: MainThreadMarker,
    title: &str,
    target: &AnyObject,
    action: Sel,
) -> Retained<NSButton> {
    let button =
        unsafe { NSButton::buttonWithTitle_target_action(&ns(&tr(title)), None, None, mtm) };
    button.setContentCompressionResistancePriority_forOrientation(
        250.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    wire(&button, target, action);
    return button;
}

type Row<'a> = (&'a str, Vec<&'a NSView>);

fn form(mtm: MainThreadMarker, rows: &[Row], fill: isize) -> Retained<NSGridView> {
    let grid = NSGridView::new(mtm);
    let color = NSColor::secondaryLabelColor();
    let small_font = font(NSFont::smallSystemFontSize());
    let columns = rows
        .first()
        .map_or(0, |(_, cells)| isize::try_from(cells.len()).unwrap_or(0));
    for (name, cells) in rows {
        let name = label(mtm, name, &small_font, &color);
        let mut views: Vec<&NSView> = vec![&name];
        views.extend(cells.iter().copied());
        grid.addRowWithViews(&NSArray::from_slice(&views))
            .setYPlacement(NSGridCellPlacement::Center);
    }
    grid.columnAtIndex(0)
        .setXPlacement(NSGridCellPlacement::Trailing);
    for column in 1..=columns {
        let placement = if column == fill {
            NSGridCellPlacement::Fill
        } else if column == columns {
            NSGridCellPlacement::Trailing
        } else {
            NSGridCellPlacement::Leading
        };
        grid.columnAtIndex(column).setXPlacement(placement);
    }
    return grid;
}

fn heading(mtm: MainThreadMarker, title: &str) -> Retained<NSTextField> {
    return label(
        mtm,
        title,
        &NSFont::boldSystemFontOfSize(NSFont::smallSystemFontSize()),
        &NSColor::labelColor(),
    );
}

fn titled(mtm: MainThreadMarker, title: &str, control: &NSView) -> Retained<NSStackView> {
    let header = heading(mtm, title);
    header
        .setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    return controls::stack(
        mtm,
        &[&header, control],
        NSUserInterfaceLayoutOrientation::Horizontal,
    );
}

fn small_popup(mtm: MainThreadMarker) -> Retained<NSPopUpButton> {
    let popup =
        NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    popup.setControlSize(NSControlSize::Small);
    popup.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    popup.setContentCompressionResistancePriority_forOrientation(
        250.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    return popup;
}

fn section(mtm: MainThreadMarker, title: &str, body: &NSView) -> Retained<NSStackView> {
    let header = heading(mtm, title);
    let section = controls::stack(
        mtm,
        &[&header, body],
        NSUserInterfaceLayoutOrientation::Vertical,
    );
    layout::pin_horizontal(body, &section, 0.0);
    return section;
}

fn tagged(slider: &NSSlider, field: &NSTextField, tag: isize, target: &AnyObject) {
    slider.setTag(tag);
    field.setTag(tag);
    wire(slider, target, sel!(slide:));
    wire(field, target, sel!(typed:));
}

fn wire(control: &NSControl, target: &AnyObject, action: Sel) {
    unsafe {
        control.setTarget(Some(target));
        control.setAction(Some(action));
    }
}

fn header(mtm: MainThreadMarker, item: &Item, target: &AnyObject) -> Header {
    let small_font = font(NSFont::smallSystemFontSize());
    let secondary = NSColor::secondaryLabelColor();
    let headline = unsafe {
        NSFont::preferredFontForTextStyle_options(NSFontTextStyleHeadline, &NSDictionary::new())
    };
    let title = label(mtm, &item.title, &headline, &NSColor::labelColor());
    title.setSelectable(true);
    let (primary, details) = facts(item);
    let primary = label(mtm, &primary, &small_font, &secondary);
    let details = label(mtm, &details, &small_font, &secondary);
    for text in [&title, &primary, &details] {
        text.setContentCompressionResistancePriority_forOrientation(
            250.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
    }
    primary.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    details.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    let favorite = symbol_button(mtm, "heart");
    wire(&favorite, target, sel!(favorite:));
    let top = controls::stack(
        mtm,
        &[&title, &favorite],
        NSUserInterfaceLayoutOrientation::Horizontal,
    );
    title.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    let marker_row = controls::stack(mtm, &[], NSUserInterfaceLayoutOrientation::Horizontal);
    let view = controls::stack(
        mtm,
        &[&top, &primary, &details, &marker_row],
        NSUserInterfaceLayoutOrientation::Vertical,
    );
    view.setCustomSpacing_afterView(8.0, &details);
    layout::pin_horizontal(&top, &view, 0.0);
    return Header {
        view,
        favorite,
        markers: marker_row,
    };
}

impl Inspector {
    pub(super) fn build(&mut self, item: &Item) {
        let mtm = self.controller.mtm();
        self.clear();
        let video = item.kind == ItemKind::Video;

        let preview = self.preview(mtm, item);
        layout::aspect_ratio(&preview, PREVIEW_ASPECT);

        let transport = self.transport(mtm, item);
        let header = header(mtm, item, &self.target);
        let actions = self.actions(mtm, item);
        let playback = self.playback(mtm, item);
        let placement = self.placement(mtm);
        let library = self.library(mtm);
        let shortcut = self.shortcut(mtm, item);
        let property_panel = PropertyPanel::build(mtm, item, &self.target);
        let scene_info = NSTextField::wrappingLabelWithString(&ns(""), mtm);
        scene_info.setFont(Some(&font(NSFont::smallSystemFontSize())));
        scene_info.setTextColor(Some(&NSColor::secondaryLabelColor()));
        scene_info.setSelectable(true);
        scene_info.setPreferredMaxLayoutWidth(260.0);
        let audio_info = NSTextField::wrappingLabelWithString(&ns(""), mtm);
        audio_info.setFont(Some(&font(NSFont::smallSystemFontSize())));
        audio_info.setTextColor(Some(&NSColor::secondaryLabelColor()));
        audio_info.setSelectable(true);
        audio_info.setPreferredMaxLayoutWidth(260.0);
        let scene_body = controls::stack(
            mtm,
            &[&scene_info, &audio_info],
            NSUserInterfaceLayoutOrientation::Vertical,
        );
        layout::pin_horizontal(&scene_info, &scene_body, 0.0);
        layout::pin_horizontal(&audio_info, &scene_body, 0.0);
        let scene_section = section(mtm, &tr("Scene"), &scene_body);
        scene_section.setHidden(item.kind != ItemKind::Scene);

        let playback_rule = separator(mtm);
        let playback_section = section(mtm, &tr("Playback"), &playback.view);
        let has_playback = matches!(item.kind, ItemKind::Video | ItemKind::Scene | ItemKind::Web);
        let transport_view = controls::view(&transport.view);
        transport_view.setHidden(!video);
        let mut sections: Vec<Retained<NSView>> = vec![controls::view(&preview)];
        sections.push(transport_view);
        sections.push(controls::view(&header.view));
        sections.push(controls::view(&scene_section));
        sections.push(controls::view(&actions.view));
        if has_playback {
            sections.push(controls::view(&playback_rule));
            sections.push(controls::view(&playback_section));
        }
        if let Some(panel) = &property_panel {
            sections.push(controls::view(&separator(mtm)));
            sections.push(controls::view(&panel.view()));
        }
        sections.push(controls::view(&separator(mtm)));
        sections.push(controls::view(&placement.view));
        sections.push(controls::view(&separator(mtm)));
        sections.push(controls::view(&section(
            mtm,
            &tr("Shortcut"),
            &shortcut.view,
        )));
        sections.push(controls::view(&separator(mtm)));
        sections.push(controls::view(&library.view));
        sections.push(controls::view(&library.buttons));
        for view in &sections {
            self.content.addArrangedSubview(view);
            layout::pin_horizontal(view, &self.content, INSET);
        }

        self.start_clock(&transport.scrub, &transport.time, item.duration);
        self.property_panel = property_panel;
        self.controls = Some(Controls {
            play: transport.play,
            listen: transport.listen,
            favorite: header.favorite,
            markers: header.markers,
            wallpaper: actions.wallpaper,
            destination: actions.destination,
            scrub: transport.scrub,
            time: transport.time,
            mute: playback.mute,
            volume: playback.volume,
            volume_value: playback.volume_value,
            speed: playback.speed,
            speed_value: playback.speed_value,
            mode: placement.mode,
            offset_rows: placement.offset_rows,
            offsets: placement.offsets,
            folder: library.folder,
            reset: library.reset,
            recorder: shortcut.recorder,
            clear: shortcut.clear,
            scope: shortcut.scope,
            scene_section,
            scene_info,
            audio_info,
        });
    }

    fn transport(&self, mtm: MainThreadMarker, item: &Item) -> Transport {
        let target: &AnyObject = &self.target;
        let play = symbol_button(mtm, "pause.fill");
        wire(&play, target, sel!(play:));
        let scrub = slider(mtm, 0.0, item.duration.max(0.01));
        wire(&scrub, target, sel!(scrub:));
        let digits =
            NSFont::monospacedDigitSystemFontOfSize_weight(NSFont::smallSystemFontSize(), unsafe {
                NSFontWeightRegular
            });
        let time = NSTextField::textFieldWithString(&ns(&duration(0.0)), mtm);
        time.setControlSize(NSControlSize::Small);
        time.setFont(Some(&digits));
        time.setAlignment(NSTextAlignment::Right);
        layout::fixed_width(&time, TIME_WIDTH);
        wire(&time, target, sel!(seekTo:));
        let length = label(
            mtm,
            &format!("/ {}", duration(item.duration)),
            &digits,
            &NSColor::secondaryLabelColor(),
        );
        length.setContentCompressionResistancePriority_forOrientation(
            1000.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let listen = symbol_button(mtm, "headphones");
        wire(&listen, target, sel!(listen:));
        let view = controls::stack(
            mtm,
            &[&play, &scrub, &time, &length, &listen],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        return Transport {
            view,
            play,
            scrub,
            time,
            listen,
        };
    }

    fn actions(&self, mtm: MainThreadMarker, item: &Item) -> ActionsSection {
        let target: &AnyObject = &self.target;
        let title_text = match (item.playable, item.progress) {
            (true, _) => tr(wallpaper_title(true)),
            (false, None) => tr("Optimize"),
            (false, Some(_)) => tr("Optimizing…"),
        };
        let wallpaper =
            unsafe { NSButton::buttonWithTitle_target_action(&ns(&title_text), None, None, mtm) };
        wallpaper.setKeyEquivalent(&ns("\r"));
        wallpaper.setEnabled(item.playable || item.progress.is_none());
        wallpaper.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        wire(
            &wallpaper,
            target,
            if item.playable {
                sel!(setWallpaper:)
            } else {
                sel!(optimize:)
            },
        );
        wallpaper.setContentCompressionResistancePriority_forOrientation(
            250.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let destination =
            NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, true);
        destination.setContentCompressionResistancePriority_forOrientation(
            250.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        destination.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        if let Some(menu) = destination.menu() {
            menu.setAutoenablesItems(false);
        }
        let lock = wide_button(mtm, "Set as Lock Screen", target, sel!(setLock:));
        let frame = wide_button(
            mtm,
            "Set This Frame as Lock Screen",
            target,
            sel!(lockFrame:),
        );
        frame.setHidden(item.kind != ItemKind::Video);
        let rows: [&NSView; 4] = [&wallpaper, &destination, &lock, &frame];
        let view = controls::stack(mtm, &rows, NSUserInterfaceLayoutOrientation::Vertical);
        view.setCustomSpacing_afterView(16.0, &destination);
        for row in rows {
            layout::pin_horizontal(row, &view, 0.0);
        }
        return ActionsSection {
            view,
            wallpaper,
            destination,
        };
    }

    fn playback(&self, mtm: MainThreadMarker, item: &Item) -> Playback {
        let target: &AnyObject = &self.target;
        let mute = symbol_button(mtm, "speaker.wave.2.fill");
        let widest = ["speaker.wave.2.fill", "speaker.slash.fill"]
            .iter()
            .filter_map(|name| controls::symbol(name))
            .map(|image| image.size().width)
            .fold(0.0, CGFloat::max);
        layout::fixed_width(&mute, widest);
        wire(&mute, target, sel!(mute:));
        let volume = slider(mtm, 0.0, 100.0);
        let volume_value = controls::value_field(mtm, "", "%", 0);
        tagged(&volume, &volume_value, VOLUME, target);
        let speed = slider(mtm, 0.0, 1.0);
        let speed_value = controls::value_field(mtm, "", "×", 2);
        tagged(&speed, &speed_value, SPEED, target);
        let blank = NSView::new(mtm);
        let volume_label = tr("Volume");
        let view = if item.kind == ItemKind::Video {
            let speed_label = tr("Speed");
            form(
                mtm,
                &[
                    (&volume_label, vec![&mute, &volume, &volume_value]),
                    (&speed_label, vec![&blank, &speed, &speed_value]),
                ],
                2,
            )
        } else {
            form(
                mtm,
                &[(&volume_label, vec![&mute, &volume, &volume_value])],
                2,
            )
        };
        return Playback {
            view,
            mute,
            volume,
            volume_value,
            speed,
            speed_value,
        };
    }

    fn placement(&self, mtm: MainThreadMarker) -> Placement {
        let target: &AnyObject = &self.target;
        let mode = small_popup(mtm);
        for (_, name) in MODES {
            mode.addItemWithTitle(&ns(&tr(name)));
        }
        wire(&mode, target, sel!(fill:));
        let offsets = [
            (
                slider(mtm, -100.0, 100.0),
                controls::value_field(mtm, "+", " px", 0),
            ),
            (
                slider(mtm, -100.0, 100.0),
                controls::value_field(mtm, "+", " px", 0),
            ),
            (
                slider(mtm, ZOOM_MIN, ZOOM_MAX),
                controls::value_field(mtm, "", "×", 2),
            ),
        ];
        for ((control, field), tag) in offsets.iter().zip([HORIZONTAL, VERTICAL, ZOOM]) {
            tagged(control, field, tag, target);
        }
        let offset_rows = form(
            mtm,
            &[
                (&tr("Horizontal"), vec![&offsets[0].0, &offsets[0].1]),
                (&tr("Vertical"), vec![&offsets[1].0, &offsets[1].1]),
                (&tr("Scale"), vec![&offsets[2].0, &offsets[2].1]),
            ],
            1,
        );
        let top = titled(mtm, &tr("Placement"), &mode);
        let view = controls::stack(
            mtm,
            &[&top, &offset_rows],
            NSUserInterfaceLayoutOrientation::Vertical,
        );
        layout::pin_horizontal(&top, &view, 0.0);
        layout::pin_horizontal(&offset_rows, &view, 0.0);
        return Placement {
            view,
            offset_rows,
            mode,
            offsets,
        };
    }

    fn library(&self, mtm: MainThreadMarker) -> LibrarySection {
        let target: &AnyObject = &self.target;
        let folder = small_popup(mtm);
        if let Some(menu) = folder.menu() {
            menu.setAutoenablesItems(false);
        }
        wire(&folder, target, sel!(moveFolder:));
        let reset = unsafe {
            NSButton::buttonWithTitle_target_action(&ns(&tr("Reset to Defaults")), None, None, mtm)
        };
        let remove = unsafe {
            NSButton::buttonWithTitle_target_action(
                &ns(&tr("Remove from Library")),
                None,
                None,
                mtm,
            )
        };
        remove.setHasDestructiveAction(true);
        wire(&reset, target, sel!(resetSettings:));
        wire(&remove, target, sel!(removeItem:));
        let keys: [&NSAttributedStringKey; 1] = unsafe { [NSForegroundColorAttributeName] };
        let values: [&AnyObject; 1] = [&NSColor::systemRedColor()];
        let red = NSDictionary::from_slices(&keys, &values);
        let title = unsafe {
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                &ns(&tr("Remove from Library")),
                Some(&red),
            )
        };
        remove.setAttributedTitle(&title);
        let buttons = controls::stack(
            mtm,
            &[&reset, &remove],
            NSUserInterfaceLayoutOrientation::Vertical,
        );
        layout::pin_horizontal(&reset, &buttons, 0.0);
        layout::pin_horizontal(&remove, &buttons, 0.0);
        return LibrarySection {
            view: titled(mtm, &tr("Folder"), &folder),
            folder,
            reset,
            buttons,
        };
    }

    fn shortcut(&self, mtm: MainThreadMarker, item: &Item) -> Shortcut {
        let target: &AnyObject = &self.target;
        let recorder = Recorder::new(mtm, Bind::Item(item.id));
        recorder.setControlSize(NSControlSize::Small);
        let scope = small_popup(mtm);
        for (_, name) in SCOPES {
            scope.addItemWithTitle(&ns(&tr(name)));
        }
        wire(&scope, target, sel!(hotkeyScope:));
        let clear = symbol_button(mtm, "xmark.circle.fill");
        clear.setToolTip(Some(&ns(&tr("Clear Shortcut"))));
        wire(&clear, target, sel!(clearHotkey:));
        recorder.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        recorder.setContentCompressionResistancePriority_forOrientation(
            250.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        clear.setContentHuggingPriority_forOrientation(
            1000.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let keys = controls::stack(
            mtm,
            &[&recorder, &clear],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        let view = controls::stack(
            mtm,
            &[&keys, &scope],
            NSUserInterfaceLayoutOrientation::Vertical,
        );
        layout::pin_horizontal(&keys, &view, 0.0);
        layout::pin_horizontal(&scope, &view, 0.0);
        return Shortcut {
            view,
            recorder,
            clear,
            scope,
        };
    }
}
