use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSLineBreakMode, NSModalResponseOK, NSOpenPanel, NSTextField,
};
use objc2_core_foundation::CGFloat;
use serde_json::json;

use super::form::{Builder, Form, row, titles_of_rates};
use super::{CHECKBOX_INDENT, LISTEN, SCENE_RATE, SCENE_RATES, SettingsTarget, patch, with_panel};
use crate::app;
use crate::i18n::tr;
use crate::ui::{dialogs, ns};

const STATUS_WIDTH: CGFloat = 160.0;

pub(super) struct Scenes {
    files: Retained<NSTextField>,
}

fn status(mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&ns(""), mtm);
    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    label.setAllowsExpansionToolTips(true);
    label
        .widthAnchor()
        .constraintLessThanOrEqualToConstant(STATUS_WIDTH)
        .setActive(true);
    return label;
}

fn button(build: &Builder<SettingsTarget>, title: &str, action: Sel) -> Retained<NSButton> {
    let target: &AnyObject = &build.target;
    return unsafe {
        NSButton::buttonWithTitle_target_action(&ns(title), Some(target), Some(action), build.mtm)
    };
}

pub(super) fn rows(build: &mut Builder<SettingsTarget>, form: &mut Form) -> Scenes {
    let mtm = build.mtm;
    form.section(
        "Wallpaper Engine",
        &build.check(&tr("React to Sound"), LISTEN),
    );
    form.note(
        &tr("Visualizers move to what your Mac plays"),
        CHECKBOX_INDENT,
    );
    form.line(
        &tr("Frame Rate"),
        &build.choice(&titles_of_rates(&SCENE_RATES), SCENE_RATE),
    );
    let files = status(mtm);
    let choose = button(build, &tr("Choose Folder…"), sel!(chooseSceneFiles:));
    form.line(&tr("Scene Files"), &row(mtm, &[&files, &choose]));
    form.note(
        &tr("Shared shaders and textures from Wallpaper Engine"),
        0.0,
    );
    return Scenes { files };
}

impl Scenes {
    fn show(&self, ready: bool) {
        let files = if ready { tr("Ready") } else { tr("Missing") };
        self.files.setStringValue(&ns(&files));
    }
}

pub(super) fn refresh() {
    let Some(ready) = app::with(|app| app.scene_assets().is_dir()) else {
        return;
    };
    with_panel(|panel| panel.scenes.show(ready));
}

fn files_in(folder: &Path) -> Option<PathBuf> {
    return [folder.to_path_buf(), folder.join("assets")]
        .into_iter()
        .find(|folder| folder.join("shaders").is_dir() && folder.join("materials").is_dir());
}

pub(super) fn choose(mtm: MainThreadMarker) {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(path) = panel.URL().and_then(|url| url.path()) else {
        return;
    };
    match files_in(Path::new(&path.to_string())) {
        Some(folder) => patch(json!({ "scenes": { "assets_folder": folder } })),
        None => dialogs::notice(&tr("This folder has no Wallpaper Engine files.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_folder_and_its_assets_folder_both_work() {
        let root = tempfile::tempdir().expect("tempdir");
        let assets = root.path().join("assets");
        assert_eq!(files_in(root.path()), None);
        for name in ["shaders", "materials"] {
            std::fs::create_dir_all(assets.join(name)).expect("folder");
        }
        assert_eq!(files_in(root.path()), Some(assets.clone()));
        assert_eq!(files_in(&assets), Some(assets));
    }
}
