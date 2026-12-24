//! One sandbox as dcd sees it: started, talked to, and ended.

use std::fs::File;
use std::io::{self, PipeReader, PipeWriter};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream as Socket;
use std::sync::Arc;
use std::thread;

use dcd_sys::{Apart, Exit};
use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::unix::pipe;
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::oneshot;

use crate::config::{ARGUMENT, At, Config, Failed, Step};
use crate::request::MAX_ANSWER;
use crate::slots::Slot;

/// A sandbox. Dropping it ends everything in it.
pub(crate) struct Process {
    running: Running,
    ended: oneshot::Receiver<io::Result<Exit>>,
    control: Option<Socket>,
    request: Option<PipeWriter>,
    answer: Option<PipeReader>,
}

/// Kills what it holds, also when nobody got around to taking it.
struct Running(Arc<Apart>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.kill();
    }
}

impl Process {
    /// Starts the launcher. The slot is free again when the process is gone,
    /// which can be a moment after this was dropped.
    pub async fn start(slot: Slot) -> io::Result<Process> {
        let (control, launchers) = Socket::pair()?;
        let (stdin, request) = io::pipe()?;
        let (answer, answers) = io::pipe()?;
        // What a plugin prints is nobody's business
        let null: OwnedFd = File::options()
            .read(true)
            .write(true)
            .open("/dev/null")?
            .into();
        let output = null.try_clone()?;
        let fds = [stdin.into(), output, null, answers.into(), launchers.into()];
        let (tell, started) = oneshot::channel();
        let (end, ended) = oneshot::channel();
        // The process is killed when the thread that started it ends, so one of
        // the runtime's, which come and go, would not do
        thread::Builder::new()
            .name("phpbox".to_owned())
            .spawn(move || keep(slot, fds, tell, end))?;
        let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        Ok(Process {
            running: started.await.map_err(gone)??,
            ended,
            control: Some(control),
            request: Some(request),
            answer: Some(answer),
        })
    }

    pub fn id(&self) -> u32 {
        self.running.0.id()
    }

    /// Lets the launcher build the sandbox and returns when it has become PHP:
    /// with the entrance of the relay. The kernel closes its end of the socket
    /// then, or when it ends.
    pub async fn become_php(&mut self, config: &Config) -> Result<TcpListener, Failed> {
        let missing = || io::Error::from(io::ErrorKind::NotFound);
        let control = self.control.take().ok_or_else(missing).at(Step::Start)?;
        let (door, messages) = converse(control, config).await.at(Step::Start)?;
        if let Some(failed) = Failed::read(&messages) {
            return Err(failed);
        }
        let door = door.ok_or_else(missing).at(Step::Start)?;
        listener(door).at(Step::Network)
    }

    /// Asks PHP. `None` when it says too much.
    pub async fn ask(&mut self, request: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let missing = || io::Error::from(io::ErrorKind::NotFound);
        let to = OwnedFd::from(self.request.take().ok_or_else(missing)?);
        let from = OwnedFd::from(self.answer.take().ok_or_else(missing)?);
        let mut to = pipe::Sender::from_owned_fd(to)?;
        let from = pipe::Receiver::from_owned_fd(from)?;
        // PHP that ends without reading it is noticed by what it answers
        let _ = to.write_all(request).await;
        drop(to);
        let mut answer = Vec::new();
        let most = u64::try_from(MAX_ANSWER + 1).unwrap_or(u64::MAX);
        from.take(most).read_to_end(&mut answer).await?;
        Ok((answer.len() <= MAX_ANSWER).then_some(answer))
    }

    /// Ends it, and tells how it had ended if it was faster.
    pub async fn end(self) -> io::Result<Exit> {
        drop(self.running);
        let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        self.ended.await.map_err(gone)?
    }
}

/// Starts the launcher and stays until it is gone.
fn keep(
    slot: Slot,
    fds: [OwnedFd; 5],
    tell: oneshot::Sender<io::Result<Running>>,
    end: oneshot::Sender<io::Result<Exit>>,
) {
    let process = Apart::start(
        c"/proc/self/exe",
        ARGUMENT,
        &fds.each_ref().map(AsFd::as_fd),
    );
    // They have to be closed here for dcd to see when PHP has closed them
    drop(fds);
    match process.map(Arc::new) {
        Ok(process) => {
            // Without a receiver the process is dropped right here, and killed
            let _ = tell.send(Ok(Running(process.clone())));
            let exit = process.wait();
            drop(slot);
            let _ = end.send(exit);
        }
        Err(error) => {
            drop(slot);
            let _ = tell.send(Err(error));
        }
    }
}

/// Sends the configuration and takes everything the launcher has to say.
async fn converse(control: Socket, config: &Config) -> io::Result<(Option<OwnedFd>, Vec<u8>)> {
    control.set_nonblocking(true)?;
    let mut control = UnixStream::from_std(control)?;
    // A launcher that is gone already is noticed below
    let _ = control.write_all(&serde_json::to_vec(config)?).await;
    let _ = control.shutdown().await;
    let (mut door, mut messages) = (None, Vec::new());
    loop {
        let mut buffer = [0; 64];
        let take = || dcd_sys::receive_fds(&control, &mut buffer, 1);
        let (got, fds) = control.async_io(Interest::READABLE, take).await?;
        if got == 0 || messages.len() > buffer.len() {
            return Ok((door, messages));
        }
        messages.extend_from_slice(&buffer[..got]);
        door = door.or(fds.into_iter().next());
    }
}

fn listener(door: OwnedFd) -> io::Result<TcpListener> {
    let door = std::net::TcpListener::from(door);
    door.set_nonblocking(true)?;
    TcpListener::from_std(door)
}
