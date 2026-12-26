use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use proto::{
    ApplyTarget, FillMode, Geometry, HotkeyAction, HotkeyScope, Request, RequestEnvelope, Response,
    ResponseBody, TransitionKind,
};
use serde_json::{Value, json};

const EXIT_OK: u8 = 0;
const EXIT_ERROR: u8 = 1;
const EXIT_NOT_RUNNING: u8 = 2;
const EXIT_USAGE: u8 = 64;
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_mins(1);

#[derive(Parser)]
#[command(name = "lwctl", version, about = "Control the running LiveWall app")]
struct Cli {
    #[arg(long, global = true, help = "Print the raw JSON response line")]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Pause,
    Resume,
    TogglePause,
    Mute,
    Unmute,
    Next {
        #[command(flatten)]
        transition: TransitionArgs,
    },
    Previous {
        #[command(flatten)]
        transition: TransitionArgs,
    },
    Random {
        #[command(flatten)]
        transition: TransitionArgs,
    },
    Status,
    Current,
    Quit,
    Spaces,
    Windows,
    Desktop,
    Rules,
    Lock,
    #[command(subcommand)]
    Library(LibraryCommand),
    #[command(subcommand)]
    Folder(FolderCommand),
    #[command(subcommand)]
    Icon(IconCommand),
    #[command(subcommand)]
    LockScreen(LockScreenCommand),
    Apply {
        #[arg(long)]
        item: Option<String>,
        #[command(flatten)]
        target: TargetArgs,
        #[command(flatten)]
        transition: TransitionArgs,
    },
    SetGeometry {
        item: String,
        #[arg(long, value_enum)]
        mode: FillMode,
        #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
        x: f64,
        #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
        y: f64,
        #[arg(long, default_value_t = 1.0)]
        zoom: f64,
    },
    SetItem {
        item: String,
        #[arg(long)]
        volume: Option<f32>,
        #[arg(long)]
        speed: Option<f32>,
        #[arg(long)]
        muted: Option<bool>,
        #[arg(long)]
        still_time: Option<f32>,
    },
    ItemHotkey {
        item: String,
        combo: Option<String>,
        #[arg(long, value_enum, default_value_t = HotkeyScope::Desktop)]
        scope: HotkeyScope,
    },
    #[command(subcommand)]
    Settings(SettingsCommand),
    #[command(subcommand)]
    Hotkeys(HotkeysCommand),
    #[command(subcommand)]
    LoginItem(LoginItemCommand),
    Menu,
    Tools,
    ToolsInstall {
        tool: String,
        #[arg(long)]
        consent: bool,
    },
    Probe {
        path: String,
    },
    Download {
        url: String,
        #[arg(long)]
        consent: bool,
        #[arg(long, help = "Submit and exit without streaming progress")]
        no_wait: bool,
    },
    DownloadStatus {
        id: String,
    },
    DownloadCancel {
        id: String,
    },
    Optimize {
        id: String,
    },
    OptimizeStatus {
        id: String,
    },
    OptimizeCancel {
        id: String,
    },
    Downloads,
}

#[derive(Subcommand)]
enum LibraryCommand {
    List,
    Add {
        paths: Vec<String>,
        #[arg(long)]
        folder: Option<String>,
    },
    Remove {
        ids: Vec<String>,
    },
    Rename {
        id: String,
        #[arg(long)]
        title: String,
    },
    Move {
        ids: Vec<String>,
        #[arg(long)]
        folder: Option<String>,
    },
}

#[derive(Subcommand)]
enum FolderCommand {
    Create {
        name: String,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
    },
    Lock {
        id: String,
        #[arg(long, action = clap::ArgAction::Set)]
        locked: Option<bool>,
        #[arg(long, action = clap::ArgAction::Set)]
        hidden: Option<bool>,
    },
    Style {
        id: String,
        #[arg(long)]
        icon: Option<String>,
        #[arg(
            long,
            help = "#RRGGBB, a tag color (red, orange, yellow, green, blue, purple, pink, gray) or none"
        )]
        color: Option<String>,
    },
}

#[derive(Subcommand)]
enum IconCommand {
    Import { path: String },
    List,
    Remove { icon: String },
}

