use std::collections::BTreeMap;

use proto::PropertyLink;
use serde_json::Value;

use crate::i18n;

use super::MAX_LABEL;

const MAX_TAG: usize = 2000;

#[derive(Debug, Clone)]
pub(super) struct Localization {
    maps: BTreeMap<String, BTreeMap<String, String>>,
}

impl Localization {
    pub(super) fn empty() -> Self {
        return Self {
            maps: BTreeMap::new(),
        };
    }

    pub(super) fn parse(project: &Value) -> Self {
        let Some(raw) = project
            .pointer("/general/localization")
            .or_else(|| project.get("localization"))
            .and_then(Value::as_object)
        else {
            return Self::empty();
        };
        let mut maps: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (locale, entries) in raw {
            let Some(entries) = entries.as_object() else {
                continue;
            };
            let normalized = locale.to_ascii_lowercase();
            let map = maps.entry(normalized).or_default();
            for (key, text) in entries {
                if let Some(text) = text.as_str() {
                    map.entry(key.clone()).or_insert_with(|| text.to_string());
                }
            }
        }
        return Self { maps };
    }

    fn lookup(&self, language: &str, key: &str) -> Option<&str> {
        let candidates: Vec<&str> = match language {
            "ru" => vec!["ru-ru", "ru"],
            "en" => vec!["en-us", "en"],
            other => vec![other],
        };
        return candidates
            .iter()
            .find_map(|locale| self.maps.get(*locale).and_then(|map| map.get(key)))
            .or_else(|| {
                self.maps
                    .get("en-us")
                    .or_else(|| self.maps.get("en"))
                    .and_then(|map| map.get(key))
            })
            .map(String::as_str);
    }
}

fn decode_entity(entity: &str) -> Option<String> {
    let lower = entity.to_ascii_lowercase();
    return match lower.as_str() {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" | "#39" => Some("'".to_string()),
        _ => {
            let code = lower
                .strip_prefix("#x")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    lower
                        .strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                })?;
            return char::from_u32(code).map(|ch| ch.to_string());
        }
    };
}

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(bare) = after.strip_prefix("nbsp") {
            out.push(' ');
            rest = bare.strip_prefix(';').unwrap_or(bare);
            continue;
        }
        let end = after.find(';').filter(|end| *end <= 10);
        let Some(end) = end else {
            out.push('&');
            rest = after;
            continue;
        };
        if let Some(decoded) = decode_entity(&after[..end]) {
            out.push_str(&decoded);
            rest = &after[end + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    return out;
}

fn strip_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let looks_like_tag = after
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '/' || ch == '!' || ch == '?');
        let end = looks_like_tag
            .then(|| after.find('>').filter(|end| *end <= MAX_TAG))
            .flatten();
        let Some(end) = end else {
            out.push('<');
            rest = after;
            continue;
        };
        let tag = after[..end].trim().trim_start_matches('/');
        let name: String = tag
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        let closing = after.starts_with('/');
        if matches!(
            name.as_str(),
            "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        ) || (closing
            && matches!(
                name.as_str(),
                "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            ))
        {
            out.push('\n');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    return out;
}

fn strip_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '\\' && index + 1 < chars.len() {
            out.push(chars[index + 1]);
            index += 2;
            continue;
        }
        if chars[index] == '[' {
            let close = chars[index + 1..]
                .iter()
                .position(|ch| *ch == ']')
                .map(|at| index + 1 + at);
            if let Some(close) = close
                && chars.get(close + 1) == Some(&'(')
                && let Some(paren) = chars[close + 2..]
                    .iter()
                    .position(|ch| *ch == ')')
                    .map(|at| close + 2 + at)
            {
                out.extend(&chars[index + 1..close]);
                index = paren + 1;
                continue;
            }
        }
        if (chars[index] == '*' || chars[index] == '~')
            && chars.get(index + 1) == Some(&chars[index])
        {
            index += 2;
            continue;
        }
        if chars[index] == '*' {
            index += 1;
            continue;
        }
        if chars[index] == '`' {
            index += 1;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    return out;
}

fn normalize_lines(input: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in input.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        let mut clean = String::new();
        let mut space = false;
        for ch in line.chars() {
            if ch == ' ' || ch == '\t' {
                space = true;
                continue;
            }
            if space && !clean.is_empty() {
                clean.push(' ');
            }
            space = false;
            clean.push(ch);
        }
        lines.push(clean);
    }
    while lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let joined = lines.join("\n");
    if joined.chars().count() <= MAX_LABEL {
        return joined;
    }
    return joined.chars().take(MAX_LABEL).collect();
}

pub(super) fn plain_text(raw: &str) -> String {
    let stripped = strip_tags(raw);
    let decoded = decode_entities(&stripped);
    let markdown = strip_markdown(&decoded);
    return normalize_lines(&markdown);
}

fn friendly(language: &str, english: &'static str, translated: String) -> String {
    if language == i18n::language() {
        return translated;
    }
    return i18n::tr_language(english, language);
}

fn english_name(raw: &str, language: &str) -> Option<String> {
    return match raw.trim().to_ascii_lowercase().as_str() {
        "ui_browse_properties_scheme_color"
        | "ui_browse_properties_schemecolor"
        | "schemecolor" => Some(friendly(language, "Scheme Color", i18n::tr("Scheme Color"))),
        "ui_browse_properties_alignment" => {
            Some(friendly(language, "Alignment", i18n::tr("Alignment")))
        }
        "ui_browse_properties_background_image" => Some(friendly(
            language,
            "Background Image",
            i18n::tr("Background Image"),
        )),
        "ui_browse_properties_blur" => Some(friendly(language, "Blur", i18n::tr("Blur"))),
        "ui_browse_properties_brightness" => {
            Some(friendly(language, "Brightness", i18n::tr("Brightness")))
        }
        "ui_browse_properties_color" => Some(friendly(language, "Color", i18n::tr("Color"))),
        "ui_browse_properties_contrast" => {
            Some(friendly(language, "Contrast", i18n::tr("Contrast")))
        }
        "ui_browse_properties_opacity" => Some(friendly(language, "Opacity", i18n::tr("Opacity"))),
        "ui_browse_properties_playback_rate" => Some(friendly(
            language,
            "Playback Rate",
            i18n::tr("Playback Rate"),
        )),
        "ui_browse_properties_rotation" => {
            Some(friendly(language, "Rotation", i18n::tr("Rotation")))
        }
        "ui_browse_properties_scale" => Some(friendly(language, "Scale", i18n::tr("Scale"))),
        "ui_browse_properties_size" => Some(friendly(language, "Size", i18n::tr("Size"))),
        "ui_browse_properties_speed" => Some(friendly(language, "Speed", i18n::tr("Speed"))),
        "ui_browse_properties_volume" => Some(friendly(language, "Volume", i18n::tr("Volume"))),
        _ => None,
    };
}

fn prettify(raw: &str) -> String {
    let stripped = raw
        .strip_prefix("ui_browse_properties_")
        .or_else(|| raw.strip_prefix("ui_"));
    let Some(stripped) = stripped else {
        if raw.contains(' ') || !raw.contains('_') {
            return raw.to_string();
        }
        return prettify_words(raw);
    };
    return prettify_words(stripped);
}

fn prettify_words(raw: &str) -> String {
    let words = raw.split(['_', '-', ' ']).filter(|word| !word.is_empty());
    let mut out: Vec<String> = Vec::new();
    for word in words {
        let lower = word.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "bgm" | "css" | "fps" | "hdr" | "html" | "rgb" | "rgba" | "ui" | "url" | "wpe"
        ) {
            out.push(lower.to_ascii_uppercase());
            continue;
        }
        let mut chars = word.chars();
        let Some(first) = chars.next() else {
            continue;
        };
        let mut word = first.to_uppercase().collect::<String>();
        let rest: String = chars.collect();
        if rest.chars().any(char::is_uppercase) {
            word.push_str(&rest);
        } else {
            word.push_str(&rest.to_ascii_lowercase());
        }
        out.push(word);
    }
    if out.is_empty() {
        return raw.to_string();
    }
    return out.join(" ");
}

