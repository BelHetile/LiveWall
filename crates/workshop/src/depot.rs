use std::ffi::OsString;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::APP;

pub const VERSION: &str = "3.4.0";
pub const ARCHIVE_URL: &str = "https://github.com/SteamRE/DepotDownloader/releases/download/DepotDownloader_3.4.0/DepotDownloader-macos-arm64.zip";
pub const ARCHIVE_SHA256: &str = "60e80c7c496f3f9a079cd3c62036b35d088c27bc0149baf38f009eb57a52f6a5";
pub const PROGRAM: &str = "DepotDownloader";
pub const ENGINE_FILES: &str =
    "regex:^assets/(shaders|materials|models|particles|effects|fonts)/.*\\.(frag|vert|h|json|tex|mdl|ttf|otf)$\n";

const DARK: char = '█';
const SMALLEST_CODE: usize = 21;
const LARGEST_CODE: usize = 185;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    Code,
    Account(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    Item(u64),
    Engine { list: &'a Path },
}

pub fn arguments(target: Target<'_>, login: &Login, folder: &Path) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = vec!["-app".into(), APP.to_string().into()];
    match target {
        Target::Item(id) => arguments.extend(["-pubfile".into(), id.to_string().into()]),
        Target::Engine { list } => {
            arguments.extend(["-os".into(), "windows".into(), "-osarch".into(), "64".into()]);
            arguments.extend(["-filelist".into(), list.as_os_str().to_owned()]);
        }
    }
    match login {
        Login::Code => arguments.push("-qr".into()),
        Login::Account(name) => arguments.extend(["-username".into(), name.into()]),
    }
    arguments.extend(["-remember-password".into(), "-dir".into(), folder.as_os_str().to_owned()]);
    return arguments;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Code {
    pub size: usize,
    pub rows: Vec<String>,
}

impl Code {
    fn read(lines: &[Vec<char>]) -> Self {
        let module = |line: &Vec<char>, column: usize| if line[column * 2] == DARK { '1' } else { '0' };
        let rows = lines.iter().map(|line| (0..lines.len()).map(|column| module(line, column)).collect()).collect();
        return Self { size: lines.len(), rows };
    }

    pub fn dark(&self, column: usize, row: usize) -> bool {
        return self.rows.get(row).and_then(|line| line.as_bytes().get(column)) == Some(&b'1');
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refusal {
    NotOwned,
    NotFound,
    SignIn,
    Offline,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Code(Code),
    SignedIn,
    Account(String),
    Progress(f64),
    Expired,
    Refused(Refusal),
    Problem(String),
}

#[derive(Debug, Default)]
pub struct Output {
    expected: bool,
    lines: Vec<Vec<char>>,
}

fn between<'a>(line: &'a str, before: &str, after: &str) -> Option<&'a str> {
    let rest = &line[line.find(before)? + before.len()..];
    return rest.find(after).map(|end| &rest[..end]);
}

fn percent(line: &str) -> Option<f64> {
    let (number, _) = line.trim_start().split_once('%')?;
    let value: f64 = number.replace(',', ".").parse().ok()?;
    return (0.0..=100.0).contains(&value).then_some(value / 100.0);
}

fn refusal(line: &str) -> Option<Refusal> {
    let has = |parts: &[&str]| parts.iter().any(|part| line.contains(part));
    if has(&["is not available from this account", "No valid depot key for"]) {
        return Some(Refusal::NotOwned);
    }
    if has(&["Unable to locate manifest ID for published file", "has unsupported file type"]) {
        return Some(Refusal::NotFound);
    }
    if has(&["Failed to authenticate with Steam", "Unable to login to Steam3", "protected by Steam Guard"]) {
        return Some(Refusal::SignIn);
    }
    return has(&["Could not connect to Steam", "InitializeSteam failed"]).then_some(Refusal::Offline);
}

impl Output {
    fn code(&mut self, line: &str) -> Option<Code> {
        let cells: Vec<char> = line.trim_end_matches(['\r', '\n']).chars().collect();
        let size = cells.len() / 2;
        let drawn = cells.iter().all(|cell| *cell == DARK || *cell == ' ')
            && cells.len().is_multiple_of(2)
            && (SMALLEST_CODE..=LARGEST_CODE).contains(&size)
            && self.lines.first().is_none_or(|first| first.len() == cells.len());
        if !drawn {
            self.lines.clear();
            self.expected = cells.is_empty();
            return None;
        }
        self.lines.push(cells);
        if self.lines.len() < size {
            return None;
        }
        self.expected = false;
        return Some(Code::read(&std::mem::take(&mut self.lines)));
    }

    pub fn read(&mut self, line: &str) -> Option<Event> {
        if line.contains("sign in with this QR code") {
            self.expected = true;
            self.lines.clear();
            return None;
        }
        if self.expected {
            let code = self.code(line);
            if code.is_some() || self.expected {
                return code.map(Event::Code);
            }
        }
        if let Some(name) = between(line, "login with -username ", " -remember-password") {
            return Some(Event::Account(name.to_string()));
        }
        if line.contains("licenses for account") {
            return Some(Event::SignedIn);
        }
        if line.contains("Access token was rejected") {
            return Some(Event::Expired);
        }
        if let Some(refusal) = refusal(line) {
            return Some(Event::Refused(refusal));
        }
        if let Some((_, reason)) = line.split_once("unhandled exception: ") {
            return Some(Event::Problem(reason.trim().to_string()));
        }
        return percent(line).map(Event::Progress);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(size: usize) -> Vec<String> {
        let dark = |column: usize, row: usize| {
            (4..size - 4).contains(&column) && (4..size - 4).contains(&row) && (column + row).is_multiple_of(2)
        };
        let cell = |column: usize, row: usize| if dark(column, row) { "██" } else { "  " };
        return (0..size).map(|row| (0..size).map(|column| cell(column, row)).collect()).collect();
    }

    fn words(list: &[OsString]) -> Vec<&str> {
        return list.iter().filter_map(|word| word.to_str()).collect();
    }

    #[test]
    fn the_password_never_passes_through() {
        let item = arguments(Target::Item(5), &Login::Code, Path::new("/tmp/a"));
        assert_eq!(words(&item), ["-app", "431960", "-pubfile", "5", "-qr", "-remember-password", "-dir", "/tmp/a"]);
        let list = Path::new("/tmp/list");
        let engine = arguments(Target::Engine { list }, &Login::Account("me".into()), Path::new("/tmp/b"));
        let words = words(&engine);
        assert!(words.windows(2).any(|pair| pair == ["-username", "me"]) && !words.contains(&"-qr"));
        assert!(words.windows(2).any(|pair| pair == ["-filelist", "/tmp/list"]) && !words.contains(&"-password"));
    }

    #[test]
    fn a_drawn_code_is_read_back() {
        let mut output = Output::default();
        let lines = drawn(37);
        assert_eq!(output.read("Logging in with QR code..."), None);
        assert_eq!(output.read("Use the Steam Mobile App to sign in with this QR code:"), None);
        let events: Vec<Event> = lines.iter().filter_map(|line| output.read(line)).collect();
        let [Event::Code(code)] = &events[..] else { panic!("one code, got {}", events.len()) };
        assert_eq!((code.size, code.rows.len()), (37, 37));
        assert!(!code.dark(0, 0) && code.dark(4, 4) && !code.dark(5, 4) && !code.dark(99, 0));
        assert_eq!(output.read(""), None);
        assert_eq!(output.read("The QR code has changed:"), None);
        assert_eq!(output.read("Use the Steam Mobile App to sign in with this QR code:"), None);
        assert_eq!(lines.iter().filter_map(|line| output.read(line)).count(), 1, "a fresh code replaces the old one");
    }

    #[test]
    fn an_interrupted_code_does_not_swallow_messages() {
        let mut output = Output::default();
        output.read("Use the Steam Mobile App to sign in with this QR code:");
        output.read(&drawn(37)[0]);
        let line = "Failed to authenticate with Steam: timeout";
        assert_eq!(output.read(line), Some(Event::Refused(Refusal::SignIn)));
    }

    #[test]
    fn messages_become_events() {
        let mut output = Output::default();
        for (line, event) in [
            (
                "Success! Next time you can login with -username some_one -remember-password instead of -qr.",
                Some(Event::Account("some_one".into())),
            ),
            ("Got 312 licenses for account!", Some(Event::SignedIn)),
            ("Access token was rejected (Expired).", Some(Event::Expired)),
            (" 05.32% /tmp/a/scene.pkg", Some(Event::Progress(0.0532))),
            ("100,00% /tmp/a/scene.pkg", Some(Event::Progress(1.0))),
            ("Validating /tmp/100% real.pkg", None),
            (
                "App 431960 (Wallpaper Engine) is not available from this account.",
                Some(Event::Refused(Refusal::NotOwned)),
            ),
            ("Unable to locate manifest ID for published file 5", Some(Event::Refused(Refusal::NotFound))),
            ("Unable to login to Steam3: InvalidPassword", Some(Event::Refused(Refusal::SignIn))),
            ("Could not connect to Steam after 10 tries", Some(Event::Refused(Refusal::Offline))),
            ("Download failed to due to an unhandled exception: disk full", Some(Event::Problem("disk full".into()))),
            ("Connecting to Steam3... Done!", None),
        ] {
            let seen = output.read(line);
            let same = match (&seen, &event) {
                (Some(Event::Progress(left)), Some(Event::Progress(right))) => (left - right).abs() < 1e-9,
                (left, right) => left == right,
            };
            assert!(same, "{line}: {seen:?}");
        }
    }
}