#[derive(Subcommand)]
enum LockScreenCommand {
    Set {
        item: String,
        #[arg(long)]
        time: Option<f32>,
    },
    Clear,
}

#[derive(Subcommand)]
enum SettingsCommand {
    Get,
    Set {
        #[arg(help = "JSON object of settings fields to patch")]
        patch: String,
    },
}

#[derive(Subcommand)]
enum HotkeysCommand {
    Get,
    Set {
        #[arg(value_enum)]
        action: HotkeyAction,
        #[arg(help = "Combo such as ctrl+opt+cmd+right; omit to clear the binding")]
        combo: Option<String>,
    },
}

#[derive(Subcommand)]
enum LoginItemCommand {
    Get,
    Set {
        #[arg(action = clap::ArgAction::Set)]
        enabled: bool,
    },
}

#[derive(clap::Args, Clone)]
struct TransitionArgs {
    #[arg(short = 't', long, value_enum, help = "Wallpaper transition to play")]
    transition: Option<TransitionKind>,
    #[arg(long, help = "Transition duration in seconds")]
    duration: Option<f64>,
    #[arg(
        long,
        allow_hyphen_values = true,
        help = "Bezier control points as a,b,c,d"
    )]
    bezier: Option<String>,
    #[arg(
        long,
        allow_negative_numbers = true,
        help = "Wipe and wave angle in degrees"
    )]
    angle: Option<f64>,
    #[arg(
        long,
        allow_hyphen_values = true,
        help = "Circle origin: x,y or an alias such as center"
    )]
    pos: Option<String>,
    #[arg(long, help = "Flip the y axis of --pos")]
    invert_y: bool,
    #[arg(long, help = "Wave size as width,height")]
    wave: Option<String>,
}

impl TransitionArgs {
    fn build(self) -> Result<Option<proto::Transition>, String> {
        let mut out = proto::Transition::default();
        let mut any = false;
        if let Some(kind) = self.transition {
            out.kind = Some(kind);
            any = true;
        }
        if let Some(duration) = self.duration {
            out.duration = Some(duration);
            any = true;
        }
        if let Some(bezier) = self.bezier {
            out.bezier = Some(proto::parse_bezier(&bezier)?);
            any = true;
        }
        if let Some(angle) = self.angle {
            out.angle = Some(angle);
            any = true;
        }
        if let Some(pos) = self.pos {
            out.pos = Some(proto::Pos::parse(&pos)?);
            any = true;
        }
        if self.invert_y {
            out.invert_y = Some(true);
            any = true;
        }
        if let Some(wave) = self.wave {
            out.wave = Some(proto::parse_wave(&wave)?);
            any = true;
        }
        return Ok(if any { Some(out) } else { None });
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum TargetKind {
    Default,
    Space,
}

#[derive(clap::Args)]
struct TargetArgs {
    #[arg(long, value_enum, default_value_t = TargetKind::Default)]
    target: TargetKind,
    #[arg(long)]
    target_id: Option<String>,
}

impl TargetArgs {
    fn build(self) -> Result<ApplyTarget, String> {
        return match self.target {
            TargetKind::Default => Ok(ApplyTarget::Default),
            TargetKind::Space => Ok(ApplyTarget::Space {
                space: self
                    .target_id
                    .ok_or("--target-id is required for --target space")?,
            }),
        };
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            let code = if error.use_stderr() {
                EXIT_USAGE
            } else {
                EXIT_OK
            };
            return ExitCode::from(code);
        }
    };

    let mut stream = match connect() {
        Ok(stream) => stream,
        Err(code) => return ExitCode::from(code),
    };

    let streams = matches!(cli.command, Command::Download { no_wait: false, .. });
    let request = match build_request(cli.command) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("lwctl: {message}");
            return ExitCode::from(EXIT_USAGE);
        }
    };

    if streams {
        let code = run_download(&mut stream, request, cli.json);
        return ExitCode::from(code);
    }

    let code = match request {
        Request::LibraryAdd { paths, folder } => {
            run_library_add(&mut stream, paths, folder, cli.json)
        }
        request => match exchange(&mut stream, request) {
            Ok((response, raw)) => print_response(&response, &raw, cli.json),
            Err(error) => {
                eprintln!("lwctl: {error}");
                EXIT_ERROR
            }
        },
    };
    return ExitCode::from(code);
}

