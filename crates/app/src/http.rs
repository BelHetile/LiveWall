const AGENT: &str = concat!("LiveWall/", env!("CARGO_PKG_VERSION"));
const FORM: &str = "application/x-www-form-urlencoded";

type Answer = Result<Vec<u8>, String>;

mod limited;
pub use limited::{archive, browse, details, preview};
