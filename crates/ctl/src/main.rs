#[cfg(target_os = "macos")]
mod manual_install;

use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use proto::{
    ApplyTarget, FillMode, Geometry, HotkeyAction, HotkeyScope, KeyCombo, Modifier, PlaylistSchedule, Request,
    RequestEnvelope, Response, ResponseBody, TransitionKind, WorkshopKind, WorkshopSort,
};
use serde_json::Value;

const EXIT_OK: u8 = 0;
const EXIT_ERROR: u8 = 1;
const EXIT_NOT_RUNNING: u8 = 2;
const EXIT_USAGE: u8 = 64;
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_mins(1);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const FRAME_CHUNK: usize = 8192;
const MANUAL_INSTALL_UNKNOWN: &str = "UNKNOWN_REQUIRES_REVIEW";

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
    #[command(about = "Read-only metadata check for a fresh-only manual install; not a restoration certificate")]
    ManualInstallState,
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
    #[command(about = "Legacy unsupported Lock Screen request; no system wallpaper change")]
    LockFollowDesktop,
    #[command(subcommand, about = "Inspect or retry pending library and settings persistence")]
    Persistence(PersistenceCommand),
    #[command(
        subcommand,
        about = "Explicitly plan, apply or restore a static wallpaper on the verified default screen"
    )]
    StaticBaseline(StaticBaselineCommand),
    #[command(subcommand)]
    Library(LibraryCommand),
    #[command(subcommand, about = "Plan and copy managed wallpaper storage; retain the old library")]
    Storage(StorageCommand),
    #[command(subcommand)]
    Folder(FolderCommand),
    #[command(subcommand, about = "Manage named wallpaper playlists and their desktop assignments")]
    Playlist(Box<PlaylistCommand>),
    Apply {
        #[arg(long)]
        item: Option<String>,
        #[command(flatten)]
        target: TargetArgs,
        #[command(flatten)]
        transition: TransitionArgs,
    },
    #[command(about = "Legacy unsupported Desktop and Lock Screen request; changes neither")]
    ApplyBoth {
        item: String,
        #[command(flatten)]
        target: TargetArgs,
        #[arg(long, help = "Legacy flag retained for wire compatibility; requires --target default")]
        everywhere: bool,
        #[arg(long, help = "Legacy sample time in seconds; no system Lock Screen effect")]
        time: Option<f32>,
        #[command(flatten)]
        transition: TransitionArgs,
    },
    SetGeometry {
        item: String,
        #[arg(long, value_enum)]
        mode: FillMode,
        #[arg(long, default_value_t = 0.0)]
        x: f64,
        #[arg(long, default_value_t = 0.0)]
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
    Rotate {
        id: String,
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=3))]
        turns: u8,
    },
    ItemHotkey {
        item: String,
        #[arg(help = "Combo such as ctrl+opt+1; omit to clear the binding")]
        combo: Option<String>,
        #[arg(long, value_enum, default_value_t = HotkeyScope::Desktop, help = "Desktop only; legacy Lock and Both scopes are unsupported")]
        scope: HotkeyScope,
    },
    #[command(about = "List the settings of a scene or a web wallpaper")]
    Properties {
        item: String,
    },
    #[command(about = "Change a setting of a scene or a web wallpaper")]
    SetProperty {
        item: String,
        name: String,
        #[arg(
            help = "New value, JSON or plain text, or the full path of a file; omit to restore the default",
            allow_hyphen_values = true
        )]
        value: Option<String>,
    },
    #[command(subcommand, about = "Search the Wallpaper Engine Workshop and download from it")]
    Workshop(WorkshopCommand),
}

#[derive(Subcommand)]
enum WorkshopCommand {
    Search {
        #[arg(help = "Words, a Workshop link or an item number", num_args = 0..)]
        text: Vec<String>,
        #[arg(long, value_enum, default_value_t = WorkshopKind::Any)]
        kind: WorkshopKind,
        #[arg(long, default_value = "", help = "Required Workshop tag, e.g. Nature or Pixel art")]
        category: String,
        #[arg(long, value_enum, default_value_t = WorkshopSort::Relevance)]
        sort: WorkshopSort,
        #[arg(
            long,
            help = "Include questionable and mature wallpapers (requires workshop_show_mature_results setting)"
        )]
        mature: bool,
        #[arg(long, default_value_t = 1)]
        page: u32,
    },
    Download {
        #[arg(help = "Workshop link or item number")]
        item: String,
        #[arg(long, help = "Download another copy without replacing the existing wallpaper")]
        again: bool,
        #[arg(long)]
        consent: bool,
        #[arg(long, help = "Destination public folder ID; omit to keep unfiled")]
        folder: Option<String>,
        #[arg(long, help = "Submit and exit without streaming progress")]
        no_wait: bool,
    },
    #[command(about = "Get the Wallpaper Engine files scenes need")]
    Files {
        #[arg(long, help = "Use an existing wallpaper_engine folder instead of downloading")]
        folder: Option<std::path::PathBuf>,
        #[arg(long)]
        consent: bool,
        #[arg(long, help = "Submit and exit without streaming progress")]
        no_wait: bool,
    },
    SignOut,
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
    #[command(about = "Copy an external reference into owned storage without changing its original")]
    MakeManaged {
        id: String,
        #[arg(long)]
        consent: bool,
    },
    #[command(about = "Explicitly relink an unavailable external reference to an existing local file")]
    Relink {
        id: String,
        path: std::path::PathBuf,
    },
}

#[derive(Subcommand)]
enum PersistenceCommand {
    Status,
    Retry,
}