fn connect() -> Result<UnixStream, u8> {
    let path = proto::socket_path();
    let stream = match UnixStream::connect(&path) {
        Ok(stream) => stream,
        Err(error) => {
            match error.kind() {
                ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
                    eprintln!("lwctl: LiveWall is not running");
                }
                _ => {
                    eprintln!("lwctl: cannot connect to {}: {error}", path.display());
                }
            }
            return Err(EXIT_NOT_RUNNING);
        }
    };
    if stream.set_read_timeout(Some(TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(TIMEOUT)).is_err()
    {
        eprintln!("lwctl: cannot configure socket timeouts");
        return Err(EXIT_NOT_RUNNING);
    }
    return Ok(stream);
}

fn cleared(value: String) -> String {
    return if value.eq_ignore_ascii_case("none") {
        String::new()
    } else {
        value
    };
}

fn build_request(command: Command) -> Result<Request, String> {
    let request = match command {
        Command::Pause => Request::Pause,
        Command::Resume => Request::Resume,
        Command::TogglePause => Request::TogglePause,
        Command::Mute => Request::Mute,
        Command::Unmute => Request::Unmute,
        Command::Next { transition } => Request::Next {
            transition: transition.build()?,
        },
        Command::Previous { transition } => Request::Previous {
            transition: transition.build()?,
        },
        Command::Random { transition } => Request::Random {
            transition: transition.build()?,
        },
        Command::Status => Request::Status,
        Command::Current => Request::Current,
        Command::Quit => Request::Quit,
        Command::Spaces => Request::Spaces,
        Command::Windows => Request::Windows,
        Command::Desktop => Request::Desktop,
        Command::Rules => Request::Rules,
        Command::Lock => Request::Lock,
        Command::Library(command) => match command {
            LibraryCommand::List => Request::LibraryList,
            LibraryCommand::Add { paths, folder } => Request::LibraryAdd { paths, folder },
            LibraryCommand::Remove { ids } => Request::LibraryRemove { ids },
            LibraryCommand::Rename { id, title } => Request::LibraryRename { id, title },
            LibraryCommand::Move { ids, folder } => Request::LibraryMove { ids, folder },
        },
        Command::Folder(command) => match command {
            FolderCommand::Create { name } => Request::FolderCreate { name },
            FolderCommand::Rename { id, name } => Request::FolderRename { id, name },
            FolderCommand::Delete { id } => Request::FolderDelete { id },
            FolderCommand::Lock { id, locked, hidden } => {
                Request::FolderLock { id, locked, hidden }
            }
            FolderCommand::Style { id, icon, color } => Request::FolderStyle {
                id,
                icon: icon.map(cleared),
                color: color.map(cleared),
            },
        },
        Command::Icon(command) => match command {
            IconCommand::Import { path } => Request::IconImport {
                path: std::path::absolute(&path)
                    .map_err(|error| error.to_string())?
                    .to_string_lossy()
                    .into_owned(),
            },
            IconCommand::List => Request::IconList,
            IconCommand::Remove { icon } => Request::IconRemove { icon },
        },
        Command::LockScreen(command) => match command {
            LockScreenCommand::Set { item, time } => Request::LockScreen {
                item: Some(item),
                time,
            },
            LockScreenCommand::Clear => Request::LockScreen {
                item: None,
                time: None,
            },
        },
        Command::Apply {
            item,
            target,
            transition,
        } => Request::Apply {
            item,
            target: target.build()?,
            transition: transition.build()?,
        },
        Command::SetGeometry {
            item,
            mode,
            x,
            y,
            zoom,
        } => Request::SetGeometry {
            item,
            mode,
            geometry: Geometry { x, y, zoom },
        },
        Command::SetItem {
            item,
            volume,
            speed,
            muted,
            still_time,
        } => Request::SetItem {
            item,
            volume,
            speed,
            muted,
            still_time,
        },
        Command::ItemHotkey { item, combo, scope } => Request::ItemHotkey { item, combo, scope },
        Command::Settings(command) => match command {
            SettingsCommand::Get => Request::SettingsGet,
            SettingsCommand::Set { patch } => {
                let patch: Value =
                    serde_json::from_str(&patch).map_err(|error| error.to_string())?;
                Request::SettingsSet { patch }
            }
        },
        Command::Hotkeys(command) => match command {
            HotkeysCommand::Get => Request::HotkeysGet,
            HotkeysCommand::Set { action, combo } => Request::HotkeysSet { action, combo },
        },
        Command::LoginItem(command) => match command {
            LoginItemCommand::Get => Request::LoginItemGet,
            LoginItemCommand::Set { enabled } => Request::LoginItemSet { enabled },
        },
        Command::Menu => Request::Menu,
        Command::Tools => Request::Tools,
        Command::ToolsInstall { tool, consent } => Request::ToolsInstall { tool, consent },
        Command::Probe { path } => Request::Probe { path },
        Command::Download { url, consent, .. } => Request::Download { url, consent },
        Command::DownloadStatus { id } => Request::DownloadStatus { id },
        Command::DownloadCancel { id } => Request::DownloadCancel { id },
        Command::Optimize { id } => Request::Optimize { id },
        Command::OptimizeStatus { id } => Request::OptimizeStatus { id },
        Command::OptimizeCancel { id } => Request::OptimizeCancel { id },
        Command::Downloads => Request::Downloads,
    };
    return Ok(request);
}

