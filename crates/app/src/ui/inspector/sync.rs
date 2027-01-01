use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAccessibility, NSColor, NSFont, NSImageView, NSLayoutConstraintOrientation, NSMenu,
    NSMenuItem, NSPopUpButton, NSStackViewGravity, NSUserInterfaceLayoutOrientation, NSView,
};
use objc2_foundation::NSArray;
use proto::{FillMode, HotkeyScope};

use crate::engine::scene::{SceneFailure, SceneUiState};
use crate::i18n::{Arg, tr, trf};
use crate::model::ItemKind;
use crate::platform::audio::CaptureStatus;
use crate::ui::state::{Marker, TAG_ALL, desktop_name, favorite_title, markers, wallpaper_title};
use crate::ui::view::{Item, Library, Settings};
use crate::ui::{controls, folders, ns};

use super::{Controls, Inspector, MODES, SCOPES, font, label, reach, speed_to_slider};

impl Inspector {
    pub(super) fn sync(&self, library: &Library, index: usize) {
        let (Some(controls), Some(item)) = (&self.controls, library.items.get(index)) else {
            return;
        };
        let settings = &item.settings;
        sync_playback(controls, settings);
        self.sync_transport(controls);
        sync_placement(controls, item);
        self.sync_actions(controls, library, item);
        sync_library(controls, library, item);
        sync_scene(controls, item);
        self.sync_properties(item);
        sync_favorite(controls, item);
        self.sync_shortcut(controls, library, item);
        self.sync_markers(controls, library, index);
        self.sync_player(settings);
    }