#[derive(Subcommand)]
enum StaticBaselineCommand {
    #[command(about = "Read the current static default-screen operation and recovery status")]
    Status,
    #[command(about = "Check eligibility for a public managed image and obtain a fresh one-use proof")]
    Plan {
        #[arg(help = "Wallpaper UUID")]
        item: String,
    },
    #[command(about = "Request the exact planned static wallpaper; requires explicit opt-in and consent")]
    Apply {
        #[arg(help = "Same wallpaper UUID used for the plan")]
        item: String,
        #[arg(long, help = "Fresh opaque proof returned by the plan; never reused")]
        proof: String,
        #[arg(long, help = "Explicitly confirm this static default-screen change (required)")]
        consent: bool,
    },
    #[command(about = "Request restoration of the recorded original; read status for confirmed completion")]
    Restore {
        #[arg(long, help = "Explicitly confirm restoration (required)")]
        consent: bool,
    },
}

#[derive(Subcommand)]
enum StorageCommand {
    #[command(alias = "get")]
    Status,
    #[command(about = "Read-only plan for a fresh library child under the selected folder")]
    Plan {
        parent: std::path::PathBuf,
    },
    #[command(
        about = "Confirm the exact plan ID; retain the old media backup",
        long_about = "Confirm and copy the exact reviewed plan, keeping the old media. After migration, do not open older LiveWall versions against the new manifest; use a verified compatible backup first."
    )]
    Migrate {
        plan: String,
        #[arg(long)]
        consent: bool,
    },
    Cancel {
        plan: String,
    },
}

#[derive(Subcommand)]
enum PlaylistCommand {
    List,
    Create {
        name: String,
        #[arg(long = "item", help = "Wallpaper UUID; repeat in the desired playback order")]
        items: Vec<String>,
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=1440), help = "Timer interval in minutes (retained for other modes)")]
        interval_minutes: u32,
        #[arg(long, help = "Shuffle timer playback (retained for other modes)")]
        shuffle: bool,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        auto_rotate: bool,
        #[command(flatten)]
        options: PlaylistOptionsArgs,
    },
    Update {
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(
            long = "item",
            conflicts_with = "clear_items",
            help = "Replace members with these UUIDs in order; repeat"
        )]
        items: Vec<String>,
        #[arg(long, conflicts_with = "items", help = "Explicitly remove every member")]
        clear_items: bool,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1440), help = "Timer interval in minutes (retained for other modes)")]
        interval_minutes: Option<u32>,
        #[arg(long, action = clap::ArgAction::Set, help = "Shuffle timer playback (retained for other modes)")]
        shuffle: Option<bool>,
        #[arg(long, action = clap::ArgAction::Set)]
        auto_rotate: Option<bool>,
        #[command(flatten)]
        options: PlaylistOptionsArgs,
        #[arg(long, help = "Remove the playlist transition override and use the global transition")]
        clear_transition: bool,
        #[arg(long, help = "Remove this playlist's hotkey", conflicts_with = "hotkey")]
        clear_hotkey: bool,
        #[arg(long, help = "Reject stale changes when the playlist revision differs")]
        expected_revision: Option<u64>,
    },
    Delete {
        id: String,
        #[arg(long, help = "Reject stale deletion when the playlist revision differs")]
        expected_revision: Option<u64>,
    },
    Assign {
        id: String,
        #[command(flatten)]
        target: TargetArgs,
        #[arg(long, help = "Explicitly assign the default playlist to all desktop targets")]
        everywhere: bool,
    },
    Unassign {
        #[command(flatten)]
        target: TargetArgs,
        #[arg(long, help = "Explicitly clear playlist assignment on all desktop targets")]
        everywhere: bool,
    },
}

#[derive(clap::Args)]
struct PlaylistOptionsArgs {
    #[arg(long, value_parser = parse_schedule, help = "timer, manual, or daily/weekly schedule JSON (local time; week starts Monday)")]
    schedule: Option<PlaylistSchedule>,
    #[arg(long, action = clap::ArgAction::Set, help = "Wait for the current video to finish in Timer mode")]
    wait_video_end: Option<bool>,
    #[arg(long, action = clap::ArgAction::Set, help = "Allow automatic schedule changes while playback is paused")]
    change_while_paused: Option<bool>,
    #[arg(long, action = clap::ArgAction::Set, help = "Start at the first member on assignment in Timer or Manual mode")]
    start_first: Option<bool>,
    #[command(flatten)]
    transition: TransitionArgs,
    #[arg(long, value_parser = parse_playlist_hotkey, help = "Desktop hotkey, e.g. ctrl+opt+1")]
    hotkey: Option<KeyCombo>,
}

fn parse_schedule(text: &str) -> Result<PlaylistSchedule, String> {
    let schedule = match text.trim() {
        "timer" => PlaylistSchedule::Timer,
        "manual" => PlaylistSchedule::Manual,
        text => serde_json::from_str(text).map_err(|error| format!("invalid schedule: {error}"))?,
    };
    schedule.validate_shape().map_err(str::to_string)?;
    return Ok(schedule);
}

// The app performs authoritative macOS key, reserved shortcut and conflict validation.
fn parse_playlist_hotkey(text: &str) -> Result<KeyCombo, String> {
    let mut modifiers = Vec::new();
    let mut key = None;
    for token in text.split('+').map(str::trim) {
        let token = token.to_lowercase();
        let modifier = match token.as_str() {
            "ctrl" | "control" | "⌃" => Some(Modifier::Control),
            "opt" | "option" | "alt" | "⌥" => Some(Modifier::Option),
            "cmd" | "command" | "⌘" => Some(Modifier::Command),
            "shift" | "⇧" => Some(Modifier::Shift),
            _ => None,
        };
        if let Some(modifier) = modifier {
            if modifiers.contains(&modifier) {
                return Err("repeated hotkey modifier".into());
            }
            modifiers.push(modifier);
        } else if token.is_empty() || key.replace(token).is_some() {
            return Err("hotkey must contain exactly one non-modifier key".into());
        }
    }
    let key = key.ok_or("hotkey must contain a key")?;
    return Ok(KeyCombo::new(key, modifiers));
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
    Icon {
        id: String,
        icon: Option<String>,
    },
}