fn library_add_requests(
    paths: Vec<String>,
    folder: Option<String>,
) -> Result<Vec<Request>, String> {
    let base = proto::encode(&RequestEnvelope::new(Request::LibraryAdd {
        paths: Vec::new(),
        folder: folder.clone(),
    }))
    .len();
    if base > proto::MAX_LINE {
        return Err(format!(
            "library add request exceeds the {}-byte limit",
            proto::MAX_LINE
        ));
    }
    let mut requests = Vec::new();
    let mut batch = Vec::new();
    let mut size = base;
    for path in paths {
        let token = serde_json::to_string(&path)
            .map_err(|error| error.to_string())?
            .len();
        if base + token > proto::MAX_LINE {
            return Err(format!(
                "path does not fit in a {}-byte request: {path}",
                proto::MAX_LINE
            ));
        }
        let contribution = token + usize::from(!batch.is_empty());
        if size + contribution > proto::MAX_LINE {
            requests.push(Request::LibraryAdd {
                paths: std::mem::take(&mut batch),
                folder: folder.clone(),
            });
            size = base + token;
        } else {
            size += contribution;
        }
        batch.push(path);
    }
    if !batch.is_empty() || requests.is_empty() {
        requests.push(Request::LibraryAdd {
            paths: batch,
            folder,
        });
    }
    return Ok(requests);
}

#[derive(Default)]
struct AddMerge {
    added: u64,
    skipped: u64,
    results: Vec<Value>,
}

impl AddMerge {
    fn absorb(&mut self, data: Value) -> Result<(), String> {
        let Value::Object(mut fields) = data else {
            return Err("malformed library add response".into());
        };
        let added = fields
            .remove("added")
            .and_then(|value| value.as_u64())
            .ok_or("malformed library add response: missing added")?;
        let skipped = fields
            .remove("skipped")
            .and_then(|value| value.as_u64())
            .ok_or("malformed library add response: missing skipped")?;
        let Some(Value::Array(results)) = fields.remove("results") else {
            return Err("malformed library add response: missing results".into());
        };
        self.added += added;
        self.skipped += skipped;
        self.results.extend(results);
        return Ok(());
    }

    fn into_value(self) -> Value {
        return json!({
            "added": self.added,
            "skipped": self.skipped,
            "results": self.results,
        });
    }
}

fn encode_response(response: &Response) -> String {
    return String::from_utf8_lossy(&proto::encode(response))
        .trim_end()
        .to_string();
}

