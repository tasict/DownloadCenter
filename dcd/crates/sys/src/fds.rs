use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};

/// The most descriptors one message carries.
pub const MAX_FDS: usize = 16;

const SPACE: usize = rustix::cmsg_space!(ScmRights(MAX_FDS));

/// Sends `data` over a connected Unix socket together with copies of `fds`,
/// and returns how many bytes went. The descriptors go with the first of them:
/// when fewer than all were taken, the rest is sent without descriptors.
///
/// A peer that is gone is an error, never a signal.
pub fn send_fds(socket: impl AsFd, data: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<usize> {
    if fds.len() > MAX_FDS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many descriptors",
        ));
    }
    if data.is_empty() {
        // On a stream they would arrive with the next byte someone sends
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no data to send descriptors with",
        ));
    }
    let mut space = [MaybeUninit::uninit(); SPACE];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many descriptors",
        ));
    }
    Ok(sendmsg(
        socket,
        &[IoSlice::new(data)],
        &mut control,
        SendFlags::NOSIGNAL,
    )?)
}

/// Receives from a connected Unix socket into `buf`, with at most `max`
/// descriptors, all closed when another program is started. No bytes means
/// that the peer has closed its end.
///
/// A message with more descriptors than that is an error, and every descriptor
/// that came with it is closed.
pub fn receive_fds(
    socket: impl AsFd,
    buf: &mut [u8],
    max: usize,
) -> io::Result<(usize, Vec<OwnedFd>)> {
    if buf.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no room for data",
        ));
    }
    let mut space = [MaybeUninit::uninit(); SPACE];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let got = recvmsg(
        socket,
        &mut [IoSliceMut::new(buf)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    let mut fds = Vec::new();
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(more) = message {
            fds.extend(more);
        }
    }
    if got.flags.contains(ReturnFlags::CTRUNC) || fds.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected descriptors",
        ));
    }
    Ok((got.bytes, fds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Seek, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    fn file(text: &str) -> File {
        let p = std::env::temp_dir().join(format!("dcd-fds-{}-{text}", std::process::id()));
        let mut f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&p)
            .unwrap();
        std::fs::remove_file(&p).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.rewind().unwrap();
        f
    }

    fn cloexec(fd: &OwnedFd) -> bool {
        rustix::io::fcntl_getfd(fd)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    }

    #[test]
    fn descriptors_travel() {
        let (a, b) = UnixStream::pair().unwrap();
        let (one, two) = (file("one"), file("two"));
        assert_eq!(
            send_fds(&a, b"hello", &[one.as_fd(), two.as_fd()]).unwrap(),
            5
        );
        let mut buf = [0; 64];
        let (n, fds) = receive_fds(&b, &mut buf, 2).unwrap();
        assert_eq!((&buf[..n], fds.len()), (&b"hello"[..], 2));
        for (fd, want) in fds.into_iter().zip(["one", "two"]) {
            assert!(cloexec(&fd));
            assert!(fd.as_raw_fd() != one.as_raw_fd() && fd.as_raw_fd() != two.as_raw_fd());
            let mut text = String::new();
            File::from(fd).read_to_string(&mut text).unwrap();
            assert_eq!(text, want);
        }
        // Without any
        assert_eq!(send_fds(&a, b"x", &[]).unwrap(), 1);
        let (n, fds) = receive_fds(&b, &mut buf, 0).unwrap();
        assert_eq!((n, fds.len()), (1, 0));

        assert!(send_fds(&a, b"", &[one.as_fd()]).is_err());
        assert!(send_fds(&a, b"x", &[one.as_fd(); MAX_FDS + 1]).is_err());
        assert!(receive_fds(&b, &mut [], 1).is_err());
        assert_eq!(send_fds(&a, b"x", &[one.as_fd(); MAX_FDS]).unwrap(), 1);
        assert_eq!(receive_fds(&b, &mut buf, MAX_FDS).unwrap().1.len(), MAX_FDS);

        // A closed peer. A program that another test starts has a copy of it
        // for a moment
        drop(b);
        let refused = (0..100).find_map(|_| {
            let sent = send_fds(&a, b"x", &[]);
            std::thread::sleep(std::time::Duration::from_millis(10));
            sent.err()
        });
        assert_eq!(refused.unwrap().kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(receive_fds(&a, &mut buf, 1).unwrap().0, 0);
        // Nothing there yet on a socket that does not wait
        let (c, _d) = UnixStream::pair().unwrap();
        c.set_nonblocking(true).unwrap();
        assert_eq!(
            receive_fds(&c, &mut buf, 1).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    /// A pipe ends when the last copy of its writing end is closed.
    fn all_closed(mut end: std::io::PipeReader) -> bool {
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(end.read(&mut [0; 1]).unwrap()));
        ended.recv_timeout(std::time::Duration::from_secs(5)) == Ok(0)
    }

    #[test]
    fn more_than_asked_for() {
        let (a, b) = UnixStream::pair().unwrap();
        let (end, pipe) = std::io::pipe().unwrap();
        send_fds(&a, b"x", &[pipe.as_fd(), pipe.as_fd()]).unwrap();
        let refused = receive_fds(&b, &mut [0; 8], 1).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
        drop(pipe);
        assert!(all_closed(end));
    }

    /// More than there is room for, which only a hostile peer sends. By itself,
    /// because qemu's user mode keeps those descriptors for itself.
    #[test]
    fn more_than_fit() {
        let (a, b) = UnixStream::pair().unwrap();
        let (end, pipe) = std::io::pipe().unwrap();
        let many = [pipe.as_fd(); 200];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(200))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(&many)));
        sendmsg(&a, &[IoSlice::new(b"x")], &mut control, SendFlags::NOSIGNAL).unwrap();
        let refused = receive_fds(&b, &mut [0; 8], MAX_FDS).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
        drop(pipe);
        assert!(all_closed(end));
    }
}
