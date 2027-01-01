#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SceneFailure {
    Load(String),
    MissingShared { skipped: Vec<String> },
    Crashed,
    DeviceLost,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SceneUiState {
    Loading,
    Ready {
        static_scene: bool,
        skipped: Vec<String>,
    },
    Failed {
        reason: SceneFailure,
    },
}

impl SceneUiState {
    pub fn is_loading(&self) -> bool {
        return matches!(self, Self::Loading);
    }
}

fn clean_parts(parts: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in parts {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    return out;
}

fn is_missing_shared_part(part: &str) -> bool {
    return part.contains("effect.json not found")
        || part.contains("missing material")
        || part.contains("missing shader")
        || part.contains("missing include");
}

pub fn check_load(
    skipped: Vec<String>,
    fallback_shaders: usize,
    shared_available: bool,
) -> Result<Vec<String>, SceneFailure> {
    let skipped = clean_parts(skipped);
    let needs_shared =
        fallback_shaders > 0 || skipped.iter().any(|part| is_missing_shared_part(part));
    if needs_shared && !shared_available {
        return Err(SceneFailure::MissingShared { skipped });
    }
    return Ok(skipped);
}

#[cfg(test)]
mod tests {
    use super::*;

    const MISSING_EFFECT: &str = "layer: `effects/blur/effect.json` (effect.json not found)";

    fn parts(names: &[&str]) -> Vec<String> {
        return names.iter().map(|name| (*name).to_string()).collect();
    }

    #[test]
    fn a_clean_load_is_ready() {
        assert_eq!(check_load(Vec::new(), 0, false), Ok(Vec::new()));
    }

    #[test]
    fn skipped_parts_are_kept_and_deduplicated() {
        let skipped = parts(&["[1] missing model", " [2] text ", "[1] missing model", ""]);
        assert_eq!(
            check_load(skipped, 0, true),
            Ok(parts(&["[1] missing model", "[2] text"]))
        );
    }

    #[test]
    fn missing_shared_files_need_shared_assets() {
        let skipped = parts(&[MISSING_EFFECT]);
        assert_eq!(
            check_load(skipped.clone(), 0, false),
            Err(SceneFailure::MissingShared { skipped })
        );
    }

    #[test]
    fn fallback_shaders_without_shared_assets_are_missing_files() {
        assert!(check_load(Vec::new(), 2, false).is_err());
    }

    #[test]
    fn available_shared_assets_keep_the_scene_playing() {
        assert!(check_load(parts(&[MISSING_EFFECT]), 1, true).is_ok());
    }

    #[test]
    fn unrelated_skips_do_not_need_shared_assets() {
        assert!(check_load(parts(&["[3] \"hat\" (missing model path)"]), 0, false).is_ok());
    }
}
