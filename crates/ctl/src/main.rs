use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use proto::{
    ApplyTarget, ErrorBody, ErrorCode, FillMode, Geometry, HotkeyAction, HotkeyScope, KeyCombo, Modifier,
    PlaylistSchedule, Request, RequestEnvelope, Response, ResponseBody, TransitionKind, WorkshopKind, WorkshopSort,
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

#[derive(Parser)]
#[command(name = "lwctl", version, about = "Control the running LiveWall app")]
struct Cli {
    #[arg(
        long,
        global = true,
        help = "Print the answer as one line of JSON; errors and the progress of a download stay plain text"
    )]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Pause the wallpapers")]
    Pause,
    #[command(about = "Play the wallpapers again")]
    Resume,
    #[command(about = "Pause or play the wallpapers")]
    TogglePause,
    #[command(about = "Mute all wallpapers")]
    Mute,
    #[command(about = "Let the wallpapers play their sound")]
    Unmute,
    #[command(about = "Show the next wallpaper on the current desktop")]
    Next {
        #[command(flatten)]
        transition: TransitionArgs,
    },
    #[command(about = "Show the previous wallpaper on the current desktop")]
    Previous {
        #[command(flatten)]
        transition: TransitionArgs,
    },
    #[command(about = "Show a random wallpaper on the current desktop")]
    Random {
        #[command(flatten)]
        transition: TransitionArgs,
    },
    #[command(about = "Show whether LiveWall plays, and why not")]
    Status,
    #[command(about = "Show the wallpaper of the current desktop")]
    Current,
    #[command(about = "Quit LiveWall and put your own desktop pictures back")]
    Quit,
    #[command(about = "List the desktops of the primary display")]
    Spaces,
    #[command(about = "List what every desktop of every display shows")]
    Windows,
    #[command(about = "List the pictures macOS has for every desktop")]
    Desktop,
    #[command(about = "Show which pause rules apply now")]
    Rules,
    #[command(about = "Lock the private folders")]
    Lock,
    #[command(about = "Let the Lock Screen follow the desktop again")]
    LockFollowDesktop,
    #[command(subcommand, about = "Show whether everything is saved, or save again")]
    Persistence(PersistenceCommand),
    #[command(subcommand, about = "List, add, remove, rename and move wallpapers")]
    Library(LibraryCommand),
    #[command(subcommand, about = "Move the wallpaper files to another folder or disk")]
    Storage(StorageCommand),
    #[command(subcommand, about = "Create, rename, lock and delete folders")]
    Folder(FolderCommand),
    #[command(subcommand, about = "Create, change and delete playlists, and choose where they play")]
    Playlist(Box<PlaylistCommand>),
    #[command(about = "Set the wallpaper, or remove it without --item")]
    Apply {
        #[arg(long)]
        item: Option<String>,
        #[command(flatten)]
        target: TargetArgs,
        #[command(flatten)]
        transition: TransitionArgs,
    },
    #[command(about = "Show one wallpaper on the desktop and the Lock Screen")]
    ApplyBoth {
        item: String,
        #[command(flatten)]
        target: TargetArgs,
        #[arg(long, help = "Also replace the wallpapers of single desktops; requires --target default")]
        everywhere: bool,
        #[arg(long, help = "Moment of the wallpaper for the Lock Screen, in seconds")]
        time: Option<f32>,
        #[command(flatten)]
        transition: TransitionArgs,
    },
    #[command(about = "Change how a wallpaper fills the screen")]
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
    #[command(about = "Change the volume, speed and still frame of a wallpaper")]
    SetItem {
        item: String,
        #[arg(long, help = "0 to 1")]
        volume: Option<f32>,
        #[arg(long, help = "0.25 to 4")]
        speed: Option<f32>,
        #[arg(long)]
        muted: Option<bool>,
        #[arg(long)]
        still_time: Option<f32>,
    },
    #[command(subcommand, about = "Show or change the settings")]
    Settings(SettingsCommand),
    #[command(subcommand, about = "Show or change the shortcuts of LiveWall")]
    Hotkeys(HotkeysCommand),
    #[command(subcommand, about = "Show or change whether LiveWall opens at login")]
    LoginItem(LoginItemCommand),
    #[command(about = "Show what the menu in the menu bar contains")]
    Menu,
    #[command(about = "Show which video and Workshop download tools are installed")]
    Tools,
    #[command(about = "Install a video or Workshop download tool")]
    ToolsInstall {
        #[arg(help = "ffmpeg, yt-dlp or deno (Homebrew), or depot-downloader (pinned download)")]
        tool: String,
        #[arg(long, help = "Agree to the installation")]
        consent: bool,
    },
    #[command(about = "Show whether this Mac can play a file")]
    Probe { path: std::path::PathBuf },
    #[command(about = "Download a video from a link")]
    Download {
        url: String,
        #[arg(long, help = "Agree to install what the download needs")]
        consent: bool,
        #[arg(long, help = "Submit and exit without streaming progress")]
        no_wait: bool,
    },
    #[command(about = "Show how far a download is")]
    DownloadStatus { id: String },
    #[command(about = "Stop a download")]
    DownloadCancel { id: String },
    #[command(about = "Convert a video for this Mac")]
    Optimize { id: String },
    #[command(about = "Show how far a conversion is")]
    OptimizeStatus { id: String },
    #[command(about = "Stop a conversion")]
    OptimizeCancel { id: String },
    #[command(about = "List the downloads")]
    Downloads,
    #[command(about = "Turn a video or an image by 90 degrees")]
    Rotate {
        id: String,
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=3))]
        turns: u8,
    },
    #[command(about = "Give a wallpaper a shortcut, or clear it")]
    ItemHotkey {
        item: String,
        #[arg(help = "Combo such as ctrl+opt+1; omit to clear the binding")]
        combo: Option<String>,
        #[arg(long, value_enum, default_value_t = HotkeyScope::Desktop, help = "What the shortcut switches")]
        scope: HotkeyScope,
    },
    #[command(about = "List the settings of a scene or a web wallpaper")]
    Properties { item: String },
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
    #[command(about = "Search the Workshop")]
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
    #[command(about = "Download a wallpaper into the library")]
    Download {
        #[arg(help = "Workshop link or item number")]
        item: String,
        #[arg(long, help = "Download another copy without replacing the existing wallpaper")]
        again: bool,
        #[arg(long, help = "Agree to install what the download needs")]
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
        #[arg(long, help = "Agree to install what the download needs")]
        consent: bool,
        #[arg(long, help = "Submit and exit without streaming progress")]
        no_wait: bool,
    },
    #[command(about = "Forget the Steam account")]
    SignOut,
}

