//! dctool, the commands used to build and release Download Center:
//!
//! - `dctool release`: signing and checking a release, handing it to GitHub,
//!   the update feed and the tracker list of the site. `tools/release.sh` and
//!   the GitHub workflows use it.
//! - `dctool lang`: the dictionaries of the web interface and of the widgets.
//!   `build.sh` uses it, and whoever changes a text.
//!
//! It shares the rules with the daemon by using the same crates, and is never
//! part of the package. Each command prints what it did, and ends with 1 after
//! an error and with 2 when it was not called as it has to be.

#![forbid(unsafe_code)]

mod console;
mod json;
mod lang;
mod release;

use std::process::ExitCode;

use console::Console;

const USAGE: &str = "\
usage: dctool release <command> [flags]
       dctool lang keys|js <root of the repository>

release:
  keygen    -key FILE -pub FILE          a new signing key (never overwrites one)
  notes     -version V [-changelog FILE] print the section of a version in CHANGELOG.md
  sums      -version V -dir DIR [-channel test]
                                         write release.json and SHA256SUMS for the packages of
                                         V; those to try the updater have to be marked as such
  sign      -key FILE -dir DIR           write SHA256SUMS.sig
  check     -version V -dir DIR -pub FILE
                                         check the packages, the list and the signature in DIR
  draft     -repo R -version V -commit SHA -dir DIR [-changelog FILE]
                                         create or refill the draft release and upload the files
  verify    -repo R -tag T -pub FILE     download the files of the draft and check them
  publish   -repo R -tag T [-changelog FILE]
                                         publish the draft with its notes
  feed      -repo R -pub FILE -out FILE  write updates.json from the published releases
  trackers  -out FILE [-prev URL] [-source URL]
                                         write trackers.json from newTrackon, or from the one
                                         at -prev; ends with 0 also when both fail
  The token for GitHub comes from -token-file FILE, else from $GITHUB_TOKEN.

lang:
  keys      collect the texts of the web interface, the widgets and the daemon in source.json
  js        write the dictionaries of the web interface and the widgets, and the widget manifest
";

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1);
    // Nothing that is not text can be meant
    let args: Vec<String> = args.map(|arg| arg.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut console = Console {
        out: &mut std::io::stdout(),
        errors: &mut std::io::stderr(),
    };
    let code = match args[..] {
        ["release", command, ref flags @ ..] if release::COMMANDS.contains(&command) => {
            let token = std::env::var("GITHUB_TOKEN").unwrap_or_default();
            let github = release::Account {
                api: release::API.to_owned(),
                token,
            };
            release::run(command, flags, github, &mut console)
        }
        ["lang", command, root] if lang::COMMANDS.contains(&command) => {
            lang::run(command, root.as_ref(), &mut console)
        }
        _ => {
            // Without a place to print to there is nobody to tell
            let _ = console.errors.write_all(USAGE.as_bytes());
            2
        }
    };
    ExitCode::from(code)
}
