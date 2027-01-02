use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use plist::Value;

use crate::model::Language;

const EN_STRINGSDICT: &[u8] = include_bytes!("../../../resources/en.lproj/Localizable.stringsdict");
const RU_STRINGS: &[u8] = include_bytes!("../../../resources/ru.lproj/Localizable.strings");
const RU_STRINGSDICT: &[u8] = include_bytes!("../../../resources/ru.lproj/Localizable.stringsdict");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Int(i64),
    Text(String),
}

struct PluralEntry {
    format: String,
    variables: BTreeMap<String, BTreeMap<String, String>>,
}

pub struct Strings {
    language: Language,
    table: BTreeMap<String, String>,
    plurals: BTreeMap<String, PluralEntry>,
}

impl Strings {
    pub fn new(language: Language) -> Self {
        return match language {
            Language::En => Self { language, table: BTreeMap::new(), plurals: parse_stringsdict(EN_STRINGSDICT) },
            Language::Ru => {
                Self { language, table: parse_strings(RU_STRINGS), plurals: parse_stringsdict(RU_STRINGSDICT) }
            }
        };
    }

    pub fn get(&self, key: &str) -> String {
        return self.table.get(key).cloned().unwrap_or_else(|| key.to_string());
    }

    pub fn format(&self, key: &str, args: &[Arg]) -> String {
        return substitute(&self.get(key), args);
    }

    pub fn plural(&self, key: &str, count: i64, args: &[Arg]) -> String {
        let mut all = Vec::with_capacity(args.len() + 1);
        all.push(Arg::Int(count));
        all.extend_from_slice(args);
        let Some(entry) = self.plurals.get(key) else {
            return self.format(key, &all);
        };
        let category = plural_category(self.language, count);
        let mut resolved = entry.format.clone();
        for (name, rules) in &entry.variables {
            let variant = rules
                .get(category)
                .or_else(|| rules.get("other"))
                .or_else(|| rules.get("many"))
                .or_else(|| rules.get("few"))
                .map_or("", String::as_str);
            resolved = resolved.replace(&format!("%#@{name}@"), variant);
        }
        return substitute(&resolved, &all);
    }
}

static ENGLISH: OnceLock<Strings> = OnceLock::new();
static RUSSIAN: OnceLock<Strings> = OnceLock::new();
static ACTIVE: AtomicU8 = AtomicU8::new(0);

pub fn table(language: Language) -> &'static Strings {
    let cell = match language {
        Language::En => &ENGLISH,
        Language::Ru => &RUSSIAN,
    };
    return cell.get_or_init(|| Strings::new(language));
}

pub fn set_active(language: Language) {
    ACTIVE.store(
        match language {
            Language::En => 0,
            Language::Ru => 1,
        },
        Ordering::SeqCst,
    );
}

pub fn active() -> Language {
    return if ACTIVE.load(Ordering::SeqCst) == 1 { Language::Ru } else { Language::En };
}

pub fn code() -> &'static str {
    return match active() {
        Language::En => "en",
        Language::Ru => "ru",
    };
}

pub fn tr(key: &str) -> String {
    return table(active()).get(key);
}

pub fn trf(key: &str, args: &[Arg]) -> String {
    return table(active()).format(key, args);
}

pub fn trp(key: &str, count: i64, args: &[Arg]) -> String {
    return table(active()).plural(key, count, args);
}

/// What macOS often says about a file.
const FILE_ERRORS: [&str; 8] = [
    "Device not configured",
    "Input/output error",
    "No space left on device",
    "No such file or directory",
    "Operation not permitted",
    "Operation timed out",
    "Permission denied",
    "Read-only file system",
];

/// What went wrong somewhere below the windows. Any other detail after a colon stays as it is.
pub fn tr_error(message: &str) -> String {
    error_text(table(active()), message)
}

fn error_text(strings: &Strings, message: &str) -> String {
    let message = without_number(message);
    if let Some(whole) = known_error(strings, message) {
        return whole;
    }
    if let Some((head, detail)) = message.split_once(": ")
        && let Some(prefix) = known_error(strings, head)
    {
        let detail = if FILE_ERRORS.contains(&detail) { strings.get(detail) } else { detail.to_string() };
        return format!("{prefix}: {detail}");
    }
    message.to_string()
}

/// Rust puts the number of an error of macOS at its end: "No space left on device (os error 28)".
fn without_number(message: &str) -> &str {
    let Some((reason, number)) = message.strip_suffix(')').and_then(|rest| rest.rsplit_once(" (os error ")) else {
        return message;
    };
    return if number.parse::<i32>().is_ok() { reason } else { message };
}

