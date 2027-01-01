use std::path::{Path, PathBuf};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSLineBreakMode, NSModalResponseOK, NSOpenPanel, NSTextField,
};
use objc2_core_foundation::CGFloat;
use serde_json::json;

use super::form::{Builder, Form, row, titles_of_rates};
use super::{
    CHECKBOX_INDENT, LISTEN, SCENE_RATE, SCENE_RATES, SettingsTarget, patch, sync, visible,
    with_panel,
};
use crate::app;
use crate::i18n::tr;
use crate::ui::workshop::{self, Command, DownloadChange, Event};
use crate::ui::{dialogs, ns, submit};

const STATUS_WIDTH: CGFloat = 160.0;

pub(super) struct Scenes {
    files: Retained<NSTextField>,
    get: Retained<NSButton>,
    account: Retained<NSTextField>,
    sign_out: Retained<NSButton>,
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
    let get = button(build, &tr("Download"), sel!(downloadSceneFiles:));
    let choose = button(build, &tr("Choose Folder…"), sel!(chooseSceneFiles:));
    form.line(&tr("Scene Files"), &row(mtm, &[&files, &get, &choose]));
    form.note(
        &tr("Shared shaders and textures from Wallpaper Engine"),
        0.0,
    );
    let account = status(mtm);
    let sign_out = button(build, &tr("Sign Out"), sel!(signOutOfSteam:));
    form.line(&tr("Steam Account"), &row(mtm, &[&account, &sign_out]));
    return Scenes {
        files,
        get,
        account,
        sign_out,
    };
}

impl Scenes {
    fn show(&self, ready: bool, downloading: bool, account: Option<&str>) {
        let files = if downloading {
            tr("Downloading…")
        } else if ready {
            tr("Ready")
        } else {
            tr("Missing")
        };
        self.files.setStringValue(&ns(&files));
        self.get.setHidden(ready || downloading);
        let name = account.map_or_else(|| tr("Not signed in"), str::to_string);
        self.account.setStringValue(&ns(&name));
        self.sign_out.setHidden(account.is_none());
    }
}

pub(super) fn refresh() {
    let Some((ready, downloading, account)) = app::with(|app| {
        return (
            app.scene_assets().is_dir(),
            app.workshop_snapshot().1.is_some(),
            app.steam_account().map(str::to_string),
        );
    }) else {
        return;
    };
    with_panel(|panel| panel.scenes.show(ready, downloading, account.as_deref()));
}

pub(crate) fn shop_changed(event: &Event) {
    if !visible() {
        return;
    }
    if let Event::Assets {
        change: DownloadChange::Failed(failure),
    } = event
        && !workshop::is_open()
    {
        workshop::notice(failure.text());
    }
    if matches!(
        event,
        Event::Assets { .. } | Event::Account(_) | Event::SignedIn(_)
    ) {
        DispatchQueue::main().exec_async(refresh);
    }
}

pub(super) fn command(command: Command) {
    submit(move |app| {
        app.workshop_command(command);
        return None;
    });
    DispatchQueue::main().exec_async(sync);
}

pub(super) fn download() {
    patch(json!({ "scenes": { "assets_folder": null } }));
    submit(|app| {
        if !app.scene_assets().is_dir() {
            app.workshop_command(Command::DownloadAssets);
        }
        return None;
    });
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
