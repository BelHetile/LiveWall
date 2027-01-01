use crate::i18n::{self, Arg, tr, trf};
use crate::model::ItemKind;
use crate::ui::state::duration;
use crate::ui::view::Item;

pub fn kind_name(kind: ItemKind) -> &'static str {
    return match kind {
        ItemKind::Video => i18n::key("Video"),
        ItemKind::Gif => i18n::key("GIF"),
        ItemKind::Image => i18n::key("Image"),
        ItemKind::Scene => i18n::key("Scene"),
        ItemKind::Web => i18n::key("Web Page"),
    };
}

pub fn resolution(item: &Item) -> Option<String> {
    let short = item.width.min(item.height);
    return match short {
        0 => None,
        2160.. => Some("4K".to_string()),
        1440.. => Some("1440p".to_string()),
        1080.. => Some("1080p".to_string()),
        720.. => Some("720p".to_string()),
        _ => Some(format!("{}×{}", item.width, item.height)),
    };
}

pub(super) fn parse_time(text: &str) -> Option<f64> {
    return text
        .split(':')
        .try_fold(0.0, |total, part| {
            return part
                .trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .map(|value| total * 60.0 + value);
        })
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0);
}

pub(super) fn facts(item: &Item) -> (String, String) {
    let mut primary = vec![tr(kind_name(item.kind))];
    if item.width > 0 {
        let size = format!("{} × {}", item.width, item.height);
        primary.push(
            match resolution(item).filter(|short| short.ends_with('p') || short == "4K") {
                Some(short) => format!("{size} ({short})"),
                None => size,
            },
        );
    }
    if item.kind == ItemKind::Video && item.duration > 0.0 {
        primary.push(duration(item.duration));
    }
    let mut secondary: Vec<String> = Vec::new();
    secondary.extend(
        item.codec
            .as_ref()
            .map(|codec| match codec.to_lowercase().as_str() {
                "hvc1" | "hev1" | "hevc" => "HEVC".to_string(),
                "avc1" | "avc3" | "h264" => "H.264".to_string(),
                other => other.to_uppercase(),
            }),
    );
    if item.fps > 0.0 {
        secondary.push(format!("{:.0} fps", item.fps));
    }
    secondary.push(i18n::bytes(i64::try_from(item.bytes).unwrap_or(i64::MAX)));
    secondary.push(trf("Added %@", &[Arg::Text(i18n::date(item.added))]));
    return (primary.join(" · "), secondary.join(" · "));
}