/// A text of the table, also one with a name in it: “project.json” is missing.
fn known_error(strings: &Strings, message: &str) -> Option<String> {
    if let Some(whole) = strings.table.get(message) {
        return Some(whole.clone());
    }
    let (before, rest) = message.split_once('“')?;
    let (name, after) = rest.split_once('”')?;
    let pattern = strings.table.get(&format!("{before}“%@”{after}"))?;
    return Some(substitute(pattern, &[Arg::Text(name.to_string())]));
}

/// A number with a fraction, the way the language writes it.
pub fn decimal(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    return if active() == Language::Ru { text.replace('.', ",") } else { text };
}

/// The day something happened, in the time zone of the Mac.
pub fn date(stamp: jiff::Timestamp) -> String {
    return day(stamp.to_zoned(jiff::tz::TimeZone::system()).date(), active());
}

fn day(date: jiff::civil::Date, language: Language) -> String {
    let format = match language {
        Language::En => "%b %-d, %Y",
        Language::Ru => "%-d.%m.%Y",
    };
    return date.strftime(format).to_string();
}

pub fn text(value: impl Into<String>) -> Arg {
    return Arg::Text(value.into());
}

pub fn select_language(setting: Option<Language>, preferred: &[String]) -> Language {
    if let Some(language) = setting {
        return language;
    }
    for tag in preferred {
        if let Some(language) = supported(tag) {
            return language;
        }
    }
    return Language::En;
}

pub fn supported(tag: &str) -> Option<Language> {
    let lower = tag.to_lowercase();
    let primary = lower.split(['-', '_']).next().unwrap_or("");
    return match primary {
        "en" => Some(Language::En),
        "ru" => Some(Language::Ru),
        _ => None,
    };
}

pub fn plural_category(language: Language, count: i64) -> &'static str {
    return match language {
        Language::En => {
            if count == 1 {
                "one"
            } else {
                "other"
            }
        }
        Language::Ru => {
            let value = count.unsigned_abs();
            let last_two = value % 100;
            let last = value % 10;
            if last == 1 && last_two != 11 {
                "one"
            } else if (2..=4).contains(&last) && !(12..=14).contains(&last_two) {
                "few"
            } else {
                "many"
            }
        }
    };
}

pub fn substitute(template: &str, args: &[Arg]) -> String {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut index = 0;
    let mut cursor = 0;
    while index < chars.len() {
        if chars[index] != '%' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        if chars.get(index + 1) == Some(&'%') {
            out.push('%');
            index += 2;
            continue;
        }
        let start = index;
        let mut scan = index + 1;
        let digits = scan;
        while scan < chars.len() && chars[scan].is_ascii_digit() {
            scan += 1;
        }
        let position = if scan > digits && chars.get(scan) == Some(&'$') {
            scan += 1;
            chars[digits..scan - 1].iter().collect::<String>().parse::<usize>().ok()
        } else {
            scan = digits;
            None
        };
        while chars.get(scan).is_some_and(|character| matches!(character, 'l' | 'h' | 'z' | 'q')) {
            scan += 1;
        }
        let Some(specifier) = chars.get(scan).copied() else {
            out.extend(&chars[start..]);
            break;
        };
        let take = |cursor: &mut usize| -> Option<&Arg> {
            return position.map_or_else(
                || {
                    let at = *cursor;
                    *cursor += 1;
                    args.get(at)
                },
                |number| number.checked_sub(1).and_then(|at| args.get(at)),
            );
        };
        let rendered = match specifier {
            'd' | 'i' | 'u' => take(&mut cursor).map(|arg| match arg {
                Arg::Int(value) => value.to_string(),
                Arg::Text(text) => text.clone(),
            }),
            '@' | 's' => take(&mut cursor).map(|arg| match arg {
                Arg::Text(text) => text.clone(),
                Arg::Int(value) => value.to_string(),
            }),
            _ => None,
        };
        if let Some(value) = rendered {
            out.push_str(&value);
            index = scan + 1;
        } else {
            out.push('%');
            index = start + 1;
        }
    }
    return out;
}

fn parse_strings(bytes: &[u8]) -> BTreeMap<String, String> {
    return plist::from_bytes(bytes).unwrap_or_default();
}