#[derive(Subcommand)]
enum SettingsCommand {
    Get,
    Set {
        #[arg(
            help = "JSON object of settings fields to patch",
            long_help = "JSON object of settings fields to patch. If disabling copy_added_files, do not open older LiveWall versions against a library containing references; older versions may treat originals as managed files."
        )]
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
    #[arg(long, help = "Bezier control points as a,b,c,d")]
    bezier: Option<String>,
    #[arg(long, help = "Wipe and wave angle in degrees")]
    angle: Option<f64>,
    #[arg(long, help = "Circle origin: x,y or an alias such as center")]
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
            if !duration.is_finite() {
                return Err("transition duration must be finite".into());
            }
            out.duration = Some(duration);
            any = true;
        }
        if let Some(bezier) = self.bezier {
            out.bezier = Some(proto::parse_bezier(&bezier)?);
            any = true;
        }
        if let Some(angle) = self.angle {
            if !angle.is_finite() {
                return Err("transition angle must be finite".into());
            }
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
            TargetKind::Space => {
                Ok(ApplyTarget::Space { space: self.target_id.ok_or("--target-id is required for --target space")? })
            }
        };
    }
}

#[cfg(target_os = "macos")]
impl manual_install::State {
    fn label(self) -> &'static str {
        match self {
            Self::NoRecognizedLocalEvidence => "NO_RECOGNIZED_LOCAL_EVIDENCE",
            Self::PriorEvidence => "PRIOR_EVIDENCE_REQUIRES_REVIEW",
            Self::Unknown => MANUAL_INSTALL_UNKNOWN,
        }
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            let code = if error.use_stderr() { EXIT_USAGE } else { EXIT_OK };
            return ExitCode::from(code);
        }
    };

    // This fixed command has no profile/argument override and never reaches IPC.
    if matches!(cli.command, Command::ManualInstallState) {
        if cli.json || std::env::args_os().count() != 2 {
            eprintln!("lwctl: manual-install-state takes no arguments or options");
            return ExitCode::from(EXIT_USAGE);
        }
        #[cfg(target_os = "macos")]
        {
            let state = manual_install::state(None);
            println!("{}", state.label());
            return ExitCode::from(if state == manual_install::State::NoRecognizedLocalEvidence {
                EXIT_OK
            } else {
                EXIT_ERROR
            });
        }
        #[cfg(not(target_os = "macos"))]
        {
            println!("{MANUAL_INSTALL_UNKNOWN}");
            return ExitCode::from(EXIT_ERROR);
        }
    }

    let streams = matches!(
        cli.command,
        Command::Download { no_wait: false, .. }
            | Command::Workshop(
                WorkshopCommand::Download { no_wait: false, .. } | WorkshopCommand::Files { no_wait: false, .. }
            )
    );
    let request = match build_request(cli.command) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("lwctl: {message}");
            return ExitCode::from(EXIT_USAGE);
        }
    };

    let frame = match request_frame(request) {
        Ok(frame) => frame,
        Err(message) => {
            eprintln!("lwctl: {message}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let mut stream = match connect() {
        Ok(stream) => stream,
        Err(code) => return ExitCode::from(code),
    };

    if streams {
        let code = run_download(&mut stream, &frame, cli.json);
        return ExitCode::from(code);
    }

    let code = match exchange_frame(&mut stream, &frame) {
        Ok((response, raw)) => print_response(&response, &raw, cli.json),
        Err(error) => {
            eprintln!("lwctl: {error}");
            EXIT_ERROR
        }
    };
    return ExitCode::from(code);
}

fn connect() -> Result<UnixStream, u8> {
    let path = proto::socket_path();
    let stream = match connect_until(&path, CONNECT_TIMEOUT) {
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
    return Ok(stream);
}

fn connect_until(path: &std::path::Path, timeout: Duration) -> io::Result<UnixStream> {
    // connect_timeout starts a nonblocking connection and bounds the wait even
    // when an existing server's listen backlog is full (socket2 is already in
    // the workspace lockfile via Tokio).
    let address = socket2::SockAddr::unix(path)?;
    let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
    socket.connect_timeout(&address, timeout)?;
    let stream = UnixStream::from(std::os::fd::OwnedFd::from(socket));
    stream.peer_addr()?;
    return Ok(stream);
}

fn checked_assignment_target(target: TargetArgs, everywhere: bool) -> Result<ApplyTarget, String> {
    if matches!(target.target, TargetKind::Default) && target.target_id.is_some() {
        return Err("--target-id is only valid for --target space".into());
    }
    let target = target.build()?;
    if everywhere && target != ApplyTarget::Default {
        return Err("--everywhere requires --target default".into());
    }
    return Ok(target);
}

fn playlist_assignment(playlist: Option<String>, target: TargetArgs, everywhere: bool) -> Result<Request, String> {
    let target = checked_assignment_target(target, everywhere)?;
    return Ok(Request::PlaylistAssign { playlist, target, everywhere });
}

fn apply_both_request(
    item: String,
    target: TargetArgs,
    everywhere: bool,
    time: Option<f32>,
    transition: TransitionArgs,
) -> Result<Request, String> {
    if item.trim().is_empty() || time.is_some_and(|time| !time.is_finite() || time < 0.0) {
        return Err("a wallpaper ID and finite nonnegative sample time are required".into());
    }
    let target = checked_assignment_target(target, everywhere)?;
    return Ok(Request::ApplyBoth { item, target, everywhere, time, transition: transition.build()? });
}

fn playlist_request(command: PlaylistCommand) -> Result<Request, String> {
    let request = match command {
        PlaylistCommand::List => Request::PlaylistList,
        PlaylistCommand::Create { name, items, interval_minutes, shuffle, auto_rotate, options } => {
            Request::PlaylistCreate {
                name,
                items,
                interval_minutes,
                shuffle,
                auto_rotate,
                schedule: options.schedule.unwrap_or_default(),
                wait_video_end: options.wait_video_end.unwrap_or(false),
                change_while_paused: options.change_while_paused.unwrap_or(false),
                start_first: options.start_first.unwrap_or(false),
                transition: options.transition.build()?,
                hotkey: options.hotkey,
            }
        }
        PlaylistCommand::Update {
            id,
            name,
            items,
            clear_items,
            interval_minutes,
            shuffle,
            auto_rotate,
            options,
            clear_transition,
            clear_hotkey,
            expected_revision,
        } => {
            let items = if clear_items { Some(Vec::new()) } else { (!items.is_empty()).then_some(items) };
            let transition = options.transition.build()?;
            if clear_transition && transition.is_some() {
                return Err("--clear-transition cannot be combined with transition options".into());
            }
            if name.is_none()
                && items.is_none()
                && interval_minutes.is_none()
                && shuffle.is_none()
                && auto_rotate.is_none()
                && options.schedule.is_none()
                && options.wait_video_end.is_none()
                && options.change_while_paused.is_none()
                && options.start_first.is_none()
                && transition.is_none()
                && !clear_transition
                && options.hotkey.is_none()
                && !clear_hotkey
            {
                return Err("playlist update requires at least one change".into());
            }
            Request::PlaylistUpdate {
                id,
                name,
                items,
                interval_minutes,
                shuffle,
                auto_rotate,
                schedule: options.schedule,
                wait_video_end: options.wait_video_end,
                change_while_paused: options.change_while_paused,
                start_first: options.start_first,
                transition,
                clear_transition,
                hotkey: options.hotkey,
                clear_hotkey,
                expected_revision,
            }
        }
        PlaylistCommand::Delete { id, expected_revision } => Request::PlaylistDelete { id, expected_revision },
        PlaylistCommand::Assign { id, target, everywhere } => playlist_assignment(Some(id), target, everywhere)?,
        PlaylistCommand::Unassign { target, everywhere } => playlist_assignment(None, target, everywhere)?,
    };
    return Ok(request);
}

fn absolute_path(path: std::path::PathBuf) -> Result<String, String> {
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    return path.into_os_string().into_string().map_err(|_| "path is not valid UTF-8".into());
}

fn library_request(command: LibraryCommand) -> Result<Request, String> {
    return Ok(match command {
        LibraryCommand::List => Request::LibraryList,
        LibraryCommand::Add { paths, folder } => Request::LibraryAdd {
            paths: paths.into_iter().map(|path| absolute_path(path.into())).collect::<Result<Vec<_>, _>>()?,
            folder,
        },
        LibraryCommand::Remove { ids } => Request::LibraryRemove { ids },
        LibraryCommand::Rename { id, title } => Request::LibraryRename { id, title },
        LibraryCommand::Move { ids, folder } => Request::LibraryMove { ids, folder },
        LibraryCommand::MakeManaged { id, consent } => Request::LibraryMakeManaged { id, consent },
        LibraryCommand::Relink { id, path } => Request::LibraryRelink { id, path: absolute_path(path)? },
    });
}

fn storage_request(command: StorageCommand) -> Result<Request, String> {
    return Ok(match command {
        StorageCommand::Status => Request::StorageGet,
        StorageCommand::Plan { parent } => Request::StoragePlan { parent: absolute_path(parent)? },
        StorageCommand::Migrate { plan, consent } => Request::StorageMigrate { plan, consent },
        StorageCommand::Cancel { plan } => Request::StorageCancel { plan },
    });
}

fn static_baseline_identifier(value: &str) -> bool {
    // Treat the one-use proof as opaque; the running app checks its exact
    // identity, expiry and scope. Refuse malformed/oversize input before IPC
    // without printing either user-supplied value in a diagnostic.
    return !value.is_empty() && value.len() <= 128 && value.bytes().all(|byte| byte.is_ascii_graphic());
}

fn static_baseline_request(command: StaticBaselineCommand) -> Result<Request, String> {
    return Ok(match command {
        StaticBaselineCommand::Status => Request::StaticBaselineStatus,
        StaticBaselineCommand::Plan { item } => {
            if !static_baseline_identifier(&item) {
                return Err("a valid wallpaper ID is required".into());
            }
            Request::StaticBaselinePlan { item }
        }
        StaticBaselineCommand::Apply { item, proof, consent } => {
            if !consent {
                return Err("static baseline apply requires explicit --consent".into());
            }
            if !static_baseline_identifier(&item) || !static_baseline_identifier(&proof) {
                return Err("a valid wallpaper ID and fresh proof are required".into());
            }
            Request::StaticBaselineApply { item, proof, consent }
        }
        StaticBaselineCommand::Restore { consent } => {
            if !consent {
                return Err("static baseline restore requires explicit --consent".into());
            }
            Request::StaticBaselineRestore { consent }
        }
    });
}

fn build_request(command: Command) -> Result<Request, String> {
    let request = match command {
        Command::ManualInstallState => {
            return Err("manual-install-state is a local metadata check, not an IPC request".into());
        }
        Command::Pause => Request::Pause,
        Command::Resume => Request::Resume,
        Command::TogglePause => Request::TogglePause,
        Command::Mute => Request::Mute,
        Command::Unmute => Request::Unmute,
        Command::Next { transition } => Request::Next { transition: transition.build()? },
        Command::Previous { transition } => Request::Previous { transition: transition.build()? },
        Command::Random { transition } => Request::Random { transition: transition.build()? },
        Command::Status => Request::Status,
        Command::Current => Request::Current,
        Command::Quit => Request::Quit,
        Command::Spaces => Request::Spaces,
        Command::Windows => Request::Windows,
        Command::Desktop => Request::Desktop,
        Command::Rules => Request::Rules,
        Command::Lock => Request::Lock,
        Command::LockFollowDesktop => Request::LockFollowDesktop,
        Command::Persistence(PersistenceCommand::Status) => Request::PersistenceGet,
        Command::Persistence(PersistenceCommand::Retry) => Request::PersistenceRetry,
        Command::StaticBaseline(command) => static_baseline_request(command)?,
        Command::Library(command) => library_request(command)?,
        Command::Storage(command) => storage_request(command)?,
        Command::Playlist(command) => playlist_request(*command)?,
        Command::Folder(command) => match command {
            FolderCommand::Create { name } => Request::FolderCreate { name },
            FolderCommand::Rename { id, name } => Request::FolderRename { id, name },
            FolderCommand::Delete { id } => Request::FolderDelete { id },
            FolderCommand::Lock { id, locked, hidden } => Request::FolderLock { id, locked, hidden },
            FolderCommand::Icon { id, icon } => Request::FolderIcon { id, icon },
        },
        Command::Apply { item, target, transition } => {
            Request::Apply { item, target: target.build()?, transition: transition.build()? }
        }
        Command::ApplyBoth { item, target, everywhere, time, transition } => {
            apply_both_request(item, target, everywhere, time, transition)?
        }
        Command::SetGeometry { item, mode, x, y, zoom } => {
            Request::SetGeometry { item, mode, geometry: Geometry { x, y, zoom } }
        }
        Command::SetItem { item, volume, speed, muted, still_time } => {
            Request::SetItem { item, volume, speed, muted, still_time }
        }
        Command::Settings(command) => match command {
            SettingsCommand::Get => Request::SettingsGet,
            SettingsCommand::Set { patch } => {
                let patch: Value = serde_json::from_str(&patch).map_err(|error| error.to_string())?;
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
        Command::Rotate { id, turns } => Request::Rotate { id, turns },
        Command::ItemHotkey { item, combo, scope } => Request::ItemHotkey { item, combo, scope },
        Command::Properties { item } => Request::Properties { item },
        Command::SetProperty { item, name, value } => {
            let value = value.map(|text| serde_json::from_str(&text).unwrap_or(Value::String(text)));
            Request::SetProperty { item, name, value }
        }
        Command::Workshop(command) => match command {
            WorkshopCommand::Search { text, kind, category, sort, mature, page } => {
                Request::WorkshopSearch { text: text.join(" "), kind, category, sort, mature, page }
            }
            WorkshopCommand::Download { item, consent, again, folder, .. } => {
                Request::WorkshopDownload { item, consent, again, folder }
            }
            WorkshopCommand::Files { folder, consent, .. } => {
                let folder = folder.map(|folder| std::path::absolute(&folder).unwrap_or(folder));
                Request::WorkshopFiles { folder: folder.map(|folder| folder.to_string_lossy().into_owned()), consent }
            }
            WorkshopCommand::SignOut => Request::WorkshopSignOut,
        },
    };
    return Ok(request);
}

fn request_frame(request: Request) -> Result<Vec<u8>, String> {
    request.validate_ipc().map_err(str::to_string)?;
    return proto::encode_request(&RequestEnvelope::new(request)).map_err(|error| error.to_string());
}

fn exchange(stream: &mut UnixStream, request: Request) -> Result<(Response, String), String> {
    return exchange_frame(stream, &request_frame(request)?);
}

fn exchange_frame(stream: &mut UnixStream, frame: &[u8]) -> Result<(Response, String), String> {
    write_frame(stream, frame, TIMEOUT)?;
    return read_response(stream);
}

fn remaining(started: Instant, timeout: Duration) -> Result<Duration, String> {
    return timeout
        .checked_sub(started.elapsed())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| "IPC frame deadline exceeded".into());
}

fn wait_ready(stream: &UnixStream, events: libc::c_short, started: Instant, timeout: Duration) -> Result<(), String> {
    // Darwin may reject changing a socket timeout after its peer has closed,
    // even while a valid response remains buffered. Nonblocking I/O + poll
    // uses one absolute deadline and still reads those bytes/EOF correctly.
    let mut fd = libc::pollfd { fd: stream.as_raw_fd(), events, revents: 0 };
    loop {
        let millis = i32::try_from(remaining(started, timeout)?.as_millis()).unwrap_or(i32::MAX).max(1);
        // SAFETY: fd is an initialized single pollfd and the stream is live.
        let ready = unsafe { libc::poll(&raw mut fd, 1, millis) };
        if ready > 0 {
            if fd.revents & libc::POLLNVAL != 0 {
                return Err("invalid IPC socket".into());
            }
            // POLLHUP/POLLERR are also readiness: let the next actual I/O
            // return EOF or a concrete socket error, not a fabricated timeout.
            return Ok(());
        }
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != ErrorKind::Interrupted {
                return Err(error.to_string());
            }
        }
    }
}

fn write_frame(stream: &mut UnixStream, mut frame: &[u8], timeout: Duration) -> Result<(), String> {
    if frame.len() > proto::MAX_LINE || frame.last() != Some(&b'\n') {
        return Err("invalid or oversized IPC request frame".into());
    }
    stream.set_nonblocking(true).map_err(|error| error.to_string())?;
    let started = Instant::now();
    while !frame.is_empty() {
        remaining(started, timeout)?;
        match stream.write(frame) {
            Ok(0) => return Err("app closed the connection while writing".into()),
            Ok(written) => frame = &frame[written..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => wait_ready(stream, libc::POLLOUT, started, timeout)?,
            Err(error) => return Err(error.to_string()),
        }
    }
    return Ok(());
}

fn read_response_frame(stream: &mut UnixStream, limit: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    stream.set_nonblocking(true).map_err(|error| error.to_string())?;
    let started = Instant::now();
    let mut frame = Vec::new();
    let mut chunk = [0; FRAME_CHUNK];
    loop {
        let room = limit.saturating_sub(frame.len()).min(FRAME_CHUNK);
        if room == 0 {
            return Err(format!("IPC response exceeds the {limit}-byte limit"));
        }
        remaining(started, timeout)?;
        let count = match stream.read(&mut chunk[..room]) {
            Ok(0) if frame.is_empty() => return Err("app closed the connection".into()),
            Ok(0) => return Err("app sent an incomplete response frame".into()),
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                wait_ready(stream, libc::POLLIN, started, timeout)?;
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        // Request/response is strictly sequential; a server must not send an
        // unsolicited second frame in the same response. Never drop extra
        // buffered bytes and then accept an unrelated later reply.
        let newline = chunk[..count].iter().position(|byte| *byte == b'\n');
        if newline.is_some_and(|offset| offset + 1 != count) {
            return Err("app sent unexpected data after a response frame".into());
        }
        let needed = frame.len() + count;
        if needed > frame.capacity() {
            let capacity = needed.max(frame.capacity().saturating_mul(2)).min(limit);
            frame.try_reserve_exact(capacity - frame.len()).map_err(|error| error.to_string())?;
        }
        frame.extend_from_slice(&chunk[..count]);
        if newline.is_some() {
            return Ok(frame);
        }
    }
}

fn read_response(stream: &mut UnixStream) -> Result<(Response, String), String> {
    let line = read_response_frame(stream, proto::MAX_RESPONSE_LINE, TIMEOUT)?;
    let response = proto::decode_response(&line).map_err(|error| error.to_string())?;
    if response.v != proto::PROTOCOL_VERSION {
        return Err(format!("unsupported response protocol version {}", response.v));
    }
    // The UTF-8 bytes already belong to this client. Reuse their allocation
    // instead of duplicating a potentially large library frame for --json.
    let mut raw = String::from_utf8(line).map_err(|error| error.to_string())?;
    raw.truncate(raw.trim_end().len());
    return Ok((response, raw));
}

fn print_response(response: &Response, raw: &str, json: bool) -> u8 {
    match &response.body {
        ResponseBody::Ok { data } => {
            let mut out = io::stdout().lock();
            let result = if json {
                writeln!(out, "{raw}")
            } else {
                serde_json::to_writer_pretty(&mut out, data)
                    .map_err(io::Error::other)
                    .and_then(|()| out.write_all(b"\n"))
            };
            if let Err(error) = result {
                eprintln!("lwctl: cannot write response: {error}");
                return EXIT_ERROR;
            }
            return EXIT_OK;
        }
        ResponseBody::Err(body) => {
            eprintln!("lwctl: {:?}: {}", body.code, body.message);
            return EXIT_ERROR;
        }
    }
}

fn run_download(stream: &mut UnixStream, frame: &[u8], json: bool) -> u8 {
    let (response, raw) = match exchange_frame(stream, frame) {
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
    let mut shown = None;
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
        if let Some(code) = data.get("code") {
            if shown.as_ref() != Some(code) {
                eprintln!("{}", draw_code(code));
                eprintln!("Scan the code with the Steam app on your phone to sign in.");
                shown = Some(code.clone());
            }
            continue;
        }
        if let Some(progress) = data.get("progress").and_then(Value::as_f64) {
            eprintln!("{:.1}%", progress * 100.0);
        }
        if is_terminal(data) {
            return finish_download(data);
        }
    }
}

// Two rows of the code share a line of text, so it stays square; light parts are drawn, as terminals are mostly dark.
fn draw_code(code: &Value) -> String {
    let rows = code.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
    let rows: Vec<&[u8]> = rows.iter().filter_map(Value::as_str).map(str::as_bytes).collect();
    let mut out = String::new();
    for pair in rows.chunks(2) {
        for (column, upper) in pair[0].iter().enumerate() {
            let lower = pair.get(1).and_then(|row| row.get(column)).copied().unwrap_or(b'1');
            out.push(match (*upper == b'0', lower == b'0') {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push('\n');
    }
    return out;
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
            eprintln!(
                "lwctl: download failed: {}",
                data.get("reason").and_then(Value::as_str).unwrap_or("unknown reason")
            );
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
    use serde_json::json;

    use super::*;

    fn request(words: &[&str]) -> Request {
        let words = std::iter::once("lwctl").chain(words.iter().copied());
        return build_request(Cli::try_parse_from(words).expect("parse").command).expect("request");
    }

    #[test]
    fn playlist_commands_preserve_order_and_distinguish_partial_update_from_clear() {
        assert_eq!(request(&["playlist", "list"]), Request::PlaylistList);
        assert_eq!(
            request(&["playlist", "create", "Rain"]),
            Request::PlaylistCreate {
                name: "Rain".into(),
                items: vec![],
                interval_minutes: 30,
                shuffle: false,
                auto_rotate: true,
                schedule: PlaylistSchedule::Timer,
                wait_video_end: false,
                change_while_paused: false,
                start_first: false,
                transition: None,
                hotkey: None,
            }
        );
        assert_eq!(
            request(&[
                "playlist",
                "create",
                "Night",
                "--item",
                "b",
                "--item",
                "a",
                "--interval-minutes",
                "5",
                "--shuffle",
                "--auto-rotate",
                "false"
            ]),
            Request::PlaylistCreate {
                name: "Night".into(),
                items: vec!["b".into(), "a".into()],
                interval_minutes: 5,
                shuffle: true,
                auto_rotate: false,
                schedule: PlaylistSchedule::Timer,
                wait_video_end: false,
                change_while_paused: false,
                start_first: false,
                transition: None,
                hotkey: None,
            }
        );
        assert_eq!(
            request(&[
                "playlist",
                "update",
                "p",
                "--name",
                "Renamed",
                "--shuffle",
                "false",
                "--expected-revision",
                "4"
            ]),
            Request::PlaylistUpdate {
                id: "p".into(),
                name: Some("Renamed".into()),
                items: None,
                interval_minutes: None,
                shuffle: Some(false),
                auto_rotate: None,
                schedule: None,
                wait_video_end: None,
                change_while_paused: None,
                start_first: None,
                transition: None,
                clear_transition: false,
                hotkey: None,
                clear_hotkey: false,
                expected_revision: Some(4)
            }
        );
        assert!(
            matches!(request(&["playlist", "update", "p", "--clear-items"]), Request::PlaylistUpdate { items: Some(items), .. } if items.is_empty())
        );
        assert_eq!(
            request(&["playlist", "delete", "p", "--expected-revision", "5"]),
            Request::PlaylistDelete { id: "p".into(), expected_revision: Some(5) }
        );
        assert_eq!(
            request(&["playlist", "assign", "p", "--everywhere"]),
            Request::PlaylistAssign { playlist: Some("p".into()), target: ApplyTarget::Default, everywhere: true }
        );
        assert_eq!(
            request(&["playlist", "unassign", "--target", "space", "--target-id", "s"]),
            Request::PlaylistAssign {
                playlist: None,
                target: ApplyTarget::Space { space: "s".into() },
                everywhere: false
            }
        );
    }

    #[test]
    fn recurring_calendar_options_and_override_clears_are_real_requests() {
        let schedule = r#"{"kind":"daily","slots":[{"id":"slot","start-minute":0,"item":"wall"}]}"#;
        let create = request(&[
            "playlist",
            "create",
            "Rain",
            "--schedule",
            schedule,
            "--wait-video-end",
            "true",
            "--change-while-paused",
            "false",
            "--start-first",
            "true",
            "--transition",
            "fade",
            "--duration",
            "2.5",
            "--hotkey",
            "ctrl+opt+1",
        ]);
        assert!(
            matches!(create, Request::PlaylistCreate { schedule: PlaylistSchedule::Daily { slots }, wait_video_end: true, change_while_paused: false, start_first: true, transition: Some(transition), hotkey: Some(hotkey), .. }
            if slots[0].item == "wall" && transition.kind == Some(TransitionKind::Fade) && transition.duration == Some(2.5) && hotkey == KeyCombo::new("1", vec![Modifier::Control, Modifier::Option]))
        );
        let update = request(&[
            "playlist",
            "update",
            "p",
            "--schedule",
            "manual",
            "--wait-video-end",
            "false",
            "--clear-hotkey",
            "--clear-transition",
        ]);
        assert!(matches!(
            update,
            Request::PlaylistUpdate {
                schedule: Some(PlaylistSchedule::Manual),
                wait_video_end: Some(false),
                change_while_paused: None,
                start_first: None,
                transition: None,
                hotkey: None,
                clear_transition: true,
                clear_hotkey: true,
                ..
            }
        ));
        assert!(matches!(
            request(&["playlist", "update", "p", "--schedule", "timer"]),
            Request::PlaylistUpdate { schedule: Some(PlaylistSchedule::Timer), .. }
        ));
    }

    #[test]
    fn storage_and_reference_commands_preserve_explicit_consent_and_selected_identity() {
        assert_eq!(request(&["storage", "status"]), Request::StorageGet);
        assert_eq!(
            request(&["storage", "plan", "/Volumes/Test"]),
            Request::StoragePlan { parent: "/Volumes/Test".into() }
        );
        assert_eq!(request(&["storage", "migrate", "p"]), Request::StorageMigrate { plan: "p".into(), consent: false });
        assert_eq!(
            request(&["storage", "migrate", "p", "--consent"]),
            Request::StorageMigrate { plan: "p".into(), consent: true }
        );
        assert_eq!(request(&["storage", "cancel", "p"]), Request::StorageCancel { plan: "p".into() });
        assert_eq!(
            request(&["library", "make-managed", "i"]),
            Request::LibraryMakeManaged { id: "i".into(), consent: false }
        );
        assert_eq!(
            request(&["library", "make-managed", "i", "--consent"]),
            Request::LibraryMakeManaged { id: "i".into(), consent: true }
        );
        assert_eq!(
            request(&["library", "relink", "i", "/external/image.png"]),
            Request::LibraryRelink { id: "i".into(), path: "/external/image.png".into() }
        );
    }

    #[test]
    fn atomic_apply_and_persistence_commands_do_not_change_old_lock_or_apply() {
        assert_eq!(request(&["persistence", "status"]), Request::PersistenceGet);
        assert_eq!(request(&["persistence", "retry"]), Request::PersistenceRetry);
        assert_eq!(request(&["lock"]), Request::Lock);
        assert_eq!(request(&["lock-follow-desktop"]), Request::LockFollowDesktop);
        assert_eq!(
            request(&["apply", "--item", "i"]),
            Request::Apply { item: Some("i".into()), target: ApplyTarget::Default, transition: None }
        );
        assert_eq!(
            request(&["apply-both", "i"]),
            Request::ApplyBoth {
                item: "i".into(),
                target: ApplyTarget::Default,
                everywhere: false,
                time: None,
                transition: None
            }
        );
        assert_eq!(
            request(&["apply-both", "i", "--everywhere", "--time", "1.25"]),
            Request::ApplyBoth {
                item: "i".into(),
                target: ApplyTarget::Default,
                everywhere: true,
                time: Some(1.25),
                transition: None
            }
        );
        assert_eq!(
            request(&["apply-both", "i", "--target", "space", "--target-id", "s", "--transition", "fade"]),
            Request::ApplyBoth {
                item: "i".into(),
                target: ApplyTarget::Space { space: "s".into() },
                everywhere: false,
                time: None,
                transition: Some(proto::Transition {
                    kind: Some(TransitionKind::Fade),
                    ..proto::Transition::default()
                })
            }
        );
    }

    #[test]
    fn static_baseline_commands_are_explicit_and_never_ordinary_apply() {
        assert_eq!(request(&["static-baseline", "status"]), Request::StaticBaselineStatus);
        assert_eq!(request(&["static-baseline", "plan", "i"]), Request::StaticBaselinePlan { item: "i".into() });
        assert_eq!(
            request(&["static-baseline", "apply", "i", "--proof", "opaque:token", "--consent"]),
            Request::StaticBaselineApply { item: "i".into(), proof: "opaque:token".into(), consent: true }
        );
        assert_eq!(
            request(&["static-baseline", "restore", "--consent"]),
            Request::StaticBaselineRestore { consent: true }
        );
        assert_eq!(
            request(&["apply", "--item", "i"]),
            Request::Apply { item: Some("i".into()), target: ApplyTarget::Default, transition: None }
        );
        assert!(static_baseline_identifier(&"a".repeat(128)));
        for invalid in [String::new(), "a b".into(), "a\n".into(), "ü".into(), "a".repeat(129)] {
            assert!(!static_baseline_identifier(&invalid));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn labels_are_fixed_informational_and_not_restoration_certificates() {
        use manual_install::State;

        assert_eq!(State::NoRecognizedLocalEvidence.label(), "NO_RECOGNIZED_LOCAL_EVIDENCE");
        assert_eq!(State::PriorEvidence.label(), "PRIOR_EVIDENCE_REQUIRES_REVIEW");
        assert_eq!(State::Unknown.label(), "UNKNOWN_REQUIRES_REVIEW");
    }

    #[test]
    fn manual_install_state_is_never_an_ipc_request() {
        let cli = Cli::try_parse_from(["lwctl", "manual-install-state"]).unwrap();
        assert!(matches!(cli.command, Command::ManualInstallState));
        assert!(build_request(cli.command).is_err());
        assert!(Cli::try_parse_from(["lwctl", "manual-install-state", "other"]).is_err());
    }

    #[test]
    fn request_bound_and_nonfinite_parameters_fail_before_connect() {
        let oversized = Request::LibraryAdd { paths: vec!["x".repeat(4096); 300], folder: None };
        assert!(request_frame(oversized).unwrap_err().contains("frame exceeds"));
        let oversized = Request::LibraryAdd { paths: vec!["a.png".into(); proto::MAX_IMPORT_PATHS + 1], folder: None };
        assert!(request_frame(oversized).unwrap_err().contains("2048"));
        assert!(request_frame(request(&["set-item", "i", "--volume", "NaN"])).is_err());
        assert!(request_frame(request(&["set-geometry", "i", "--mode", "custom", "--zoom", "inf"])).is_err());
    }

    #[test]
    fn response_frame_exact_limit_and_overflow_are_bounded_without_truncation() {
        let pair = || UnixStream::pair().unwrap();
        let (mut client, mut server) = pair();
        server.write_all(b"1234567\n").unwrap();
        assert_eq!(read_response_frame(&mut client, 8, Duration::from_secs(1)).unwrap(), b"1234567\n");
        let (mut client, mut server) = pair();
        server.write_all(b"12345678\n").unwrap();
        assert!(read_response_frame(&mut client, 8, Duration::from_secs(1)).unwrap_err().contains("8-byte limit"));
        let (mut client, mut server) = pair();
        server.write_all(b"a\nb\n").unwrap();
        assert!(read_response_frame(&mut client, 8, Duration::from_secs(1)).unwrap_err().contains("unexpected data"));
    }

    #[test]
    fn slowly_dripping_socket_cannot_extend_the_absolute_response_deadline() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let worker = std::thread::spawn(move || {
            for _ in 0..50 {
                if server.write_all(b" ").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let start = Instant::now();
        let result = read_response_frame(&mut client, 1024, Duration::from_millis(80));
        assert!(result.unwrap_err().contains("deadline"));
        assert!(start.elapsed() < Duration::from_millis(400));
        drop(client);
        worker.join().unwrap();
    }

    #[test]
    fn unread_socket_cannot_extend_the_absolute_request_write_deadline() {
        let (mut client, _server) = UnixStream::pair().unwrap();
        socket2::SockRef::from(&client).set_send_buffer_size(4096).unwrap();
        let mut frame = vec![b'x'; proto::MAX_LINE];
        *frame.last_mut().unwrap() = b'\n';
        let started = Instant::now();
        assert!(write_frame(&mut client, &frame, Duration::from_millis(80)).unwrap_err().contains("deadline"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn workshop_commands_become_requests() {
        let search = request(&["workshop", "search", "night", "lake", "--kind", "scene", "--page", "2"]);
        let expected = Request::WorkshopSearch {
            text: "night lake".into(),
            kind: WorkshopKind::Scene,
            category: String::new(),
            sort: WorkshopSort::Relevance,
            mature: false,
            page: 2,
        };
        assert_eq!(search, expected);
        let tagged = request(&["workshop", "search", "--category", "Pixel art", "--sort", "updated"]);
        assert!(
            matches!(tagged, Request::WorkshopSearch { category, sort: WorkshopSort::Updated, .. } if category == "Pixel art")
        );
        let download =
            Request::WorkshopDownload { item: "3263183365".into(), consent: true, again: false, folder: None };
        assert_eq!(
            request(&["workshop", "download", "3263183365", "--folder", "folder"]),
            Request::WorkshopDownload {
                item: "3263183365".into(),
                consent: false,
                again: false,
                folder: Some("folder".into())
            }
        );
        assert_eq!(request(&["workshop", "download", "3263183365", "--consent"]), download);
        assert!(matches!(
            request(&["workshop", "download", "3263183365", "--again"]),
            Request::WorkshopDownload { again: true, .. }
        ));
        assert_eq!(request(&["workshop", "sign-out"]), Request::WorkshopSignOut);
    }

    #[test]
    fn setting_values_are_json_or_text() {
        let value = |words: &[&str]| match request(&[&["set-property", "a", "speed"], words].concat()) {
            Request::SetProperty { value, .. } => value,
            other => panic!("{other:?}"),
        };
        assert_eq!(value(&["2.5"]), Some(json!(2.5)));
        assert_eq!(value(&["-1"]), Some(json!(-1)));
        assert_eq!(value(&["true"]), Some(json!(true)));
        assert_eq!(value(&["0.5 0.1 1"]), Some(json!("0.5 0.1 1")));
        assert_eq!(value(&[]), None);
    }

    #[test]
    fn a_code_is_drawn_two_rows_per_line() {
        let code = json!({ "size": 3, "rows": ["010", "110", "001"] });
        assert_eq!(draw_code(&code), "▀ █\n▀▀ \n");
        assert_eq!(draw_code(&json!({})), "");
    }
}
