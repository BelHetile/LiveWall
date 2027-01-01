use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use proto::{
    ApplyTarget, FillMode, Geometry, HotkeyAction, HotkeyScope, Request, TransitionKind,
    WorkshopQuery, WorkshopRating, WorkshopSort, WorkshopSpan, WorkshopType, WorkshopView,
};
use serde_json::Value;

mod client;
mod library_add;

const EXIT_OK: u8 = 0;
const EXIT_ERROR: u8 = 1;
const EXIT_NOT_RUNNING: u8 = 2;
const EXIT_USAGE: u8 = 64;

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
    Playlist(PlaylistCommand),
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
    Properties {
        item: String,
    },
    SetProperty {
        item: String,
        name: String,
        #[arg(
            help = "JSON or plain text; leave it out to reset",
            allow_hyphen_values = true
        )]
        value: Option<String>,
    },
    #[command(subcommand)]
    Workshop(WorkshopCommand),
}

#[derive(Subcommand)]
enum WorkshopCommand {
    Search {
        text: Vec<String>,
        #[arg(long, value_enum, default_value_t)]
        view: WorkshopView,
        #[arg(long = "type", value_enum)]
        types: Vec<WorkshopType>,
        #[arg(long = "genre")]
        genres: Vec<String>,
        #[arg(long = "resolution")]
        resolutions: Vec<String>,
        #[arg(long = "rating", value_enum, default_values_t = [WorkshopRating::Everyone])]
        ratings: Vec<WorkshopRating>,
        #[arg(long = "feature")]
        features: Vec<String>,
        #[arg(long, value_enum, default_value_t)]
        sort: WorkshopSort,
        #[arg(long, value_enum, default_value_t)]
        span: WorkshopSpan,
        #[arg(long, default_value_t = 1)]
        page: u32,
    },
    Download {
        #[arg(help = "Workshop link or item number")]
        item: String,
        #[arg(long)]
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
enum PlaylistCommand {
    List,
    Create {
        name: String,
        items: Vec<String>,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
    },
    Add {
        id: String,
        #[arg(required = true)]
        items: Vec<String>,
        #[arg(long)]
        at: Option<usize>,
    },
    Remove {
        id: String,
        #[arg(required = true)]
        entries: Vec<String>,
    },
    Move {
        id: String,
        #[arg(required = true)]
        entries: Vec<String>,
        #[arg(long)]
        to: usize,
    },
    Set {
        id: String,
        #[arg(
            help = "JSON object of playlist fields to patch, such as {\"change\":\"timer\",\"minutes\":15,\"shuffle\":true}"
        )]
        patch: String,
    },
    Slot {
        id: String,
        entry: String,
        #[arg(
            long,
            value_name = "HH:MM",
            help = "End of a wallpaper's slot in a time-of-day playlist; omit to share the time equally"
        )]
        ends: Option<String>,
    },
    Play {
        id: String,
        #[command(flatten)]
        target: TargetArgs,
        #[command(flatten)]
        transition: TransitionArgs,
    },
    Stop {
        #[command(flatten)]
        target: TargetArgs,
    },
    Hotkey {
        id: String,
        #[arg(help = "Combo such as ctrl+opt+cmd+right; omit to clear the binding")]
        combo: Option<String>,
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

    let mut stream = match client::connect() {
        Ok(stream) => stream,
        Err(code) => return ExitCode::from(code),
    };

    let streams = matches!(
        cli.command,
        Command::Download { no_wait: false, .. }
            | Command::Workshop(WorkshopCommand::Download { no_wait: false, .. })
    );
    let request = match build_request(cli.command) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("lwctl: {message}");
            return ExitCode::from(EXIT_USAGE);
        }
    };

    let code = match request {
        Request::LibraryAdd { paths, folder } => {
            library_add::run(&mut stream, paths, folder, cli.json)
        }
        request if streams => client::run_download(&mut stream, request, cli.json),
        request => client::send(&mut stream, request, cli.json),
    };
    return ExitCode::from(code);
}

fn cleared(value: String) -> String {
    return if value.eq_ignore_ascii_case("none") {
        String::new()
    } else {
        value
    };
}