fn run_library_add(
    stream: &mut UnixStream,
    paths: Vec<String>,
    folder: Option<String>,
    json: bool,
) -> u8 {
    let mut requests = match library_add_requests(paths, folder) {
        Ok(requests) => requests,
        Err(message) => {
            eprintln!("lwctl: {message}");
            return EXIT_USAGE;
        }
    };
    if requests.len() == 1
        && let Some(request) = requests.pop()
    {
        return match exchange(stream, request) {
            Ok((response, raw)) => print_response(&response, &raw, json),
            Err(error) => {
                eprintln!("lwctl: {error}");
                EXIT_ERROR
            }
        };
    }
    let mut totals = AddMerge::default();
    let mut completed = false;
    let mut failure = None;
    for request in requests {
        match exchange(stream, request) {
            Ok((response, _raw)) => match response.body {
                ResponseBody::Ok { data } => match totals.absorb(data) {
                    Ok(()) => completed = true,
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                },
                ResponseBody::Err(body) => {
                    failure = Some(format!("{:?}: {}", body.code, body.message));
                    break;
                }
            },
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    if let Some(error) = failure {
        if completed {
            let response = Response::ok(totals.into_value());
            let raw = encode_response(&response);
            let _ = print_response(&response, &raw, json);
        }
        eprintln!("lwctl: {error}");
        return EXIT_ERROR;
    }
    let response = Response::ok(totals.into_value());
    let raw = encode_response(&response);
    return print_response(&response, &raw, json);
}

fn exchange(stream: &mut UnixStream, request: Request) -> Result<(Response, String), String> {
    let frame = proto::encode(&RequestEnvelope::new(request));
    stream
        .write_all(&frame)
        .map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())?;
    let (response, raw) = read_response(stream)?;
    return Ok((response, raw));
}

fn read_response(stream: &mut UnixStream) -> Result<(Response, String), String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|error| error.to_string())?);
    let mut line = Vec::new();
    reader
        .read_until(b'\n', &mut line)
        .map_err(|error| error.to_string())?;
    if line.is_empty() {
        return Err("app closed the connection".into());
    }
    let raw = String::from_utf8_lossy(&line).trim_end().to_string();
    let response = proto::decode_response(&line).map_err(|error| error.to_string())?;
    return Ok((response, raw));
}

fn print_response(response: &Response, raw: &str, json: bool) -> u8 {
    match &response.body {
        ResponseBody::Ok { data } => {
            if json {
                println!("{raw}");
            } else {
                match serde_json::to_string_pretty(data) {
                    Ok(text) => println!("{text}"),
                    Err(_) => println!("{data}"),
                }
            }
            return EXIT_OK;
        }
        ResponseBody::Err(body) => {
            eprintln!("lwctl: {:?}: {}", body.code, body.message);
            return EXIT_ERROR;
        }
    }
}

fn run_download(stream: &mut UnixStream, request: Request, json: bool) -> u8 {
    let (response, raw) = match exchange(stream, request) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("lwctl: {error}");
            return EXIT_ERROR;
        }
    };
    let data = match &response.body {
        ResponseBody::Ok { data } => data,
        ResponseBody::Err(body) => {
            eprintln!("lwctl: {:?}: {}", body.code, body.message);
            return EXIT_ERROR;
        }
    };
    let Some(id) = data.get("id").and_then(Value::as_str) else {
        return print_response(&response, &raw, json);
    };
    let id = id.to_string();
    if is_terminal(data) {
        return finish_download(data);
    }
    loop {
        std::thread::sleep(POLL_INTERVAL);
        let (status, _raw) = match exchange(stream, Request::DownloadStatus { id: id.clone() }) {
            Ok(result) => result,
            Err(error) => {
                eprintln!("lwctl: {error}");
                return EXIT_ERROR;
            }
        };
        let data = match &status.body {
            ResponseBody::Ok { data } => data,
            ResponseBody::Err(body) => {
                eprintln!("lwctl: {:?}: {}", body.code, body.message);
                return EXIT_ERROR;
            }
        };
        if let Some(progress) = data.get("progress").and_then(Value::as_f64) {
            eprintln!("{:.1}%", progress * 100.0);
        }
        if is_terminal(data) {
            return finish_download(data);
        }
    }
}

fn is_terminal(data: &Value) -> bool {
    return matches!(
        data.get("state").and_then(Value::as_str),
        Some("done" | "error" | "cancelled" | "canceled" | "failed")
    );
}

