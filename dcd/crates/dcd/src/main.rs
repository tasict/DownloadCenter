//! dcd, the control daemon of Download Center: the executable that puts the
//! other crates together. It decides how it was started, wires the engines and
//! the services to the task core and the server, and stops them in order.

#![forbid(unsafe_code)]

mod archives;
mod daemon;
mod downloads;
mod flags;
mod handlers;
mod legacy;
mod parts;
mod run_files;
mod start;

use std::process::ExitCode;

/// `QPKG_VER` of the package this executable belongs to (see `build.rs`).
const VERSION: &str = env!("DC_VERSION");

fn main() -> ExitCode {
    // Before anything is read that somebody else wrote
    let relro = dcd_sys::protect_relro();
    let args: Vec<_> = std::env::args_os().collect();
    match start::mode(&args, |name| std::env::var_os(name)) {
        start::Mode::Cgi => start::refuse_cgi(&mut std::io::stdout()),
        start::Mode::Sandbox => dcd_phpbox::launcher(),
        start::Mode::Command => start::command(&args, relro.err()),
    }
}
