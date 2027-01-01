use std::fs;
use std::path::{Path, PathBuf};

use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
use objc2_foundation::NSArray;
use objc2_uniform_type_identifiers::{UTTypeImage, UTTypeMovie};

use crate::i18n::{Arg, tr, trf};
use crate::model::ItemId;
use crate::ui::{later, notice, ns};

const MAX_TEXTURE: usize = 8192;
const MAX_COPY_FILES: usize = 512;
const MAX_COPY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_COPY_DEPTH: usize = 8;

#[derive(Clone)]
pub(super) enum Pick {
    File(String),
    Folder,
    Texture,
}

pub(crate) struct ChooseRequest {
    pub(super) item: ItemId,
    pub(super) name: String,
    pub(super) pick: Pick,
    pub(super) item_dir: PathBuf,
}

pub(crate) fn choose(request: ChooseRequest) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let ChooseRequest {
        item,
        name,
        pick,
        item_dir,
    } = request;
    let directory = matches!(pick, Pick::Folder);
    let kind = match &pick {
        Pick::File(kind) => kind.as_str(),
        Pick::Folder => "",
        Pick::Texture => "image",
    };
    let title = match kind {
        "image" => tr("Choose Image"),
        _ if directory => tr("Choose Folder"),
        _ => tr("Choose File"),
    };
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(!directory);
    panel.setCanChooseDirectories(directory);
    panel.setAllowsMultipleSelection(false);
    panel.setPrompt(Some(&ns(&title)));
    match kind {
        "image" => {
            let types = unsafe { [UTTypeImage] };
            panel.setAllowedContentTypes(&NSArray::from_slice(&types));
        }
        "video" => {
            let types = unsafe { [UTTypeMovie] };
            panel.setAllowedContentTypes(&NSArray::from_slice(&types));
        }
        _ => {}
    }
    let chosen = panel.clone();
    crate::ui::dialogs::panel_sheet(&panel, move |response| {
        if response != NSModalResponseOK {
            return;
        }
        let Some(source) = chosen
            .URL()
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()))
        else {
            return;
        };
        let name = name.clone();
        let item_dir = item_dir.clone();
        let pick = pick.clone();
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInitiated,
        ));
        queue.exec_async(move || {
            let result = match pick {
                Pick::File(_) => copy_file(&item_dir, &source),
                Pick::Folder => copy_directory(&item_dir, &source),
                Pick::Texture => write_texture(&item_dir, &source),
            };
            later(move |ui, _| {
                let relative = match result {
                    Ok(relative) => relative,
                    Err(message) => {
                        notice(trf("Couldn’t add the file: %@", &[Arg::Text(message)]));
                        return;
                    }
                };
                ui.inspector
                    .property_chosen(&mut ui.library, item, &name, &relative);
            });
        });
    });
}

fn safe_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return None;
    }
    return Some(name.to_string());
}

fn free_name(dir: &Path, name: &str, directory: bool) -> String {
    if fs::symlink_metadata(dir.join(name)).is_err() {
        return name.to_string();
    }
    let path = Path::new(name);
    let (stem, extension) = if directory {
        (name.to_string(), None)
    } else {
        (
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(name)
                .to_string(),
            path.extension()
                .and_then(|extension| extension.to_str())
                .map(ToString::to_string),
        )
    };
    let mut index = 2_u64;
    loop {
        let candidate = match &extension {
            Some(extension) => format!("{stem}-{index}.{extension}"),
            None => format!("{stem}-{index}"),
        };
        if fs::symlink_metadata(dir.join(&candidate)).is_err() {
            return candidate;
        }
        index += 1;
    }
}

fn copy_file(item_dir: &Path, source: &Path) -> Result<String, String> {
    let name = safe_name(source).ok_or_else(|| tr("The file has no usable name"))?;
    let dir = item_dir.join("files");
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let existing = dir.join(&name);
    let same = source == existing
        || fs::canonicalize(source)
            .ok()
            .is_some_and(|source| fs::canonicalize(&existing).ok() == Some(source));
    let name = if same {
        name
    } else {
        free_name(&dir, &name, false)
    };
    let destination = dir.join(&name);
    if !same {
        fs::copy(source, &destination).map_err(|error| error.to_string())?;
    }
    return Ok(format!("files/{name}"));
}

fn write_texture(item_dir: &Path, source: &Path) -> Result<String, String> {
    let name = safe_name(&source.with_extension("png"))
        .ok_or_else(|| tr("The file has no usable name"))?;
    let dir = item_dir.join("files");
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let name = free_name(&dir, &name, false);
    crate::media::orient::write_png(source, &dir.join(&name), MAX_TEXTURE)?;
    return Ok(format!("files/{name}"));
}

fn copy_tree(
    source: &Path,
    destination: &Path,
    count: &mut usize,
    bytes: &mut u64,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_COPY_DEPTH {
        return Err(trf(
            "The folder is nested more than %ld levels deep.",
            &[Arg::Int(i64::try_from(MAX_COPY_DEPTH).unwrap_or(i64::MAX))],
        ));
    }
    let entries = fs::read_dir(source).map_err(|error| error.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let target = destination.join(&name);
        if kind.is_dir() {
            fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            copy_tree(&path, &target, count, bytes, depth + 1)?;
        } else if kind.is_file() {
            if *count >= MAX_COPY_FILES {
                return Err(trf(
                    "The folder has more than %ld files.",
                    &[Arg::Int(i64::try_from(MAX_COPY_FILES).unwrap_or(i64::MAX))],
                ));
            }
            let len = entry.metadata().map_or(0, |meta| meta.len());
            if *bytes + len > MAX_COPY_BYTES {
                return Err(trf(
                    "The folder is larger than %@.",
                    &[Arg::Text(crate::i18n::bytes(
                        i64::try_from(MAX_COPY_BYTES).unwrap_or(i64::MAX),
                    ))],
                ));
            }
            fs::create_dir_all(destination).map_err(|error| error.to_string())?;
            fs::copy(&path, &target).map_err(|error| error.to_string())?;
            *count += 1;
            *bytes += len;
        }
    }
    return Ok(());
}

fn copy_directory(item_dir: &Path, source: &Path) -> Result<String, String> {
    let name = safe_name(source).ok_or_else(|| tr("The folder has no usable name"))?;
    let root = item_dir.join("files");
    let name = free_name(&root, &name, true);
    let destination = root.join(&name);
    fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
    let mut count = 0usize;
    let mut bytes = 0u64;
    let copied = copy_tree(source, &destination, &mut count, &mut bytes, 0).and_then(|()| {
        return if count == 0 {
            Err(tr("The folder has no files"))
        } else {
            Ok(())
        };
    });
    if let Err(message) = copied {
        fs::remove_dir_all(&destination).map_err(|error| error.to_string())?;
        return Err(message);
    }
    return Ok(format!("files/{name}"));
}