fn parse_clock(value: &str) -> Result<u16, String> {
    let invalid =
        || format!("--ends must be a 24-hour HH:MM time from 00:01 to 23:59, got {value}");
    let (hours, minutes) = value.split_once(':').ok_or_else(invalid)?;
    if hours.len() != 2
        || minutes.len() != 2
        || !hours.bytes().all(|byte| byte.is_ascii_digit())
        || !minutes.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid());
    }
    let hours: u16 = hours.parse().map_err(|_| invalid())?;
    let minutes: u16 = minutes.parse().map_err(|_| invalid())?;
    if hours > 23 || minutes > 59 {
        return Err(invalid());
    }
    let total = hours * 60 + minutes;
    if total == 0 {
        return Err(invalid());
    }
    return Ok(total);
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
        Command::Playlist(command) => match command {
            PlaylistCommand::List => Request::PlaylistList,
            PlaylistCommand::Create { name, items } => Request::PlaylistCreate { name, items },
            PlaylistCommand::Rename { id, name } => Request::PlaylistRename { id, name },
            PlaylistCommand::Delete { id } => Request::PlaylistDelete { id },
            PlaylistCommand::Add { id, items, at } => Request::PlaylistAdd { id, items, at },
            PlaylistCommand::Remove { id, entries } => Request::PlaylistRemove { id, entries },
            PlaylistCommand::Move { id, entries, to } => Request::PlaylistMove { id, entries, to },
            PlaylistCommand::Set { id, patch } => {
                let patch: Value =
                    serde_json::from_str(&patch).map_err(|error| error.to_string())?;
                Request::PlaylistSet { id, patch }
            }
            PlaylistCommand::Slot { id, entry, ends } => Request::PlaylistSlot {
                id,
                entry,
                ends: ends.as_deref().map(parse_clock).transpose()?,
            },
            PlaylistCommand::Play {
                id,
                target,
                transition,
            } => Request::PlaylistPlay {
                id,
                target: target.build()?,
                transition: transition.build()?,
            },
            PlaylistCommand::Stop { target } => Request::PlaylistStop {
                target: target.build()?,
            },
            PlaylistCommand::Hotkey { id, combo } => Request::PlaylistHotkey { id, combo },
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
        Command::Properties { item } => Request::Properties { item },
        Command::SetProperty { item, name, value } => Request::SetProperty {
            item,
            name,
            value: value.map(|text| serde_json::from_str(&text).unwrap_or(Value::String(text))),
        },
        Command::Workshop(command) => match command {
            WorkshopCommand::Search {
                text,
                view,
                types,
                genres,
                resolutions,
                ratings,
                features,
                sort,
                span,
                page,
            } => Request::WorkshopSearch {
                query: WorkshopQuery {
                    view,
                    text: text.join(" "),
                    types,
                    genres,
                    resolutions,
                    ratings,
                    features,
                    sort,
                    span,
                    page,
                },
            },
            WorkshopCommand::Download { item, .. } => Request::WorkshopDownload { item },
            WorkshopCommand::SignOut => Request::WorkshopSignOut,
        },
    };
    return Ok(request);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(words: &[&str]) -> Request {
        let cli = Cli::try_parse_from([&["lwctl"], words].concat()).expect("arguments");
        return build_request(cli.command).expect("request");
    }

    #[test]
    fn workshop_commands_become_requests() {
        let expected = Request::WorkshopSearch {
            query: WorkshopQuery {
                text: "night lake".into(),
                types: vec![WorkshopType::Scene, WorkshopType::Web],
                sort: WorkshopSort::TopRated,
                page: 2,
                ..WorkshopQuery::default()
            },
        };
        let words = [
            "workshop",
            "search",
            "night",
            "lake",
            "--type",
            "scene",
            "--type",
            "web",
            "--sort",
            "top-rated",
            "--page",
            "2",
        ];
        assert_eq!(request(&words), expected);
        assert_eq!(request(&["workshop", "sign-out"]), Request::WorkshopSignOut);
    }

    #[test]
    fn property_values_are_json_or_text() {
        let value = |words: &[&str]| match request(&[&["set-property", "a", "b"], words].concat()) {
            Request::SetProperty { value, .. } => value,
            other => panic!("{other:?}"),
        };
        assert_eq!(value(&["-1.5"]), Some(serde_json::json!(-1.5)));
        assert_eq!(value(&["true"]), Some(serde_json::json!(true)));
        assert_eq!(value(&["0.5 1 0"]), Some(serde_json::json!("0.5 1 0")));
        assert_eq!(value(&[]), None);
    }

    #[test]
    fn parse_clock_accepts_minutes_after_midnight() {
        assert_eq!(parse_clock("00:01"), Ok(1));
        assert_eq!(parse_clock("09:30"), Ok(570));
        assert_eq!(parse_clock("18:00"), Ok(1080));
        assert_eq!(parse_clock("23:59"), Ok(1439));
    }

    #[test]
    fn parse_clock_rejects_out_of_range_and_malformed() {
        for value in [
            "00:00", "24:00", "12:60", "9:30", "09:5", "0930", "", ":", "ab:cd", "+1:00",
            "12:00:00",
        ] {
            let error = parse_clock(value).expect_err(value);
            assert!(error.contains("00:01 to 23:59"), "{error}");
        }
    }
}
