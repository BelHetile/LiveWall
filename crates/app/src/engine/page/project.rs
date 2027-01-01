use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::rules::{self, directory_files, properties_payload_for_page};

const MAX_PROJECT: u64 = 32 * 1024 * 1024;

pub(super) struct PageProject {
    pub(super) root: PathBuf,
    pub(super) entry: PathBuf,
    pub(super) properties: Value,
    pub(super) language: &'static str,
}

pub(super) fn load_project(
    dir: &Path,
    overrides: &BTreeMap<String, Value>,
) -> Option<(PageProject, BTreeMap<String, Vec<String>>)> {
    let path = dir.join(scene::PROJECT);
    if fs::metadata(&path).ok()?.len() > MAX_PROJECT {
        return None;
    }
    let project: Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    let file = project.get("file")?.as_str()?;
    let entry = rules::entry_file(dir, file)?;
    let root = dir.canonicalize().ok()?;
    let properties = properties_payload_for_page(&project, overrides, &root);
    let mut directories: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(definitions) = project
        .pointer("/general/properties")
        .or_else(|| project.get("properties"))
        .and_then(Value::as_object)
    {
        for (key, definition) in definitions {
            let kind = definition
                .as_object()
                .and_then(|definition| definition.get("type"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !kind.eq_ignore_ascii_case("directory") {
                continue;
            }
            let chosen = overrides
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default();
            directories.insert(key.clone(), chosen_files(&root, chosen));
        }
    }
    return Some((
        PageProject {
            root,
            entry,
            properties,
            language: crate::i18n::we_language(),
        },
        directories,
    ));
}

pub(super) fn chosen_files(root: &Path, chosen: &str) -> Vec<String> {
    if !chosen.starts_with("files/") {
        return Vec::new();
    }
    return directory_files(root, chosen);
}