fn finish_download(data: &Value) -> u8 {
    match data.get("state").and_then(Value::as_str) {
        Some("error" | "failed") => {
            eprintln!("lwctl: download failed");
            return EXIT_ERROR;
        }
        Some("cancelled" | "canceled") => {
            eprintln!("lwctl: download cancelled");
            return EXIT_ERROR;
        }
        _ => {
            match data.get("path").and_then(Value::as_str) {
                Some(path) => println!("{path}"),
                None => println!("{data}"),
            }
            return EXIT_OK;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_add_splits_requests_under_the_line_limit() {
        let paths: Vec<String> = (0..900)
            .map(|index| {
                format!(
                    "/Users/kirill/Movies/Wallpapers Collection/Nature Documentaries/clip-{index:04}.mp4"
                )
            })
            .collect();
        let batch = paths.clone();
        let requests = library_add_requests(paths.clone(), Some("Favorites".into()))
            .expect("split library add");
        assert!(requests.len() > 1);
        let mut joined = Vec::new();
        for request in &requests {
            let Request::LibraryAdd {
                paths: chunk,
                folder,
            } = request
            else {
                panic!("expected library add");
            };
            assert_eq!(folder.as_deref(), Some("Favorites"));
            let frame = proto::encode(&RequestEnvelope::new(request.clone()));
            assert!(frame.len() <= proto::MAX_LINE, "{}", frame.len());
            joined.extend(chunk.iter().cloned());
        }
        assert_eq!(joined, batch);
    }

    #[test]
    fn library_add_measures_escaped_paths_and_preserves_single_request() {
        let paths = vec![
            "/Users/kirill/Movies/\"quoted\" \\ slash.mp4".to_string(),
            "/Users/kirill/Movies/caf\u{00e9} \u{4e16}\u{754c}.mp4".to_string(),
        ];
        let requests = library_add_requests(paths.clone(), None).expect("single");
        assert_eq!(requests.len(), 1);
        let expected = Request::LibraryAdd {
            paths,
            folder: None,
        };
        assert_eq!(requests[0], expected);
        assert_eq!(
            proto::encode(&RequestEnvelope::new(requests[0].clone())),
            proto::encode(&RequestEnvelope::new(expected))
        );

        let escaped: Vec<String> = (0..900)
            .map(|index| format!("/Users/kirill/{}\"{index:04}.mp4", "\"".repeat(60)))
            .collect();
        let requests = library_add_requests(escaped.clone(), None).expect("split escaped");
        let mut joined = Vec::new();
        for request in &requests {
            let Request::LibraryAdd { paths, .. } = request else {
                panic!("expected library add");
            };
            let frame = proto::encode(&RequestEnvelope::new(request.clone()));
            assert!(frame.len() <= proto::MAX_LINE, "{}", frame.len());
            joined.extend(paths.iter().cloned());
        }
        assert!(requests.len() > 1);
        assert_eq!(joined, escaped);
    }

    #[test]
    fn library_add_rejects_a_single_oversized_path() {
        let path = "/".to_string() + &"a".repeat(proto::MAX_LINE);
        let error = library_add_requests(vec![path.clone()], None).expect_err("too long");
        assert!(error.contains("does not fit"), "{error}");
        assert!(error.contains(&path), "{error}");
    }

    #[test]
    fn add_merge_sums_counts_and_concatenates_results() {
        let mut totals = AddMerge::default();
        totals
            .absorb(json!({
                "added": 2,
                "skipped": 1,
                "results": [{"path": "a", "status": "imported"}, {"path": "b", "status": "rejected"}],
            }))
            .expect("first");
        totals
            .absorb(json!({
                "added": 3,
                "skipped": 2,
                "results": [{"path": "c", "status": "imported"}],
            }))
            .expect("second");
        assert_eq!(
            totals.into_value(),
            json!({
                "added": 5,
                "skipped": 3,
                "results": [
                    {"path": "a", "status": "imported"},
                    {"path": "b", "status": "rejected"},
                    {"path": "c", "status": "imported"},
                ],
            })
        );
    }

    #[test]
    fn add_merge_rejects_malformed_reports() {
        let mut totals = AddMerge::default();
        assert!(totals.absorb(json!({"added": 1, "skipped": 0})).is_err());
        assert!(totals.absorb(json!([])).is_err());
    }
}
