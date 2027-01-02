use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf, is_separator};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::bundle::{self, PROJECT};
use crate::files::{self, Files, MAX_DOCUMENT_BYTES, contained_existing, inside, inside_existing, read_regular};
use crate::spectrum::{BANDS, Levels};
use crate::value;

// Goes into the page before its own scripts.
pub const SHIM: &str = include_str!("shim.js");
// Files chosen in the settings are kept inside the folder of the wallpaper: a page sees nothing else.
pub const CHOSEN: &str = "livewall-files";
const MAX_CHOSEN: usize = 5000;

const PICTURES: [&str; 9] = ["jpg", "jpeg", "png", "gif", "bmp", "webp", "svg", "avif", "tiff"];
const FILMS: [&str; 8] = ["mp4", "webm", "ogg", "ogv", "mov", "m4v", "mp3", "wav"];

#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub users: Map<String, Value>,
    pub folders: BTreeMap<String, Vec<String>>,
    pub fps: u32,
    pub loudness: f32,
    pub paused: bool,
}

// Authors write "file:///" before what they are given, and the names in it are encoded. Several slashes in a row are
// another address of the same file, so they stay.
fn address(path: &Path) -> String {
    let mut out = String::new();
    for byte in path.to_string_lossy().trim_start_matches(is_separator).bytes() {
        if is_separator(char::from(byte)) {
            out.push('/');
        } else if byte.is_ascii_alphanumeric() || b"-_.~!*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    return out;
}

fn is_media(path: &Path) -> bool {
    let extension = path.extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_ascii_lowercase();
    return PICTURES.contains(&extension.as_str()) || FILMS.contains(&extension.as_str());
}

fn media_in(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut files: Vec<PathBuf> = entries
        .filter(|path| is_media(path) && contained_existing(folder, path).is_some_and(|resolved| resolved.is_file()))
        .collect();
    files.sort();
    files.truncate(MAX_CHOSEN);
    return files;
}

fn listed(folder: &Path) -> Vec<String> {
    return media_in(folder).iter().map(|path| address(path)).collect();
}

fn chosen_root(folder: &Path) -> Option<PathBuf> {
    if !std::fs::symlink_metadata(folder).ok()?.file_type().is_dir() {
        return None;
    }
    let root = folder.join(CHOSEN);
    let kind = std::fs::symlink_metadata(&root).ok()?.file_type();
    return (kind.is_dir() && contained_existing(folder, &root).is_some()).then_some(root);
}

/// The exact direct entries that a directory property will copy. The app
/// uses this list to validate external source identities before private staging.
pub fn chosen_sources(source: &Path) -> Vec<PathBuf> {
    return if source.is_dir() { media_in(source) } else { vec![source.to_path_buf()] };
}

// Copies a file, or the pictures and films of a folder, to the page and gives the value its setting gets.
pub fn take(folder: &Path, source: &Path) -> io::Result<String> {
    // Another name each time: a page may remember what it has loaded from the old one.
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_nanos());
    let name = source.file_name().ok_or_else(|| io::Error::other("nothing is chosen"))?.to_string_lossy();
    let own = format!("{CHOSEN}/{stamp:x}");
    std::fs::create_dir_all(folder)?;
    if !std::fs::symlink_metadata(folder)?.file_type().is_dir() {
        return Err(io::Error::other("invalid page media directory"));
    }
    match std::fs::create_dir(folder.join(CHOSEN)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let root = chosen_root(folder).ok_or_else(|| io::Error::other("invalid page media directory"))?;
    let place = root.join(format!("{stamp:x}"));
    // Own the new directory exclusively; do not overwrite someone else's place.
    std::fs::create_dir(&place)?;
    let (files, target) = if source.is_dir() {
        let target = place.join(&*name);
        if let Err(error) = std::fs::create_dir(&target) {
            let _ = std::fs::remove_dir(&place);
            return Err(error);
        }
        (chosen_sources(source), target)
    } else {
        (chosen_sources(source), place.clone())
    };
    for file in files {
        if let Err(error) = files::copy(&file, &target.join(file.file_name().unwrap_or_default())) {
            let _ = std::fs::remove_dir_all(place);
            return Err(error);
        }
    }
    return Ok(format!("{own}/{name}"));
}

// Deletes the copies behind a value that is no longer used.
pub fn discard(folder: &Path, value: &Value) {
    let own = value.as_str().and_then(|value| value.strip_prefix(CHOSEN)?.strip_prefix('/')?.split('/').next());
    let place = own.filter(|own| !own.is_empty()).and_then(|own| inside(&chosen_root(folder)?, own));
    if let Some(place) = place {
        let _ = bundle::remove(&place);
        // These go only if nothing else is in them.
        let _ = std::fs::remove_dir(folder.join(CHOSEN));
        let _ = std::fs::remove_dir(folder);
    }
}

// The page itself, as the project names it.
pub fn file(folder: &Path, note: &Value) -> Option<PathBuf> {
    return inside_existing(folder, note.get("file")?.as_str()?).filter(|file| file.is_file());
}

pub fn note(folder: &Path) -> Value {
    return inside_existing(folder, PROJECT)
        .and_then(|file| read_regular(&file, MAX_DOCUMENT_BYTES).ok())
        .and_then(|bytes| Files::json_of(&bytes, PROJECT).ok())
        .unwrap_or_default();
}

fn typed(kind: &str, value: &Value, folder: &Path) -> Value {
    return match kind {
        "bool" => value::flag(value, false).into(),
        "slider" => value.as_f64().map_or_else(|| json!(value::number(value, 0.0)), |_| value.clone()),
        "file" | "directory" => {
            let name = value.as_str().unwrap_or_default();
            if name.starts_with(CHOSEN) { address(&folder.join(name)).into() } else { name.into() }
        }
        _ => value.clone(),
    };
}

// The settings in the form their author wrote them, with the values in use.
pub fn users(root: &Value, changed: &BTreeMap<String, Value>, folder: &Path) -> Map<String, Value> {
    let mut users = Map::new();
    for (name, note) in root.pointer("/general/properties").and_then(Value::as_object).into_iter().flatten() {
        let Some(mut note) = note.as_object().cloned() else { continue };
        let kind = note.get("type").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase();
        if let Some(value) = changed.get(name).or_else(|| note.get("value")) {
            let value = typed(&kind, value, folder);
            note.insert("value".to_string(), value);
        }
        users.insert(name.clone(), note.into());
    }
    return users;
}

pub fn folders(root: &Value, changed: &BTreeMap<String, Value>, folder: &Path) -> BTreeMap<String, Vec<String>> {
    let properties = root.pointer("/general/properties").and_then(Value::as_object);
    let is_folder = |note: &Value| note["type"].as_str().is_some_and(|kind| kind.eq_ignore_ascii_case("directory"));
    let chosen = |name: &String| changed.get(name)?.as_str().filter(|value| value.starts_with(CHOSEN));
    let files = |name: &String| chosen(name).map(|value| listed(&folder.join(value))).unwrap_or_default();
    return properties
        .into_iter()
        .flatten()
        .filter(|(_, note)| is_folder(note))
        .map(|(name, _)| (name.clone(), files(name)))
        .collect();
}

pub fn start(start: &Start) -> String {
    let note = json!({
        "users": start.users,
        "folders": start.folders,
        "fps": start.fps.max(1),
        "loudness": start.loudness,
        "paused": start.paused,
    });
    return format!("__livewall.start({note})");
}

pub fn change(name: &str, note: &Value) -> String {
    return format!("__livewall.change({}, {note})", json!(name));
}

pub fn folder(name: &str, files: &[String]) -> String {
    return format!("__livewall.folder({}, {})", json!(name), json!(files));
}

pub fn rate(fps: u32) -> String {
    return format!("__livewall.rate({})", fps.max(1));
}

pub fn volume(loudness: f32) -> String {
    return format!("__livewall.volume({})", if loudness.is_finite() { loudness.clamp(0.0, 1.0) } else { 0.0 });
}

pub fn pause(on: bool) -> String {
    return format!("__livewall.pause({on})");
}

pub fn hear(levels: &Levels) -> String {
    let mut out = String::with_capacity(BANDS * 12);
    out.push_str("__livewall.hear([");
    for level in levels.0 {
        let _ = write!(out, "{:.3},", if level.is_finite() { level } else { 0.0 });
    }
    out.push_str("])");
    return out;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touch {
    Move,
    Down,
    Up,
}

pub fn point(touch: Touch, x: f64, y: f64) -> String {
    let kind = match touch {
        Touch::Move => "move",
        Touch::Down => "down",
        Touch::Up => "up",
    };
    return format!("__livewall.point(\"{kind}\", {x:.1}, {y:.1})");
}

#[cfg(test)]
mod tests {
    use rquickjs::{Context, Runtime};

    use super::*;

    // The parts of a browser the shim leans on, with time and frames that move only when told to.
    const BROWSER: &str = "
        var window = globalThis, told = [], log = [], later = [], frames = [];
        var console = { error: error => log.push('error ' + error) };
        var structuredClone = value => JSON.parse(JSON.stringify(value));
        var setTimeout = (work, delay) => later.push([work, delay]);
        var requestAnimationFrame = work => frames.push(work);
        var document = { readyState: 'loading', addEventListener() {} };
        var addEventListener = (name, work) => { if (name === 'load') later.push([() => { document.readyState = 'complete'; work(); }, 1]); };
        var webkit = { messageHandlers: { livewall: { postMessage: note => told.push(note) } } };
        function settle() { while (later.length) later.shift()[0](); }
        function paint(now) { const list = frames; frames = []; list.forEach(work => work(now)); }
    ";

    fn page<T>(work: impl FnOnce(&dyn Fn(&str) -> String) -> T) -> T {
        let context = Context::full(&Runtime::new().expect("runtime")).expect("context");
        return context.with(|ctx| {
            ctx.eval::<(), _>(BROWSER).expect("browser");
            ctx.eval::<(), _>(SHIM).expect("shim");
            return work(&|code: &str| {
                let result = ctx.eval::<rquickjs::Coerced<String>, _>(code);
                return result.map_or_else(|_| format!("threw {:?}", ctx.catch()), |text| text.0);
            });
        });
    }

    fn sample() -> (Value, BTreeMap<String, Value>) {
        let root = json!({ "general": { "properties": {
            "speed": { "type": "slider", "value": 2, "max": 5 },
            "on": { "type": "bool", "value": 1 },
            "image": { "type": "file", "value": "" },
            "slides": { "type": "directory", "mode": "fetchall" },
        } } });
        let changed =
            json!({ "speed": 4.5, "image": "livewall-files/image/Моё фото.jpg", "slides": "livewall-files/slides" });
        return (root, serde_json::from_value(changed).expect("map"));
    }

    #[test]
    fn settings_reach_the_page_as_its_author_wrote_them() {
        let (root, changed) = sample();
        let users = users(&root, &changed, Path::new("/Users/me/Night Sky.web"));
        assert_eq!((&users["speed"]["value"], &users["speed"]["max"]), (&json!(4.5), &json!(5)));
        assert_eq!(users["on"]["value"], json!(true));
        let image = "Users/me/Night%20Sky.web/livewall-files/image/%D0%9C%D0%BE%D1%91%20%D1%84%D0%BE%D1%82%D0%BE.jpg";
        assert_eq!(users["image"]["value"], json!(image));
        let moved = super::users(&root, &changed, Path::new("/Users/me///Night Sky.web"));
        assert_eq!(moved["image"]["value"], json!(image.replace("me/", "me///")), "it stays below the page");

        let dir = tempfile::tempdir().expect("tempdir");
        let slides = dir.path().join("livewall-files/slides");
        std::fs::create_dir_all(&slides).expect("folder");
        for name in ["b.png", "a.jpg", "notes.txt"] {
            std::fs::write(slides.join(name), "").expect("write");
        }
        let folders = folders(&root, &changed, dir.path());
        assert_eq!(folders["slides"].len(), 2, "only what a page can show: {folders:?}");
        assert!(
            folders["slides"][0].ends_with("/livewall-files/slides/a.jpg") && !folders["slides"][0].starts_with('/')
        );
    }

    #[cfg(unix)]
    #[test]
    fn chosen_page_media_does_not_copy_or_delete_through_escaping_links() {
        let dir = tempfile::tempdir().expect("tempdir");
        let page = dir.path().join("page");
        let photos = dir.path().join("photos");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&photos).unwrap();
        std::fs::create_dir_all(outside.join("keep")).unwrap();
        std::fs::write(photos.join("inside.png"), b"own").unwrap();
        std::fs::write(outside.join("keep/foreign.png"), b"unrelated").unwrap();
        std::os::unix::fs::symlink(outside.join("keep/foreign.png"), photos.join("escape.png")).unwrap();
        let copied = take(&page, &photos).unwrap();
        assert_eq!(std::fs::read(page.join(&copied).join("inside.png")).unwrap(), b"own");
        assert!(!page.join(&copied).join("escape.png").exists());
        std::fs::remove_dir_all(page.join(CHOSEN)).unwrap();
        std::os::unix::fs::symlink(&outside, page.join(CHOSEN)).unwrap();
        assert!(take(&page, &photos).is_err());
        discard(&page, &Value::String(format!("{CHOSEN}/keep/foreign.png")));
        let linked_page = dir.path().join("linked-page");
        std::os::unix::fs::symlink(&outside, &linked_page).unwrap();
        assert!(take(&linked_page, &photos).is_err());
        assert!(!outside.join(CHOSEN).exists());
        assert_eq!(std::fs::read(outside.join("keep/foreign.png")).unwrap(), b"unrelated");
    }

    #[test]
    fn chosen_files_move_in_and_out() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (page, photos) = (dir.path().join("a.web"), dir.path().join("Photos"));
        std::fs::create_dir_all(&photos).expect("folder");
        for name in ["one.JPG", "two.png", "notes.txt"] {
            std::fs::write(photos.join(name), name).expect("write");
        }
        let one = take(&page, &photos.join("one.JPG")).expect("file");
        let all = take(&page, &photos).expect("folder");
        assert!(one.starts_with(CHOSEN) && one.ends_with("/one.JPG") && page.join(&one).is_file(), "{one}");
        assert!(all.ends_with("/Photos"), "{all}");
        assert_eq!(listed(&page.join(&all)).len(), 2, "notes are of no use to a page");
        assert!(take(&page, &photos.join("gone.jpg")).is_err());
        assert_eq!(std::fs::read_dir(page.join(CHOSEN)).expect("read").count(), 2, "a failure leaves nothing behind");
        for value in [json!(format!("{CHOSEN}/..")), json!(CHOSEN), json!("../Photos"), json!(""), json!(1)] {
            discard(&page, &value);
        }
        assert!(photos.join("one.JPG").is_file() && page.join(&one).is_file());
        discard(&page, &json!(one));
        assert!(!page.join(&one).exists() && page.join(&all).is_dir());
        discard(&page, &json!(all));
        assert!(!page.exists(), "nothing is left where there is no wallpaper any more");
    }

    #[test]
    fn a_listener_is_greeted_whenever_it_appears() {
        let (root, changed) = sample();
        let users = users(&root, &changed, Path::new("/a"));
        let folders = BTreeMap::from([("slides".to_string(), vec!["a.jpg".to_string()])]);
        let begin = start(&Start { users, folders, fps: 24, loudness: 0.5, paused: false });
        let listener = "window.wallpaperPropertyListener = {
            applyGeneralProperties(all) { log.push('fps ' + all.fps); },
            applyUserProperties(some) { log.push(Object.keys(some).map(name => name + '=' + some[name].value).join()); },
            userDirectoryFilesAddedOrChanged(name, files) { log.push(name + ':' + files); },
            setPaused(on) { log.push('paused ' + on); },
        }";
        let greeting = "fps 24;image=a/livewall-files/image/%D0%9C%D0%BE%D1%91%20%D1%84%D0%BE%D1%82%D0%BE.jpg,on=true,\
            slides=a/livewall-files/slides,speed=4.5;slides:a.jpg";
        for order in [[listener, &begin, "settle()"], [&begin, "settle()", listener]] {
            page(|run| {
                for code in order {
                    assert!(!run(code).starts_with("threw"), "{code}");
                }
                run("settle()");
                assert_eq!(run("log.join(';')"), greeting);
                run(&change("speed", &json!({ "value": 1 })));
                run(&rate(60));
                run(&pause(true));
                run(&pause(true));
                assert_eq!(run("log.slice(3).join(';')"), "speed=1;fps 60;paused true");
                run(
                    "wallpaperRequestRandomFileForProperty('slides', (name, file) => log.push(name + ' ' + file)); settle()",
                );
                assert_eq!(run("log.at(-1)"), "slides a.jpg");
            });
        }
        page(|run| {
            run("settle()");
            assert_eq!(run("told.join()"), "", "nobody has seen the page yet");
            run("paint(0); paint(16)");
            assert_eq!(run("told.join()"), r#"{"drawn":true}"#);
        });
        page(|run| {
            run(&begin);
            assert_eq!(run("log.length"), "0", "a page without a listener is left alone");
            run("window.wallpaperPropertyListener = { applyUserProperties() { throw new Error('oops'); } }; settle()");
            assert_eq!(run("log.join()"), "error Error: oops", "its mistakes stay its own");
        });
    }

    #[test]
    fn page_frame_rate_changes_while_running() {
        let begin =
            start(&Start { users: Map::new(), folders: BTreeMap::new(), fps: 30, loudness: 1.0, paused: false });
        page(|run| {
            run(&begin);
            run(
                "var drawn = 0; const loop = () => { drawn++; requestAnimationFrame(loop); }; requestAnimationFrame(loop);",
            );
            run("for (let now = 0; now < 1000; now += 1000 / 120) paint(now);");
            let slow: i32 = run("drawn").parse().expect("number");
            assert!((29..=31).contains(&slow));
            run(&rate(60));
            run("for (let now = 1000; now < 2000; now += 1000 / 120) paint(now);");
            let fast: i32 = run("drawn").parse::<i32>().expect("number") - slow;
            assert!((58..=61).contains(&fast), "{fast} frames on AC");
            run(&rate(30));
            run("for (let now = 2000; now < 3000; now += 1000 / 120) paint(now);");
            let again = run("drawn").parse::<i32>().expect("number") - slow - fast;
            assert!((29..=31).contains(&again), "{again} frames on battery");
        });
    }

    #[test]
    fn frames_come_at_the_wanted_rate_and_stop_with_a_pause() {
        let begin =
            start(&Start { users: Map::new(), folders: BTreeMap::new(), fps: 30, loudness: 1.0, paused: false });
        page(|run| {
            run(&begin);
            run(
                "var drawn = 0; const loop = () => { drawn++; requestAnimationFrame(loop); }; requestAnimationFrame(loop);",
            );
            run("for (let now = 0; now < 1000; now += 1000 / 120) paint(now);");
            let drawn: i32 = run("drawn").parse().expect("number");
            assert!((29..=31).contains(&drawn), "{drawn} frames in a second");
            run(&pause(true));
            run("for (let now = 1000; now < 2000; now += 1000 / 120) paint(now);");
            assert!(run("drawn").parse::<i32>().expect("number") <= drawn + 1, "no frames while paused");
            run(&pause(false));
            run("for (let now = 60000; now < 61000; now += 1000 / 120) paint(now);");
            let more = run("drawn").parse::<i32>().expect("number") - drawn;
            assert!((29..=32).contains(&more), "{more} frames after a long pause");
            run(
                "const one = requestAnimationFrame(() => log.push('cancelled')); cancelAnimationFrame(one); paint(70000)",
            );
            assert_eq!(run("log.length"), "0");
        });
    }

    #[test]
    fn sound_reaches_the_page_that_asked_for_it() {
        let mut levels = Levels::default();
        (levels.0[1], levels.0[127]) = (0.25, 1.5);
        page(|run| {
            run(&hear(&levels));
            run("wallpaperRegisterAudioListener(all => log.push([all.length, all[0], all[1], all[127]].join(' ')))");
            assert_eq!(run("told.join()"), r#"{"listens":true}"#);
            run(&hear(&levels));
            assert_eq!(run("log.join()"), "128 0 0.25 1.5");
            run("wallpaperRegisterMediaStatusListener(note => log.push(note.enabled)); settle()");
            assert_eq!(run("log.at(-1)"), "false");
        });
        assert_eq!(point(Touch::Down, 10.04, 2.0), "__livewall.point(\"down\", 10.0, 2.0)");
        assert_eq!(volume(f32::NAN), "__livewall.volume(0)");
    }
}