#[derive(Subcommand)]
enum LibraryCommand {
    #[command(about = "List the wallpapers and folders with their IDs")]
    List,
    #[command(about = "Add files, or folders of Wallpaper Engine wallpapers")]
    Add {
        paths: Vec<String>,
        #[arg(long, help = "ID of the folder to put them into")]
        folder: Option<String>,
    },
    #[command(about = "Remove wallpapers; linked files stay where they are")]
    Remove { ids: Vec<String> },
    #[command(about = "Give a wallpaper another name")]
    Rename {
        id: String,
        #[arg(long)]
        title: String,
    },
    #[command(about = "Put wallpapers into a folder, or out of it without --folder")]
    Move {
        ids: Vec<String>,
        #[arg(long)]
        folder: Option<String>,
    },
    #[command(about = "Copy a linked file into the library; the original stays where it is")]
    MakeManaged {
        id: String,
        #[arg(long, help = "Agree to copy the file")]
        consent: bool,
    },
    #[command(about = "Choose the file of a linked wallpaper again after it has moved or changed")]
    Relink { id: String, path: std::path::PathBuf },
}

#[derive(Subcommand)]
enum PersistenceCommand {
    #[command(about = "Show whether everything is saved")]
    Status,
    #[command(about = "Try to save again what could not be saved")]
    Retry,
}

#[derive(Subcommand)]
enum StorageCommand {
    #[command(alias = "get", about = "Show where the files are and how far a move is")]
    Status,
    #[command(about = "Check whether the files can move to a folder; changes nothing")]
    Plan { parent: std::path::PathBuf },
    #[command(
        about = "Copy the files as planned; the old ones stay as a backup",
        long_about = "Copy the files as planned; the old ones stay as a backup. Do not open the library with LiveWall 2.3.0 or older afterwards."
    )]
    Migrate {
        plan: String,
        #[arg(long, help = "Agree to the move as it is planned")]
        consent: bool,
    },
    #[command(about = "Stop a move; the files stay where they were")]
    Cancel { plan: String },
}

