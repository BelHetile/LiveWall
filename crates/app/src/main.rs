//! Production entry point. The separate staging executable cannot select it.
mod startup;

use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some(livewall::sound::QUESTION) {
        return livewall::sound::answer();
    }
    startup::run(&startup::Mode::Product)
}