    fn sync_transport(&self, controls: &Controls) {
        if let Some(image) = controls::symbol(if self.playing {
            "pause.fill"
        } else {
            "play.fill"
        }) {
            controls.play.setImage(Some(&image));
        }
        let listening = self.listening.is_some();
        let tint = if listening {
            NSColor::controlAccentColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        controls.listen.setContentTintColor(Some(&tint));
        let tip = if listening {
            tr("Stop listening; the desktop plays its own sound again")
        } else {
            tr("Listen to the preview; the desktop copy is muted meanwhile")
        };
        controls.listen.setToolTip(Some(&ns(&tip)));
    }

    fn sync_actions(&self, controls: &Controls, library: &Library, item: &Item) {
        fill_destination(
            &controls.destination,
            library.desktops,
            &self.desktops,
            &self.target,
        );
        if item.playable {
            let both = library.linked && self.desktops.is_empty();
            controls.wallpaper.setTitle(&ns(&tr(wallpaper_title(both))));
        }
    }

    fn sync_shortcut(&self, controls: &Controls, library: &Library, item: &Item) {
        let chosen = match (&item.hotkey, self.scopes.get(&item.id)) {
            (Some((_, scope)), _) | (None, Some(scope)) => *scope,
            (None, None) if library.linked => HotkeyScope::Both,
            (None, None) => HotkeyScope::Desktop,
        };
        controls
            .recorder
            .show_text(item.hotkey.as_ref().map(|(text, _)| text.as_str()));
        controls.recorder.set_scope(chosen);
        let hint = item
            .hotkey_problem
            .clone()
            .unwrap_or_else(|| tr("Click, then press a shortcut. ⌫ clears it, ⎋ cancels."));
        controls.recorder.setToolTip(Some(&ns(&hint)));
        controls.scope.selectItemAtIndex(
            SCOPES
                .iter()
                .position(|(scope, _)| *scope == chosen)
                .and_then(|position| isize::try_from(position).ok())
                .unwrap_or(0),
        );
        controls.clear.setEnabled(item.hotkey.is_some());
    }

    fn sync_markers(&self, controls: &Controls, library: &Library, index: usize) {
        let mtm = self.controller.mtm();
        let views: Vec<Retained<NSView>> = markers(library, index, self.scope)
            .iter()
            .map(|marker| marker_view(mtm, marker))
            .collect();
        let refs: Vec<&NSView> = views.iter().map(|view| &**view).collect();
        controls
            .markers
            .setViews_inGravity(&NSArray::from_slice(&refs), NSStackViewGravity::Leading);
        controls.markers.setHidden(refs.is_empty());
    }

    fn sync_player(&self, settings: &Settings) {
        let listening = self.listening.is_some();
        if let Some((player, _)) = &self.player {
            #[allow(clippy::cast_possible_truncation)]
            unsafe {
                player.setVolume(if settings.volume > 0.0 {
                    settings.volume as f32
                } else {
                    1.0
                });
                player.setMuted(!listening);
                if self.playing {
                    player.setRate(settings.speed as f32);
                }
            }
        }
    }
}

fn sync_playback(controls: &Controls, settings: &Settings) {
    let silent = settings.muted || settings.volume <= 0.0;
    if let Some(image) = controls::symbol(if silent {
        "speaker.slash.fill"
    } else {
        "speaker.wave.2.fill"
    }) {
        controls.mute.setImage(Some(&image));
    }
    let volume = if settings.muted {
        0.0
    } else {
        settings.volume * 100.0
    };
    controls.volume.setDoubleValue(volume);
    controls.volume_value.setDoubleValue(volume);
    controls
        .speed
        .setDoubleValue(speed_to_slider(settings.speed));
    controls.speed_value.setDoubleValue(settings.speed);
}

fn sync_placement(controls: &Controls, item: &Item) {
    let settings = &item.settings;
    controls.mode.selectItemAtIndex(fill_index(settings.mode));
    let shifts = matches!(
        settings.mode,
        FillMode::Fill | FillMode::Center | FillMode::Custom
    );
    let custom = settings.mode == FillMode::Custom;
    let (width, height) = reach(item);
    let values = [
        (settings.x * width, width, shifts && width > 0.0),
        (settings.y * height, height, shifts && height > 0.0),
        (settings.zoom, 0.0, custom),
    ];
    for (position, ((control, field), (value, span, enabled))) in
        controls.offsets.iter().zip(values).enumerate()
    {
        if position < 2 {
            let span = if span > 0.0 { span } else { 1.0 };
            control.setMinValue(-span);
            control.setMaxValue(span);
        }
        control.setDoubleValue(value);
        control.setEnabled(enabled);
        field.setDoubleValue(value);
        field.setEnabled(enabled);
        controls
            .offset_rows
            .rowAtIndex(isize::try_from(position).unwrap_or(0))
            .setHidden(!enabled && !custom);
    }
    controls
        .offset_rows
        .setHidden(!custom && values.iter().all(|(_, _, enabled)| !enabled));
}

fn sync_library(controls: &Controls, library: &Library, item: &Item) {
    controls.reset.setEnabled(item.changed);
    fill_folders(&controls.folder, library, item.folder);
}

fn sync_favorite(controls: &Controls, item: &Item) {
    let (symbol, color) = if item.favorite {
        ("heart.fill", NSColor::controlAccentColor())
    } else {
        ("heart", NSColor::secondaryLabelColor())
    };
    let title = ns(&tr(favorite_title(item.favorite)));
    controls
        .favorite
        .setImage(controls::symbol(symbol).as_deref());
    controls.favorite.setContentTintColor(Some(&color));
    controls.favorite.setToolTip(Some(&title));
    controls.favorite.setAccessibilityLabel(Some(&title));
}

fn marker_view(mtm: MainThreadMarker, marker: &Marker) -> Retained<NSView> {
    let color = if marker.active {
        NSColor::controlAccentColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    let glyph = match controls::symbol(marker.icon) {
        Some(image) => NSImageView::imageViewWithImage(&image, mtm),
        None => NSImageView::new(mtm),
    };
    glyph.setContentTintColor(Some(&color));
    let text = label(
        mtm,
        &marker.text,
        &font(NSFont::smallSystemFontSize()),
        &color,
    );
    let row = controls::stack(
        mtm,
        &[&glyph, &text],
        NSUserInterfaceLayoutOrientation::Horizontal,
    );
    row.setSpacing(4.0);
    row.setHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    return controls::view(&row);
}

fn fill_destination(popup: &NSPopUpButton, desktops: usize, chosen: &[usize], target: &AnyObject) {
    let mtm = popup.mtm();
    let place = match chosen {
        [] => tr("All Desktops"),
        [space] => desktop_name(*space),
        _ => {
            let numbers: Vec<String> = chosen.iter().map(|space| (space + 1).to_string()).collect();
            trf("Desktops %@", &[Arg::Text(numbers.join(", "))])
        }
    };
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let entry = |title: &str, tag: isize, on: bool| {
        let item = controls::menu_item(mtm, title, Some(sel!(destination:)), Some(target));
        item.setTag(tag);
        item.setState(controls::state(on));
        menu.addItem(&item);
    };
    entry(&trf("On %@", &[Arg::Text(place)]), TAG_ALL, false);
    entry(&tr("All Desktops"), TAG_ALL, chosen.is_empty());
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    for space in 0..desktops {
        entry(
            &desktop_name(space),
            isize::try_from(space).unwrap_or(TAG_ALL),
            chosen.contains(&space),
        );
    }
    popup.setMenu(Some(&menu));
}

fn fill_folders(popup: &NSPopUpButton, library: &Library, folder: Option<usize>) {
    popup.removeAllItems();
    let Some(menu) = popup.menu() else {
        return;
    };
    let mtm = popup.mtm();
    let unfiled = controls::menu_item(mtm, &tr("Unfiled"), None, None);
    unfiled.setTag(TAG_ALL);
    menu.addItem(&unfiled);
    for (index, name) in library.folders.iter().enumerate() {
        let entry = controls::menu_item(mtm, name, None, None);
        entry.setTag(isize::try_from(index).unwrap_or(TAG_ALL));
        entry.setEnabled(!library.sealed(index));
        entry.setImage(folders::image(library, index).as_deref());
        menu.addItem(&entry);
    }
    popup.selectItemAtIndex(folder.map_or(0, |index| isize::try_from(index + 1).unwrap_or(0)));
}

fn fill_index(mode: FillMode) -> isize {
    return MODES
        .iter()
        .position(|(candidate, _)| *candidate == mode)
        .and_then(|index| isize::try_from(index).ok())
        .unwrap_or(0);
}

fn sync_scene(controls: &Controls, item: &Item) {
    let text = scene_text(item.scene_state.as_ref());
    let audio = if item.kind == ItemKind::Scene {
        audio_text(&item.audio_status)
    } else {
        None
    };
    if let Some(text) = &text {
        controls.scene_info.setStringValue(&ns(text));
    } else {
        controls.scene_info.setStringValue(&ns(""));
    }
    if let Some(text) = &audio {
        controls.audio_info.setStringValue(&ns(text));
    } else {
        controls.audio_info.setStringValue(&ns(""));
    }
    controls.audio_info.setHidden(audio.is_none());
    controls
        .scene_section
        .setHidden(text.is_none() && audio.is_none());
}

fn audio_text(status: &CaptureStatus) -> Option<String> {
    return match status {
        CaptureStatus::Unavailable(_) | CaptureStatus::Failed(_) => {
            Some(tr("System sound for reactions is unavailable."))
        }
        CaptureStatus::Stopped | CaptureStatus::Running { .. } => None,
    };
}

fn scene_text(state: Option<&SceneUiState>) -> Option<String> {
    let state = state?;
    match state {
        SceneUiState::Loading => Some(tr("Loading the scene…")),
        SceneUiState::Ready { skipped, .. } => skipped_text(skipped),
        SceneUiState::Failed { reason } => match reason {
            SceneFailure::Load(message) => Some(trf(
                "The scene could not be loaded: %@",
                &[Arg::Text(message.clone())],
            )),
            SceneFailure::MissingShared { skipped } => {
                let mut text = tr("Wallpaper Engine shared files are missing.");
                if let Some(parts) = skipped_text(skipped) {
                    text.push('\n');
                    text.push_str(&parts);
                }
                Some(text)
            }
            SceneFailure::Crashed => Some(tr("The scene stopped unexpectedly.")),
            SceneFailure::DeviceLost => Some(tr("The graphics device was lost.")),
            SceneFailure::Timeout => Some(tr("The scene took too long to load.")),
        },
    }
}

fn skipped_text(skipped: &[String]) -> Option<String> {
    if skipped.is_empty() {
        return None;
    }
    return Some(trf("Not shown: %@", &[Arg::Text(skipped.join("\n"))]));
}