#[derive(Subcommand)]
enum PlaylistCommand {
    #[command(about = "List the playlists with their wallpapers and schedules")]
    List,
    #[command(about = "Create a playlist")]
    Create {
        name: String,
        #[arg(long = "item", help = "Wallpaper UUID; repeat in the desired playback order")]
        items: Vec<String>,
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=1440), help = "Minutes between two wallpapers of a timer")]
        interval_minutes: u32,
        #[arg(long, help = "Random order; only for a timer")]
        shuffle: bool,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        auto_rotate: bool,
        #[command(flatten)]
        options: PlaylistOptionsArgs,
    },
    #[command(about = "Change a playlist; what is not named stays as it is")]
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
        #[arg(long, conflicts_with = "items", help = "Remove all wallpapers from the list")]
        clear_items: bool,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1440), help = "Minutes between two wallpapers of a timer")]
        interval_minutes: Option<u32>,
        #[arg(long, action = clap::ArgAction::Set, help = "Random order; only for a timer")]
        shuffle: Option<bool>,
        #[arg(long, action = clap::ArgAction::Set)]
        auto_rotate: Option<bool>,
        #[command(flatten)]
        options: PlaylistOptionsArgs,
        #[arg(long, help = "Use the transition from the settings again")]
        clear_transition: bool,
        #[arg(long, help = "Remove the shortcut", conflicts_with = "hotkey")]
        clear_hotkey: bool,
        #[arg(long, help = "Change nothing if the playlist has another revision by now")]
        expected_revision: Option<u64>,
    },
    #[command(about = "Delete a playlist; its wallpapers stay in the library")]
    Delete {
        id: String,
        #[arg(long, help = "Delete nothing if the playlist has another revision by now")]
        expected_revision: Option<u64>,
    },
    #[command(about = "Play a playlist on the desktops")]
    Assign {
        id: String,
        #[command(flatten)]
        target: TargetArgs,
        #[arg(long, help = "Also replace what single desktops have; requires --target default")]
        everywhere: bool,
    },
    #[command(about = "Stop the playlist; its last wallpaper stays")]
    Unassign {
        #[command(flatten)]
        target: TargetArgs,
        #[arg(long, help = "Also clear the playlists of single desktops; requires --target default")]
        everywhere: bool,
    },
}

#[derive(clap::Args)]
struct PlaylistOptionsArgs {
    #[arg(long, value_parser = parse_schedule, help = "timer, manual, or daily/weekly schedule JSON (local time; week starts Monday)")]
    schedule: Option<PlaylistSchedule>,
    #[arg(long, action = clap::ArgAction::Set, help = "Let a video play to its end first; only for a timer")]
    wait_video_end: Option<bool>,
    #[arg(long, action = clap::ArgAction::Set, help = "Change the wallpaper also while playback is paused")]
    change_while_paused: Option<bool>,
    #[arg(long, action = clap::ArgAction::Set, help = "Start with the first wallpaper; not for daily and weekly schedules")]
    start_first: Option<bool>,
    #[command(flatten)]
    transition: TransitionArgs,
    #[arg(long, value_parser = parse_playlist_hotkey, help = "Shortcut, e.g. ctrl+opt+1")]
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
    #[command(about = "Create a folder")]
    Create { name: String },
    #[command(about = "Give a folder another name")]
    Rename { id: String, name: String },
    #[command(about = "Delete a folder; its wallpapers stay in the library")]
    Delete { id: String },
    #[command(about = "Make a folder private, or an ordinary one again")]
    Lock {
        id: String,
        #[arg(long, action = clap::ArgAction::Set, help = "Whether it opens only with Touch ID or the password")]
        locked: Option<bool>,
        #[arg(long, action = clap::ArgAction::Set, help = "Whether the library hides it while it is locked")]
        hidden: Option<bool>,
    },
    #[command(about = "Choose the icon of a folder, or the usual one without an icon")]
    Icon {
        id: String,
        #[arg(help = "symbol:NAME for an SF Symbol, such as symbol:leaf; image:FILE for an image added in the app")]
        icon: Option<String>,
    },
}

