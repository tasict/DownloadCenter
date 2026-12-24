//! How dcd was started, and the commands.

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::SystemTime;

use dcd_qts::{Qts, SessionId};
use dcd_sys::LocalTime;

use crate::flags::Serve;
use crate::{VERSION, daemon};

/// The argument the first process in the sandbox of search plugins gets.
const SANDBOX: &str = "__phpbox";
const USAGE: &str =
    "usage: dcd serve -root <QPKG_ROOT> [-port N] | dcd check-sid <sid> | dcd version";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// By a web server.
    Cgi,
    /// By dcd itself, for a search plugin.
    Sandbox,
    Command,
}

/// A web request is one whatever its query turned the arguments into: it must
/// reach neither the commands nor the sandbox. Versions up to 1.4.5 left links
/// to dcd that end in `.cgi`.
pub fn mode(args: &[OsString], variable: impl Fn(&str) -> Option<OsString>) -> Mode {
    let set = |name| variable(name).is_some_and(|value| !value.is_empty());
    let name = args.first().map(|name| name.as_encoded_bytes());
    if name.is_some_and(|name| name.ends_with(b".cgi")) || set("GATEWAY_INTERFACE") {
        return Mode::Cgi;
    }
    match args {
        [_, argument] if argument == SANDBOX && !set("REQUEST_METHOD") => Mode::Sandbox,
        _ => Mode::Command,
    }
}

pub fn refuse_cgi(out: &mut impl Write) -> ExitCode {
    let answer = "Status: 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 0\r\n\r\n";
    // The web server went away: nobody is left to tell
    let _ = out.write_all(answer.as_bytes()).and_then(|()| out.flush());
    ExitCode::SUCCESS
}

/// `relro` is why that protection is missing, if it is.
pub fn command(args: &[OsString], relro: Option<io::Error>) -> ExitCode {
    let command = args.get(1).and_then(|command| command.to_str());
    match (command, args.get(2..).unwrap_or_default()) {
        (Some("version"), _) => {
            println!("{VERSION}");
            ExitCode::SUCCESS
        }
        (Some("check-sid"), [sid, ..]) => check_sid(&sid.to_string_lossy()),
        (Some("serve"), rest) => match Serve::parse(rest) {
            Ok(flags) if !flags.root.as_os_str().is_empty() => daemon::serve(flags, relro),
            Ok(_) => usage(),
            Err(why) => {
                eprintln!("{why}");
                eprint!("{}", Serve::HELP);
                ExitCode::from(why.exit_code())
            }
        },
        _ => usage(),
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// Asks QTS about a session, for whoever looks into a sign-in that fails.
fn check_sid(sid: &str) -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let answer = runtime
        .map_err(|error| error.to_string())
        .and_then(|runtime| {
            let Some(sid) = SessionId::new(sid) else {
                return Ok(None);
            };
            let asked = Qts::default();
            let answer = asked.check_session(&sid, "", "");
            runtime.block_on(answer).map_err(|error| error.to_string())
        });
    match answer {
        Ok(Some(login)) => {
            let admin = u8::from(login.admin);
            println!("authPassed = 1 user = {} isAdmin = {admin}", login.user);
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("authPassed = 0 user =  isAdmin = ");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// How lines in the log begin.
pub fn stamp(time: SystemTime) -> String {
    let t = LocalTime::from(time);
    format!(
        "{:04}/{:02}/{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_request_is_never_a_command() {
        let web: &[(&str, &str)] = &[("GATEWAY_INTERFACE", "CGI/1.1"), ("REQUEST_METHOD", "GET")];
        for (args, variables, expected) in [
            (&["/x/v4web/ds.cgi", SANDBOX][..], web, Mode::Cgi),
            (&["/x/bin/dcd", SANDBOX], web, Mode::Cgi),
            (&["/x/bin/dcd", SANDBOX], &web[1..], Mode::Command),
            (&["/x/bin/dcd", SANDBOX], &[], Mode::Sandbox),
            (&["/x/bin/dcd", SANDBOX, "x"], &[], Mode::Command),
            (&["/x/bin/dcd", "serve"], &[], Mode::Command),
            (&["/x/v4web/ds.cgi"], &[], Mode::Cgi),
            // ds.cgi?serve: a query without a = comes as arguments
            (&["/x/v4web/ds.cgi", "serve"], web, Mode::Cgi),
            (
                &["/x/bin/dcd", "serve"],
                &[("GATEWAY_INTERFACE", "")],
                Mode::Command,
            ),
            (&[], &[], Mode::Command),
        ] {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let variable = |name: &str| {
                let found = variables.iter().find(|(n, _)| *n == name);
                found.map(|(_, value)| OsString::from(value))
            };
            assert_eq!(mode(&args, variable), expected, "{args:?} {variables:?}");
        }
    }

    #[test]
    fn a_web_request_gets_nothing() {
        let mut out = Vec::new();
        assert_eq!(refuse_cgi(&mut out), ExitCode::SUCCESS);
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("Status: 404 "));
        assert!(out.ends_with("\r\n\r\n"));
        assert!(!out.contains('{'));
    }

    #[test]
    fn lines_of_the_log() {
        let stamp = stamp(SystemTime::now());
        let shape = stamp.replace(|c: char| c.is_ascii_digit(), "0");
        assert_eq!(shape, "0000/00/00 00:00:00");
    }
}