fn parse_stringsdict(bytes: &[u8]) -> BTreeMap<String, PluralEntry> {
    let Ok(value) = plist::from_bytes::<Value>(bytes) else { return BTreeMap::new() };
    let Some(root) = value.as_dictionary() else { return BTreeMap::new() };
    let mut plurals = BTreeMap::new();
    for (key, entry) in root {
        let Some(entry) = entry.as_dictionary() else { continue };
        let format = entry.get("NSStringLocalizedFormatKey").and_then(Value::as_string).unwrap_or_default();
        let mut variables = BTreeMap::new();
        for (name, variable) in entry {
            let Some(variable) = variable.as_dictionary() else { continue };
            if !variable.contains_key("NSStringFormatSpecTypeKey") {
                continue;
            }
            let mut rules = BTreeMap::new();
            for (category, variant) in variable {
                if let Some(variant) = variant.as_string() {
                    rules.insert(category.clone(), variant.to_string());
                }
            }
            variables.insert(name.clone(), rules);
        }
        plurals.insert(key.clone(), PluralEntry { format: format.to_string(), variables });
    }
    return plurals;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_known_part_of_an_error_is_translated() {
        let russian = table(Language::Ru);
        assert_ne!(russian.get("cannot import file"), "cannot import file");
        let head = russian.get("cannot import file");
        assert_ne!(russian.get("Cancel"), "Cancel");
        assert_eq!(error_text(russian, "cannot import file: Cancel"), format!("{head}: Cancel"));
        assert_eq!(error_text(russian, "cannot import file: No space left: 28"), format!("{head}: No space left: 28"));
        assert_eq!(error_text(russian, "unknown: Cancel"), "unknown: Cancel");
        assert_eq!(error_text(russian, "App rule: %@"), russian.get("App rule: %@"));
        assert_eq!(error_text(table(Language::En), "no colon"), "no colon");
    }

    #[test]
    fn errors_of_macos_lose_their_number_and_speak_the_language() {
        let (english, russian) = (table(Language::En), table(Language::Ru));
        let full = std::io::Error::from_raw_os_error(28).to_string();
        assert!(full.ends_with(" (os error 28)"), "{full}");
        assert_eq!(error_text(english, &full), "No space left on device");
        assert_eq!(error_text(russian, &full), russian.get("No space left on device"));
        let message = format!("cannot import file: {full}");
        assert_eq!(error_text(english, &message), "cannot import file: No space left on device");
        let (head, detail) = (russian.get("cannot import file"), russian.get("No space left on device"));
        assert_eq!(error_text(russian, &message), format!("{head}: {detail}"));
        for error in FILE_ERRORS {
            assert_ne!(russian.get(error), error);
        }
        assert_eq!(error_text(english, "odd (os error x)"), "odd (os error x)");
    }

    #[test]
    fn a_name_inside_an_error_is_kept() {
        let russian = table(Language::Ru);
        let missing = error_text(russian, "“scene.json” is missing");
        assert_eq!(missing, russian.format("“%@” is missing", &[text("scene.json")]));
        assert!(missing.contains("scene.json") && !missing.contains("missing"));
        let damaged = error_text(russian, "“project.json” is damaged: expected value at line 1 column 1");
        assert!(damaged.contains("project.json") && damaged.ends_with(": expected value at line 1 column 1"));
        assert!(!damaged.contains("damaged"));
        assert_eq!(error_text(russian, "“a” is unknown"), "“a” is unknown");
    }

    #[test]
    fn a_date_is_written_the_way_of_the_language() {
        let date = jiff::civil::date(2027, 1, 2);
        assert_eq!(day(date, Language::En), "Jan 2, 2027");
        assert_eq!(day(date, Language::Ru), "2.01.2027");
    }

    #[test]
    fn russian_plural_categories_follow_cldr() {
        let cases = [
            (0, "many"),
            (1, "one"),
            (2, "few"),
            (5, "many"),
            (11, "many"),
            (12, "many"),
            (14, "many"),
            (21, "one"),
            (22, "few"),
            (25, "many"),
            (101, "one"),
            (111, "many"),
        ];
        for (count, expected) in cases {
            assert_eq!(plural_category(Language::Ru, count), expected, "ru count {count}");
        }
    }

    #[test]
    fn english_plural_category_is_one_or_other() {
        assert_eq!(plural_category(Language::En, 1), "one");
        for count in [0, 2, 5, 21, 101] {
            assert_eq!(plural_category(Language::En, count), "other");
        }
    }

    #[test]
    fn substitution_handles_positional_and_integer_specifiers() {
        assert_eq!(
            substitute(
                "%1$@ is already used by %2$@. Press another combination.",
                &[Arg::Text("⌃⌥⌘→".into()), Arg::Text("Spotlight".into())]
            ),
            "⌃⌥⌘→ is already used by Spotlight. Press another combination."
        );
        assert_eq!(substitute("%ld file(s)", &[Arg::Int(3)]), "3 file(s)");
        assert_eq!(substitute("100%% %@", &[Arg::Text("done".into())]), "100% done");
    }

    #[test]
    fn missing_arguments_leave_the_specifier_visible() {
        assert_eq!(substitute("%@ and %@", &[Arg::Text("a".into())]), "a and %@");
    }

    #[test]
    fn russian_strings_load_from_the_embedded_resource() {
        let strings = Strings::new(Language::Ru);
        assert_eq!(strings.get("Pause"), "Пауза");
        assert_eq!(strings.get("Quit LiveWall"), "Завершить LiveWall");
        assert_eq!(strings.get("Spotlight"), "Spotlight");
        assert_eq!(strings.get("Nope, no such key"), "Nope, no such key");
    }

    #[test]
    fn russian_plurals_use_the_stringsdict_rules() {
        let strings = Strings::new(Language::Ru);

        assert_eq!(strings.plural("%ld icon(s) · right-click to remove", 1, &[]), "1 иконка · удалить — правый клик");
        assert_eq!(strings.plural("%ld icon(s) · right-click to remove", 3, &[]), "3 иконки · удалить — правый клик");
        assert_eq!(strings.plural("%ld icon(s) · right-click to remove", 5, &[]), "5 иконок · удалить — правый клик");
    }

    #[test]
    fn english_plurals_fall_back_to_the_key_with_the_count() {
        let strings = Strings::new(Language::En);
        assert_eq!(strings.plural("%ld icon(s) · right-click to remove", 1, &[]), "1 icon · right-click to remove");
        assert_eq!(strings.plural("%ld icon(s) · right-click to remove", 4, &[]), "4 icons · right-click to remove");
    }

    #[test]
    fn english_lookup_returns_the_key() {
        let strings = Strings::new(Language::En);
        assert_eq!(strings.get("Pause"), "Pause");
    }

    #[test]
    fn language_selection_prefers_the_setting_then_the_system() {
        assert_eq!(select_language(Some(Language::Ru), &["en-US".into()]), Language::Ru);
        assert_eq!(select_language(None, &["fr-FR".into(), "ru-RU".into()]), Language::Ru);
        assert_eq!(select_language(None, &["fr-FR".into()]), Language::En);
        assert_eq!(select_language(None, &[]), Language::En);
    }

    const UI_SOURCES: &[(&str, &str)] = &[
        ("app.rs", include_str!("app.rs")),
        ("app/playlists.rs", include_str!("app/playlists.rs")),
        ("import/reference.rs", include_str!("import/reference.rs")),
        ("app/storage_control.rs", include_str!("app/storage_control.rs")),
        ("app/references.rs", include_str!("app/references.rs")),
        ("menu.rs", include_str!("menu.rs")),
        ("opening.rs", include_str!("opening.rs")),
        ("steam.rs", include_str!("steam.rs")),
        ("ui/actions.rs", include_str!("ui/actions.rs")),
        ("ui/direct_assignment.rs", include_str!("ui/direct_assignment.rs")),
        ("app/direct_assignment.rs", include_str!("app/direct_assignment.rs")),
        ("app/persistence.rs", include_str!("app/persistence.rs")),
        ("ui/pages.rs", include_str!("ui/pages.rs")),
        ("ui/calendar.rs", include_str!("ui/calendar.rs")),
        ("ui/dialogs.rs", include_str!("ui/dialogs.rs")),
        ("ui/drop.rs", include_str!("ui/drop.rs")),
        ("ui/inspector.rs", include_str!("ui/inspector.rs")),
        ("ui/inspector/lock.rs", include_str!("ui/inspector/lock.rs")),
        ("ui/knobs.rs", include_str!("ui/knobs.rs")),
        ("ui/library_actions.rs", include_str!("ui/library_actions.rs")),
        ("ui/menus.rs", include_str!("ui/menus.rs")),
        ("ui/monitor_inventory.rs", include_str!("ui/monitor_inventory.rs")),
        ("ui/mod.rs", include_str!("ui/mod.rs")),
        ("ui/palette.rs", include_str!("ui/palette.rs")),
        ("ui/playlist_editor.rs", include_str!("ui/playlist_editor.rs")),
        ("ui/playlists.rs", include_str!("ui/playlists.rs")),
        ("ui/preview_geometry.rs", include_str!("ui/preview_geometry.rs")),
        ("ui/stage.rs", include_str!("ui/stage.rs")),
        ("ui/player.rs", include_str!("ui/player.rs")),
        ("ui/settings.rs", include_str!("ui/settings.rs")),
        ("ui/storage_ui.rs", include_str!("ui/storage_ui.rs")),
        ("ui/settings/rule_editor.rs", include_str!("ui/settings/rule_editor.rs")),
        ("ui/status_popover.rs", include_str!("ui/status_popover.rs")),
        ("ui/signin.rs", include_str!("ui/signin.rs")),
        ("ui/state.rs", include_str!("ui/state.rs")),
        ("ui/toolbar.rs", include_str!("ui/toolbar.rs")),
        ("ui/updates.rs", include_str!("ui/updates.rs")),
        ("ui/view.rs", include_str!("ui/view.rs")),
        ("ui/wall.rs", include_str!("ui/wall.rs")),
        ("ui/widgets.rs", include_str!("ui/widgets.rs")),
        ("ui/windows.rs", include_str!("ui/windows.rs")),
        ("ui/workshop.rs", include_str!("ui/workshop.rs")),
    ];

    const UNTRANSLATED: [&str; 3] = ["%-d.%m.%Y", "Library/Application Support/IsolatedStorage", "Option::is_none"];

    fn literals(source: &str) -> Vec<String> {
        let code = source.split("#[cfg(test)]").next().unwrap_or_default();
        let mut found = Vec::new();
        for line in code.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") || line.contains("tracing::") || line.contains("expect(") {
                continue;
            }
            let mut rest = line;
            while let Some(start) = rest.find('"') {
                let after = &rest[start + 1..];
                let Some(end) = after.find('"') else { break };
                let literal = &after[..end];
                rest = &after[end + 1..];
                let duration = literal.split_once(' ').is_some_and(|(count, unit)| {
                    count.parse::<u32>().is_ok() && unit.chars().next().is_some_and(|first| first.is_ascii_uppercase())
                });
                let interface = (duration
                    || literal.chars().next().is_some_and(|first| first.is_ascii_uppercase() || first == '%'))
                    && literal.chars().any(|character| character.is_ascii_lowercase())
                    && !literal.replace("\\n", "").contains('\\')
                    && !["NS", "CG", "CA", "AV", "LW_", "LIVEWALL", "SMOKE"].iter().any(|p| literal.starts_with(p));
                if interface && !UNTRANSLATED.contains(&literal) {
                    found.push(literal.replace("\\n", "\n"));
                }
            }
        }
        return found;
    }

    #[test]
    fn catalog_scan_includes_numeric_choices_and_multiline_labels() {
        assert_eq!(
            literals(r#"("5 Minutes", "Select an item\nto preview it.")"#),
            ["5 Minutes", "Select an item\nto preview it."]
        );
    }

    #[test]
    fn every_interface_string_has_a_russian_translation() {
        let russian = parse_strings(RU_STRINGS);
        let plurals = parse_stringsdict(RU_STRINGSDICT);
        let missing: Vec<String> = UI_SOURCES
            .iter()
            .flat_map(|(file, source)| literals(source).into_iter().map(move |literal| format!("{file}: {literal}")))
            .filter(|entry| {
                let key = entry.split_once(": ").map_or("", |(_, key)| key);
                return !russian.contains_key(key) && !plurals.contains_key(key);
            })
            .collect();
        assert!(missing.is_empty(), "untranslated interface strings:\n{}", missing.join("\n"));
    }

    #[test]
    fn active_language_drives_the_global_lookup() {
        set_active(Language::Ru);
        assert_eq!(active(), Language::Ru);
        assert_eq!(tr("Set as Wallpaper"), "Сделать обоями");
        assert_eq!(trf("Desktop %ld", &[Arg::Int(2)]), "Рабочий стол 2");
        assert_eq!(tr("my wallpaper.mp4"), "my wallpaper.mp4");
        set_active(Language::En);
        assert_eq!(tr("Set as Wallpaper"), "Set as Wallpaper");
        assert_eq!(trf("Desktop %ld", &[Arg::Int(2)]), "Desktop 2");
    }

    #[test]
    fn supported_tags_match_the_primary_subtag() {
        assert_eq!(supported("ru"), Some(Language::Ru));
        assert_eq!(supported("ru-RU"), Some(Language::Ru));
        assert_eq!(supported("en_US"), Some(Language::En));
        assert_eq!(supported("de"), None);
    }
}