#[derive(Subcommand)]
enum SettingsCommand {
    #[command(about = "Show the settings as JSON")]
    Get,
    #[command(about = "Change settings")]
    Set {
        #[arg(
            help = "JSON object with the settings to change",
            long_help = "JSON object with the settings to change. If you turn copy_added_files off, do not open the library with LiveWall 2.3.0 or older: it would treat the linked files as its own."
        )]
        patch: String,
    },
}

#[derive(Subcommand)]
enum HotkeysCommand {
    #[command(about = "List the shortcuts")]
    Get,
    #[command(about = "Change or clear a shortcut")]
    Set {
        #[arg(value_enum)]
        action: HotkeyAction,
        #[arg(help = "Combo such as ctrl+opt+cmd+right; omit to clear the binding")]
        combo: Option<String>,
    },
}

#[derive(Subcommand)]
enum LoginItemCommand {
    #[command(about = "Show whether LiveWall opens at login")]
    Get,
    #[command(about = "Let LiveWall open at login, or not")]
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
    #[arg(long, help = "Wipe and wave angle in degrees", allow_negative_numbers = true)]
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
    #[arg(long, value_enum, default_value_t = TargetKind::Default, help = "All desktops, or a single one")]
    target: TargetKind,
    #[arg(long, help = "ID of the desktop from `lwctl spaces`; needs --target space")]
    target_id: Option<String>,
}

