//! Both sides of the link, each against the other and against somebody who
//! breaks the rules. The other side is a program made from link.cpp.

use std::fs::{self, File};
use std::io::{ErrorKind, IoSlice, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream as Plain;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use rustix::cmsg_space;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::start::Folder;
use crate::{Reader, Writer, split};

const PATIENCE: Duration = Duration::from_secs(20);
const MOST: usize = 1024 * 1024;

fn pair(most: usize) -> (Reader, Writer, Plain) {
    let (ours, theirs) = Plain::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let (reader, writer) = split(UnixStream::from_std(ours).unwrap(), most);
    (reader, writer, theirs)
}

fn framed(message: &[u8]) -> Vec<u8> {
    let head = u32::try_from(message.len()).unwrap().to_be_bytes();
    [&head[..], message].concat()
}

async fn next(reader: &mut Reader) -> Option<Vec<u8>> {
    timeout(PATIENCE, reader.next()).await.unwrap().unwrap()
}

#[tokio::test]
async fn reads_messages_however_they_are_cut() {
    let (mut reader, _writer, mut theirs) = pair(MOST);
    let long = vec![b'l'; 300_000];
    let all = [framed(b"one"), framed(b""), framed(&long), framed(b"four")].concat();
    // The first two in one read, and the third one is cut
    theirs.write_all(&all[..20]).unwrap();
    assert_eq!(next(&mut reader).await.unwrap(), b"one");
    assert_eq!(next(&mut reader).await.unwrap(), b"");
    let more = tokio::task::spawn_blocking(move || {
        // Byte by byte over the end of one and the beginning of the next
        let (middle, end) = all[20..].split_at(300_000 - 20);
        theirs.write_all(middle).unwrap();
        for byte in end {
            theirs.write_all(&[*byte]).unwrap();
        }
    });
    assert!(next(&mut reader).await.unwrap() == long);
    assert_eq!(next(&mut reader).await.unwrap(), b"four");
    more.await.unwrap();
    assert_eq!(next(&mut reader).await, None);
}

#[tokio::test]
async fn a_reader_that_is_dropped_loses_nothing() {
    let (mut reader, _writer, mut theirs) = pair(MOST);
    let message = framed(b"a message in many parts");
    for byte in &message[..message.len() - 1] {
        theirs.write_all(&[*byte]).unwrap();
        let gave_up = timeout(Duration::from_millis(2), reader.next()).await;
        assert!(gave_up.is_err());
    }
    theirs.write_all(&message[message.len() - 1..]).unwrap();
    assert_eq!(next(&mut reader).await.unwrap(), b"a message in many parts");
}

#[tokio::test]
async fn what_is_too_large_is_not_waited_for() {
    let (mut reader, mut writer, mut theirs) = pair(10);
    let error = writer.send(b"12345678901", &[]).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    // Nothing of it was sent, and the next one arrives
    writer.send(b"1234567890", &[]).await.unwrap();
    let mut got = [0; 14];
    theirs.read_exact(&mut got).unwrap();
    assert_eq!(got, *framed(b"1234567890"));

    theirs.write_all(&framed(b"1234567890")).unwrap();
    assert_eq!(next(&mut reader).await.unwrap(), b"1234567890");
    theirs.write_all(&11_u32.to_be_bytes()).unwrap();
    let error = timeout(PATIENCE, reader.next()).await.unwrap().unwrap_err();
    assert_eq!(error.to_string(), "a message of 11 bytes");
}

#[tokio::test]
async fn an_end_in_the_middle_is_no_ordinary_one() {
    let (mut reader, _writer, mut theirs) = pair(MOST);
    theirs.write_all(&framed(b"cut")[..6]).unwrap();
    drop(theirs);
    let error = timeout(PATIENCE, reader.next()).await.unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
}

#[tokio::test]
async fn a_message_nobody_waited_for_arrives_whole() {
    let (_reader, mut writer, mut theirs) = pair(4 * MOST);
    let large = vec![b'x'; 4 * MOST];
    // Nobody reads, so only the beginning goes
    let gave_up = timeout(Duration::from_millis(50), writer.send(&large, &[])).await;
    assert!(gave_up.is_err());
    let gave_up = timeout(Duration::from_millis(50), writer.send(b"lost", &[])).await;
    assert!(gave_up.is_err());
    let read = tokio::task::spawn_blocking(move || {
        let mut all = Vec::new();
        theirs.read_to_end(&mut all).unwrap();
        all
    });
    timeout(PATIENCE, writer.send(b"next", &[]))
        .await
        .unwrap()
        .unwrap();
    drop((_reader, writer));
    let all = read.await.unwrap();
    assert!(all == [framed(&large), framed(b"next")].concat());
}

/// The program made from link.cpp.
struct Other(Child);

impl Other {
    fn start() -> (Other, Plain) {
        let program = PathBuf::from(std::env::var_os("LINK").unwrap());
        let (ours, theirs) = Plain::pair().unwrap();
        let mut command = Command::new(program);
        command
            .stdin(OwnedFd::from(theirs))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().unwrap();
        (Other(child), ours)
    }

    fn linked() -> (Other, Reader, Writer) {
        let (other, ours) = Other::start();
        ours.set_nonblocking(true).unwrap();
        let (reader, writer) = split(UnixStream::from_std(ours).unwrap(), MOST);
        (other, reader, writer)
    }

    /// Why it ended.
    fn ended(self) -> String {
        let output = self.0.wait_with_output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
}

fn answer(message: &[u8]) -> String {
    let add = |sum: u32, byte: &u8| sum.wrapping_mul(31).wrapping_add(u32::from(*byte));
    let sum = message.iter().fold(0, add);
    format!("{} {sum}", message.len())
}

fn files(folder: &Folder, names: &[&str]) -> Vec<File> {
    let make = |name: &&str| {
        let path = folder.0.join(name);
        fs::write(&path, name).unwrap();
        File::open(path).unwrap()
    };
    names.iter().map(make).collect()
}

async fn text(reader: &mut Reader) -> String {
    String::from_utf8(next(reader).await.unwrap()).unwrap()
}

#[tokio::test]
#[ignore = "needs link.cpp as a program, in $LINK"]
async fn descriptors_arrive_with_their_messages() {
    let folder = Folder::new("link");
    let files = files(&folder, &["a", "b", "c", "d", "e"]);
    let fds: Vec<BorrowedFd<'_>> = files.iter().map(AsFd::as_fd).collect();
    let (other, mut reader, mut writer) = Other::linked();
    let large = [&b"1"[..], &vec![b'.'; MOST - 1]].concat();
    let all: [(&[u8], &[BorrowedFd<'_>]); 6] = [
        (b"0 before", &[]),
        (b"2 two", &fds[..2]),
        (b"0 between", &[]),
        (&large, &fds[2..3]),
        (b"1 at once", &fds[3..4]),
        (b"1 last", &fds[4..]),
    ];
    // All are under way before the first answer is read
    let send = async {
        for (message, fds) in &all {
            writer.send(message, fds).await.unwrap();
        }
    };
    let read = async {
        for (message, brings) in ["", " [a] [b]", "", " [c]", " [d]", " [e]"]
            .iter()
            .enumerate()
            .map(|(index, brings)| (all[index].0, brings))
        {
            assert_eq!(text(&mut reader).await, answer(message) + brings);
        }
    };
    tokio::join!(send, read);
    drop((reader, writer));
    assert_eq!(other.ended(), "closed");
}

#[tokio::test]
#[ignore = "needs link.cpp as a program, in $LINK"]
async fn a_missing_descriptor_and_one_too_many_are_noticed() {
    let folder = Folder::new("link");
    let files = files(&folder, &["a", "b"]);
    let fds: Vec<BorrowedFd<'_>> = files.iter().map(AsFd::as_fd).collect();

    let (other, mut reader, mut writer) = Other::linked();
    writer.send(b"2", &fds[..1]).await.unwrap();
    assert_eq!(text(&mut reader).await, answer(b"2") + " [a] none");
    writer.send(b"1", &fds).await.unwrap();
    assert_eq!(text(&mut reader).await, answer(b"1") + " [a]");
    assert_eq!(other.ended(), "broken: a descriptor too many");

    let (other, _reader, mut writer) = Other::linked();
    let many = vec![fds[0]; 17];
    let error = writer.send(b"0", &many).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    writer.send(b"9", &many[..16]).await.unwrap();
    assert_eq!(other.ended(), "broken: a descriptor too many");

    // More than it has room for: the kernel throws them away
    let (other, link) = Other::start();
    let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(17))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    assert!(control.push(SendAncillaryMessage::ScmRights(&many)));
    let message = framed(b"0");
    let parts = [IoSlice::new(&message)];
    sendmsg(&link, &parts, &mut control, SendFlags::empty()).unwrap();
    assert_eq!(other.ended(), "broken: a descriptor was lost");
}

#[tokio::test]
#[ignore = "needs link.cpp as a program, in $LINK"]
async fn the_program_reads_messages_however_they_are_cut() {
    let (other, mut link) = Other::start();
    let long = vec![b'0'; 200_000];
    let all = [framed(b"0 one"), framed(b"0 two"), framed(&long)].concat();
    link.write_all(&all[..150_000]).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    for part in all[150_000..].chunks(997) {
        link.write_all(part).unwrap();
    }
    for byte in framed(b"0 byte by byte") {
        link.write_all(&[byte]).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    link.set_nonblocking(true).unwrap();
    let (mut reader, _writer) = split(UnixStream::from_std(link).unwrap(), MOST);
    for message in [&b"0 one"[..], b"0 two", &long, b"0 byte by byte"] {
        assert_eq!(text(&mut reader).await, answer(message));
    }
    drop((reader, _writer));
    assert_eq!(other.ended(), "closed");

    let (other, mut link) = Other::start();
    link.write_all(&(MOST as u32 + 1).to_be_bytes()).unwrap();
    assert_eq!(other.ended(), "broken: a message of 1048577 bytes");
    // In the middle of a message as well
    let (other, mut link) = Other::start();
    link.write_all(&framed(b"0 one")[..6]).unwrap();
    drop(link);
    assert_eq!(other.ended(), "closed");
}

#[tokio::test]
#[ignore = "needs link.cpp as a program, in $LINK"]
async fn the_program_never_waits_for_a_reader() {
    let (other, mut reader, mut writer) = Other::linked();
    writer.send(b"large 1048577", &[]).await.unwrap();
    assert_eq!(text(&mut reader).await, "refused");
    writer.send(b"many 30 1048576", &[]).await.unwrap();
    // It has 30 MiB to say, nobody reads, and it still hears everything
    for _ in 0..2000 {
        let send = writer.send(&[b'0'; 1000], &[]);
        timeout(PATIENCE, send).await.unwrap().unwrap();
    }
    for index in 0..30 {
        let message = next(&mut reader).await.unwrap();
        let is = b'a' + index % 26;
        assert!(message.len() == MOST && message.iter().all(|byte| *byte == is));
    }
    for _ in 0..2000 {
        assert_eq!(text(&mut reader).await, answer(&[b'0'; 1000]));
    }
    drop((reader, writer));
    assert_eq!(other.ended(), "closed");
}
