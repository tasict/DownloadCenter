//! The messages between dcd and an engine, on the connection it is born with.
//!
//! A message is its length in bytes (32 bits, big-endian) and that many bytes of
//! JSON. A descriptor goes with the first byte of the message it belongs to.
//! What a message says and how many descriptors it brings is up to the engine.
//! The other side is `dccommon/messages.h`.

use std::io::{self, ErrorKind, IoSlice};
use std::mem::MaybeUninit;
use std::os::fd::BorrowedFd;
use std::sync::Arc;

use rustix::cmsg_space;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use tokio::io::Interest;
use tokio::net::UnixStream;

/// The length before each message.
const HEAD: usize = 4;
/// So many descriptors the other side takes at once.
const ROOM: usize = 16;
/// How much is read at a time, and how much memory is kept between messages.
const PART: usize = 16 * 1024;

/// The two directions of a link, for two tasks: neither side may wait with
/// reading until it got rid of what it has to say. `most` is how many bytes of
/// JSON a message may have. The link is closed when both are dropped.
pub fn split(link: UnixStream, most: usize) -> (Reader, Writer) {
    let link = Arc::new(link);
    let reader = Reader {
        link: link.clone(),
        most,
        bytes: Vec::new(),
        at: 0,
    };
    let writer = Writer {
        link,
        most,
        rest: Vec::new(),
    };
    (reader, writer)
}

/// What the engine says. It has no descriptors to give: there is no room for
/// any, so the kernel closes those that come all the same.
#[derive(Debug)]
pub struct Reader {
    link: Arc<UnixStream>,
    most: usize,
    /// What was read; the message that comes next begins at `at`.
    bytes: Vec<u8>,
    at: usize,
}

impl Reader {
    /// The next message, `None` when the engine closed the link after a whole
    /// one. Can be dropped and called again. After an error nothing that comes
    /// makes sense any more.
    pub async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let unread = &self.bytes[self.at..];
            let mut missing = PART;
            if let Some((head, rest)) = unread.split_first_chunk::<HEAD>() {
                let size = usize::try_from(u32::from_be_bytes(*head)).unwrap_or(usize::MAX);
                if size > self.most {
                    let what = format!("a message of {size} bytes");
                    return Err(io::Error::new(ErrorKind::InvalidData, what));
                }
                if let Some(message) = rest.get(..size) {
                    let message = message.to_vec();
                    self.at += HEAD + size;
                    return Ok(Some(message));
                }
                missing = missing.max(size - rest.len());
            }
            self.bytes.drain(..self.at);
            self.at = 0;
            self.bytes.shrink_to(PART);
            self.bytes.reserve(missing);
            self.link.readable().await?;
            match self.link.try_read_buf(&mut self.bytes) {
                Ok(0) if self.bytes.is_empty() => return Ok(None),
                Ok(0) => {
                    let what = "the connection was closed in the middle of a message";
                    return Err(io::Error::new(ErrorKind::UnexpectedEof, what));
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
    }
}

/// What dcd says.
#[derive(Debug)]
pub struct Writer {
    link: Arc<UnixStream>,
    most: usize,
    /// Of the last message, when nobody waited until all of it was sent.
    rest: Vec<u8>,
}

impl Writer {
    /// Sends a message, and returns when the kernel has all of it. When it is
    /// too large that is an error ([`ErrorKind::InvalidInput`]) before anything
    /// is sent, and the link can still be used.
    ///
    /// When this is dropped, either nothing was sent or the rest goes before the
    /// next message.
    pub async fn send(&mut self, message: &[u8], descriptors: &[BorrowedFd<'_>]) -> io::Result<()> {
        let head = u32::try_from(message.len()).ok();
        let Some(head) = head.filter(|_| message.len() <= self.most) else {
            let what = format!("a message of {} bytes", message.len());
            return Err(io::Error::new(ErrorKind::InvalidInput, what));
        };
        if descriptors.len() > ROOM {
            let what = format!("{} descriptors in a message", descriptors.len());
            return Err(io::Error::new(ErrorKind::InvalidInput, what));
        }
        let head = head.to_be_bytes();
        // One call has one message at most, or the descriptors would belong to
        // the wrong one
        self.finish().await?;
        let sent = loop {
            self.link.writable().await?;
            match self.begin(&head, message, descriptors) {
                Ok(sent) => break sent,
                Err(error) if is_for_now(&error) => {}
                Err(error) => return Err(error),
            }
        };
        let bytes = head.iter().chain(message);
        self.rest.extend(bytes.skip(sent));
        self.finish().await
    }

    fn begin(
        &self,
        head: &[u8],
        message: &[u8],
        descriptors: &[BorrowedFd<'_>],
    ) -> io::Result<usize> {
        let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(ROOM))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !descriptors.is_empty() {
            control.push(SendAncillaryMessage::ScmRights(descriptors));
        }
        let parts = [IoSlice::new(head), IoSlice::new(message)];
        self.link.try_io(Interest::WRITABLE, || {
            let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
            Ok(sendmsg(&self.link, &parts, &mut control, flags)?)
        })
    }

    async fn finish(&mut self) -> io::Result<()> {
        while !self.rest.is_empty() {
            self.link.writable().await?;
            match self.link.try_write(&self.rest) {
                Ok(sent) => drop(self.rest.drain(..sent)),
                Err(error) if is_for_now(&error) => {}
                Err(error) => return Err(error),
            }
        }
        self.rest.shrink_to(PART);
        Ok(())
    }
}

fn is_for_now(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}