fn localized<'a>(raw: &str, localization: &'a Localization, language: &str) -> Option<&'a str> {
    return [plain_text(raw).as_str(), raw.trim()]
        .into_iter()
        .filter_map(|key| localization.lookup(language, key))
        .find(|text| !plain_text(text).is_empty());
}

pub(super) fn links(raw: &str, localization: &Localization, language: &str) -> Vec<PropertyLink> {
    let source = localized(raw, localization, language).unwrap_or(raw);
    return html_links(source)
        .into_iter()
        .chain(markdown_links(source))
        .map(|(text, url)| PropertyLink {
            text: plain_text(text),
            url: decode_entities(url.trim()),
        })
        .filter(|link| !link.text.is_empty() && is_web_url(&link.url))
        .collect();
}

pub(super) fn is_web_url(url: &str) -> bool {
    return url.starts_with("https://") || url.starts_with("http://");
}

pub(super) fn help(raw: &str, localization: &Localization, language: &str) -> Option<String> {
    let source = localized(raw, localization, language).unwrap_or(raw);
    let tips: Vec<String> = tags(source, "abbr")
        .filter_map(|(tag, _)| attribute(tag, "title"))
        .map(plain_text)
        .filter(|tip| !tip.is_empty())
        .collect();
    return (!tips.is_empty()).then(|| tips.join("\n\n"));
}

fn html_links(source: &str) -> Vec<(&str, &str)> {
    return tags(source, "a")
        .filter_map(|(tag, inner)| return Some((inner, attribute(tag, "href")?)))
        .collect();
}

fn tags<'a>(source: &'a str, name: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let lower = source.to_ascii_lowercase();
    let open = format!("<{name} ");
    let close = format!("</{name}");
    let starts: Vec<usize> = lower.match_indices(&open).map(|(at, _)| at).collect();
    return starts.into_iter().filter_map(move |start| {
        let end = start + lower[start..].find('>')?;
        let close = lower[end..]
            .find(&close)
            .map_or(source.len(), |at| end + at);
        return Some((&source[start..end], &source[end + 1..close]));
    });
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("{name}=");
    let value = &tag[tag.to_ascii_lowercase().find(&key)? + key.len()..];
    return match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next(),
        _ => value.split_whitespace().next(),
    };
}

fn markdown_links(source: &str) -> Vec<(&str, &str)> {
    return source
        .match_indices("](")
        .filter_map(|(middle, _)| {
            let start = source[..middle].rfind('[')? + 1;
            let url = source[middle + 2..].split_once(')')?.0;
            return Some((&source[start..middle], url));
        })
        .collect();
}

pub(super) fn display_text(
    raw: &str,
    fallback_key: &str,
    localization: &Localization,
    language: &str,
) -> String {
    let raw = if raw.trim().is_empty() {
        fallback_key
    } else {
        raw
    };
    let cleaned = plain_text(raw);
    let raw_cleaned = raw.trim();
    if let Some(localized) = localized(raw, localization, language) {
        return plain_text(localized);
    }
    if let Some(name) = english_name(&cleaned, language) {
        return name;
    }
    if let Some(name) = english_name(raw_cleaned, language) {
        return name;
    }
    let pretty = prettify(&cleaned);
    if pretty != cleaned {
        return pretty;
    }
    return cleaned;
}
