use std::fmt;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::time::timeout;

use crate::Qts;

/// What is read of a program's output.
const MOST: u64 = 4 << 20;

/// What a program said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// `None` when a signal ended it.
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    /// Everything it said, as text.
    pub fn text(&self) -> String {
        dcd_compat::text::lossy(&[&*self.stdout, &*self.stderr].concat()).into_owned()
    }
}

/// Why a program said nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunError {
    /// It could not be started.
    Start(io::ErrorKind, String),
    /// It took too long and was killed.
    Time,
    /// Somebody else ended it, such as a system that is out of memory.
    Killed,
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::Start(_, why) => f.write_str(why),
            RunError::Time => f.write_str("it did not finish in time and was stopped"),
            RunError::Killed => f.write_str("it was ended by a signal"),
        }
    }
}

impl std::error::Error for RunError {}

/// Runs a program to its end, which is `limit` from now at the latest. When
/// the caller gives up earlier, so does this: the program is killed.
pub async fn run(program: &Path, args: &[&str], limit: Duration) -> Result<Output, RunError> {
    let start =
        |error: io::Error| RunError::Start(error.kind(), format!("{}: {error}", program.display()));
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(start)?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let end = async {
        let (stdout, stderr) = tokio::join!(all(out), all(err));
        let status = child.wait().await.map_err(start)?;
        Ok(Output {
            status: status.code(),
            stdout,
            stderr,
        })
    };
    timeout(limit, end).await.unwrap_or(Err(RunError::Time))
}

async fn all(from: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    let mut read = Vec::new();
    if let Some(from) = from {
        // What was read before an error is what there is
        let _ = from.take(MOST).read_to_end(&mut read).await;
    }
    read
}

impl Qts {
    /// Asks one of QTS's programs something that changes nothing, once for
    /// all who want to know it now.
    pub(crate) async fn ask_program(
        &self,
        program: &str,
        args: &[&str],
    ) -> Result<Output, RunError> {
        let key: Vec<String> = [program].iter().chain(args).map(|s| (*s).into()).collect();
        let question = || {
            let (path, limit) = (self.path(program), self.0.place.program_limit);
            let args = key.clone();
            async move {
                let args: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
                run(&path, &args, limit).await
            }
        };
        self.0
            .asked
            .ask(key.clone(), question)
            .await
            .unwrap_or(Err(RunError::Time))
    }

    /// Tells one of QTS's programs to change something.
    pub(crate) async fn tell_program(
        &self,
        program: &str,
        args: &[&str],
    ) -> Result<Output, RunError> {
        run(&self.path(program), args, self.0.place.program_limit).await
    }
}
