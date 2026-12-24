//! The folder with dc-bt's own state.

use std::ffi::OsStr;
use std::os::fd::OwnedFd;
use std::path::Path;

use dcd_safefs::{Dir, Kind, Result};
use rustix::process::geteuid;

use crate::program::{DEVELOPER, USER};

/// In the folder of dcd's data.
pub(crate) const STATE: &str = "bt2";
/// Where versions 1.x have it. Their dc-bt is root and does what it finds there,
/// before anybody asks: with `<info hash>.json` it starts a torrent, wherever
/// that writes to, and a resume file can give the files of a torrent any path.
/// So nothing that this dc-bt can write is ever there.
const BEFORE: &str = "bt";

/// Gives the state folder to dc-bt, which runs with this number, or as root (0).
/// Called when no other dc-bt is there any more, and before this one may do
/// anything.
pub(crate) fn take_state(data: &Path, account: u32) -> Result<OwnedFd> {
    let is_root = geteuid().is_root();
    let data = Dir::open_real(data)?;
    let state = data.mkdir(STATE, 0o700)?.0;
    let was_lent = state.stat()?.gid != 0;
    // Whoever had it before
    state.chmod(0o700)?;
    if is_root {
        // In a folder that dc-bt had, root's files are none of its own
        let from = [USER, DEVELOPER, 0];
        let from = &from[..if was_lent { 2 } else { 3 }];
        for name in state.entries()? {
            let name = name?;
            if state.lstat(&name)?.kind == Kind::File {
                state.chown_all(&name, (account, account), from, false)?;
            }
        }
    }
    match data.sub(BEFORE) {
        Ok(before) => take_over(&before, &state, is_root.then_some(account))?,
        Err(e) if e.is_not_found() => {}
        Err(e) => return Err(e),
    }
    if is_root {
        state.chown(0, account)?;
        if account != 0 {
            state.chmod(0o770)?;
        }
    }
    Ok(state.into_fd())
}

/// Takes what a version 1.x has saved, which is the newer one when both have
/// something about a torrent: this version leaves nothing there.
fn take_over(before: &Dir, state: &Dir, account: Option<u32>) -> Result<()> {
    before.chmod(0o700)?;
    for name in before.entries()? {
        let name = name?;
        let st = before.lstat(&name)?;
        if st.kind != Kind::File {
            continue;
        }
        let ends_with = |end: &str| name.as_encoded_bytes().ends_with(end.as_bytes());
        if ends_with(".json") {
            // It would say what was so before this version. Without it the older
            // one waits for its daemon
            before.remove_file(&name)?;
        } else if (ends_with(".resume") || name == OsStr::new("session.state")) && st.links == 1 {
            // Here first, where nobody else gets in
            if let Some(account) = account {
                before.chown_all(&name, (account, account), &[0], false)?;
            }
            before.rename(&name, state, &name)?;
        }
    }
    Ok(())
}