impl TargetArgs {
    fn build(self) -> Result<ApplyTarget, String> {
        return match self.target {
            TargetKind::Default if self.target_id.is_some() => {
                Err("--target-id is only valid for --target space".into())
            }
            TargetKind::Default => Ok(ApplyTarget::Default),
            TargetKind::Space => {
                Ok(ApplyTarget::Space { space: self.target_id.ok_or("--target-id is required for --target space")? })
            }
        };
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

fn build_request(command: Command) -> Result<Request, String> {
    let request = match command {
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
        Command::Probe { path } => Request::Probe { path: absolute_path(path)? },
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
            return print_answer(|out| {
                if json {
                    return writeln!(out, "{raw}");
                }
                serde_json::to_writer_pretty(&mut *out, data).map_err(io::Error::other)?;
                return out.write_all(b"\n");
            });
        }
        ResponseBody::Err(body) => return refused(body),
    }
}

fn print_answer(write: impl FnOnce(&mut io::StdoutLock) -> io::Result<()>) -> u8 {
    if let Err(error) = write(&mut io::stdout().lock()) {
        eprintln!("lwctl: cannot write response: {error}");
        return EXIT_ERROR;
    }
    return EXIT_OK;
}

fn refused(body: &ErrorBody) -> u8 {
    eprintln!("lwctl: {}: {}", code_name(body.code), body.message);
    return EXIT_ERROR;
}

// The same name as in the JSON response and in the README.
fn code_name(code: ErrorCode) -> String {
    return serde_json::to_value(code).ok().and_then(|name| name.as_str().map(str::to_string)).unwrap_or_default();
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
        ResponseBody::Err(body) => return refused(body),
    };
    let Some(id) = data.get("id").and_then(Value::as_str) else {
        // It was stopped before it was in the queue.
        let stopped = data.get("state").and_then(Value::as_str) == Some("cancelled");
        return if stopped { finish_download(data, None) } else { print_response(&response, &raw, json) };
    };
    let id = id.to_string();
    if is_terminal(data) {
        return finish_download(data, json.then_some(&raw));
    }
    let mut shown = None;
    loop {
        std::thread::sleep(POLL_INTERVAL);
        let (status, raw) = match exchange(stream, Request::DownloadStatus { id: id.clone() }) {
            Ok(result) => result,
            Err(error) => {
                eprintln!("lwctl: {error}");
                return EXIT_ERROR;
            }
        };
        let data = match &status.body {
            ResponseBody::Ok { data } => data,
            ResponseBody::Err(body) => return refused(body),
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
            return finish_download(data, json.then_some(&raw));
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

fn finish_download(data: &Value, raw: Option<&String>) -> u8 {
    match data.get("state").and_then(Value::as_str) {
        Some("error" | "failed") => {
            eprintln!(
                "lwctl: download failed: {}",
                data.get("reason").and_then(Value::as_str).unwrap_or("unknown reason")
            );
            return EXIT_ERROR;
        }
        Some("cancelled" | "canceled") => {
            eprintln!("lwctl: download canceled");
            return EXIT_ERROR;
        }
        _ => return print_answer(|out| writeln!(out, "{}", download_answer(data, raw))),
    }
}

fn download_answer(data: &Value, raw: Option<&String>) -> String {
    let path = data.get("path").and_then(Value::as_str);
    return raw.cloned().or_else(|| path.map(str::to_string)).unwrap_or_else(|| data.to_string());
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
    fn install_help_names_each_supported_download_tool_without_changing_the_request() {
        let help = Cli::try_parse_from(["lwctl", "tools-install", "--help"]).err().expect("help").to_string();
        for tool in ["ffmpeg", "yt-dlp", "deno", "depot-downloader"] {
            assert!(help.contains(tool), "missing {tool} in help");
            assert_eq!(request(&["tools-install", tool]), Request::ToolsInstall { tool: tool.into(), consent: false });
        }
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
    fn ordinary_apply_uses_the_default_target() {
        assert_eq!(
            request(&["apply", "--item", "i"]),
            Request::Apply { item: Some("i".into()), target: ApplyTarget::Default, transition: None }
        );
    }

    #[test]
    fn a_desktop_without_its_kind_of_target_never_changes_all_desktops() {
        for command in [vec!["apply", "--item", "i"], vec!["apply-both", "i"], vec!["playlist", "assign", "p"]] {
            let words = [vec!["lwctl"], command, vec!["--target-id", "s"]].concat();
            let error = build_request(Cli::try_parse_from(&words).expect("parse").command).expect_err("refused");
            assert!(error.contains("--target space"), "{words:?}: {error}");
        }
    }

    #[test]
    fn negative_numbers_and_relative_files_are_values() {
        assert_eq!(
            request(&["set-geometry", "i", "--mode", "custom", "--x", "-0.5", "--y", "-1", "--zoom", "2"]),
            Request::SetGeometry {
                item: "i".into(),
                mode: FillMode::Custom,
                geometry: Geometry { x: -0.5, y: -1.0, zoom: 2.0 }
            }
        );
        assert!(matches!(
            request(&["next", "-t", "wipe", "--angle", "-45"]),
            Request::Next { transition: Some(transition) } if transition.angle == Some(-45.0)
        ));
        let here = std::env::current_dir().expect("folder").join("clip.mp4").to_string_lossy().into_owned();
        assert_eq!(request(&["probe", "clip.mp4"]), Request::Probe { path: here });
        assert_eq!(request(&["probe", "/a/clip.mp4"]), Request::Probe { path: "/a/clip.mp4".into() });
    }

    #[test]
    fn errors_have_the_names_of_the_protocol() {
        assert_eq!(code_name(ErrorCode::Busy), "BUSY");
        assert_eq!(code_name(ErrorCode::ConsentRequired), "CONSENT_REQUIRED");
    }

    #[test]
    fn a_finished_download_answers_with_its_path_or_as_json() {
        let data = json!({ "id": "1", "state": "done", "path": "/a/b.mp4" });
        let raw = r#"{"v":1,"ok":true}"#.to_string();
        assert_eq!(download_answer(&data, None), "/a/b.mp4");
        assert_eq!(download_answer(&data, Some(&raw)), raw);
        assert_eq!(download_answer(&json!({ "state": "done" }), None), r#"{"state":"done"}"#);
    }

    #[test]
    fn a_download_stopped_before_it_is_queued_is_no_success() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        server.write_all(b"{\"v\":1,\"status\":\"ok\",\"data\":{\"state\":\"cancelled\"}}\n").unwrap();
        let frame = request_frame(request(&["download", "https://example.com/clip.mp4"])).unwrap();
        assert_eq!(run_download(&mut client, &frame, true), EXIT_ERROR);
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
