mod frame;
mod hotkeys;
mod property;
mod request;
mod response;
mod transition;
mod workshop;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_LINE: usize = 64 * 1024;

pub use frame::{Error, decode, decode_response, encode, socket_path};
pub use hotkeys::{HotkeyAction, HotkeyScope, Hotkeys, KeyCombo, Modifier};
pub use property::{
    PropertiesReport, PropertyControl, PropertyLink, PropertyOption, PropertyReport,
};
pub use request::{ApplyTarget, FillMode, Geometry, Request, RequestEnvelope};
pub use response::{ErrorBody, ErrorCode, Response, ResponseBody};
pub use transition::{Axis, Pos, Transition, TransitionKind, parse_bezier, parse_wave};
pub use workshop::{
    WorkshopQuery, WorkshopRating, WorkshopSort, WorkshopSpan, WorkshopType, WorkshopView,
};
