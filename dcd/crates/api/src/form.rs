//! Uploads: `multipart/form-data`, as browsers and curl send it. Files are
//! written to the disk while they arrive and never held in memory.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::BytesMut;
use dcd_compat::media;
use dcd_compat::text::lossy;
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::answer::Error;
use crate::body::{Place, Reader};

/// The whole request.
const MOST: u64 = 32 << 20;
/// All fields that are no files.
const MOST_IN_FIELDS: usize = 4 << 20;
const MOST_PARTS: usize = 1000;
/// The lines before a part.
const LONGEST_HEAD: usize = 64 << 10;
/// What is written to the disk at a time.
const WRITTEN_AT_ONCE: usize = 64 << 10;

/// What a form had in it.
pub struct Form {
    fields: Vec<(String, String)>,
    files: Vec<Upload>,
    _place: Place,
}

impl Form {
    /// The first field of this name.
    pub fn field(&self, name: &str) -> Option<&str> {
        let mut fields = self.fields.iter();
        fields.find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// The files, those sent as `file` before those sent as `file[]`. Files
    /// under other names are left out.
    pub fn files(&self) -> impl Iterator<Item = &Upload> {
        let named = |name: &'static str| self.files.iter().filter(move |f| f.field == name);
        named("file").chain(named("file[]"))
    }
}

/// A file that was sent. It has no name on the disk and is gone when this is.
pub struct Upload {
    field: String,
    /// Its name where it came from, without folders.
    pub name: String,
    pub size: u64,
    file: Arc<File>,
}

impl Upload {
    /// The beginning of the file.
    pub async fn read(&self, most: u64) -> io::Result<Vec<u8>> {
        let file = self.file.clone();
        let length = self.size.min(most) as usize;
        tokio::task::spawn_blocking(move || {
            let mut content = vec![0; length];
            file.read_exact_at(&mut content, 0)?;
            Ok(content)
        })
        .await
        .map_err(io::Error::other)
        .flatten()
    }
}

/// Why a form is not taken.
#[derive(Debug)]
enum Problem {
    TooLarge,
    Format,
    Disk(io::Error),
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Problem {
        Problem::Disk(error)
    }
}

impl From<Problem> for Error {
    fn from(problem: Problem) -> Error {
        match problem {
            Problem::TooLarge => Error::new(413, "too_large", "The upload is too large"),
            Problem::Format => Error::new(400, "bad_request", "Invalid upload format"),
            Problem::Disk(error) => {
                dcd_logs::log!("api: an upload cannot be written: {error}");
                Error::internal()
            }
        }
    }
}

/// Reads a form, whose files go to `folder` for as long as they are needed.
pub(crate) async fn read(
    content_type: &str,
    body: &mut Reader,
    folder: &Path,
    place: Place,
) -> Result<Form, Error> {
    let (kind, mut parameters) = media::parse(content_type).ok_or(Problem::Format)?;
    let boundary = parameters.remove("boundary");
    let boundary = boundary.filter(|b| !b.is_empty() && kind == "multipart/form-data");
    let mut parts = Parts::new(body, boundary.ok_or(Problem::Format)?);
    let mut form = Form {
        fields: Vec::new(),
        files: Vec::new(),
        _place: place,
    };
    let mut in_fields = 0;
    let mut count = 0;
    while let Some(head) = parts.next().await? {
        count += 1;
        if count > MOST_PARTS {
            return Err(Problem::TooLarge.into());
        }
        let Some((field, name)) = head.names() else {
            while parts.data().await?.is_some() {}
            continue;
        };
        if name.is_empty() {
            let mut value = Vec::new();
            while let Some(data) = parts.data().await? {
                value.extend_from_slice(&data);
                if in_fields + value.len() > MOST_IN_FIELDS {
                    return Err(Problem::TooLarge.into());
                }
            }
            in_fields += value.len();
            form.fields.push((field, lossy(&value).into_owned()));
            continue;
        }
        let mut file = tokio::fs::File::from_std(nameless(folder).map_err(Problem::Disk)?);
        file.set_max_buf_size(WRITTEN_AT_ONCE);
        // Every write is handed to another thread, so not one for every little
        // piece
        let mut file = BufWriter::with_capacity(WRITTEN_AT_ONCE, file);
        let mut size = 0;
        while let Some(data) = parts.data().await? {
            size += data.len() as u64;
            file.write_all(&data).await.map_err(Problem::Disk)?;
        }
        file.flush().await.map_err(Problem::Disk)?;
        form.files.push(Upload {
            field,
            name,
            size,
            file: Arc::new(file.into_inner().into_std().await),
        });
    }
    Ok(form)
}

/// A file nobody else can open, and that is gone with the last handle to it.
fn nameless(folder: &Path) -> io::Result<File> {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let path = folder.join(format!("upload-{number}"));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

/// The parts of a body, one after the other.
struct Parts<'b> {
    body: &'b mut Reader,
    /// What came and was not used yet. Taking something off its beginning does
    /// not move the rest, however little is taken at a time.
    buffer: BytesMut,
    ended: bool,
    /// `--` and the boundary.
    dashes: Vec<u8>,
    /// How lines end: some programs leave out the `\r`.
    newline: &'static [u8],
    state: State,
}

#[derive(PartialEq)]
enum State {
    /// Before the first part, where anything may stand.
    Before,
    /// In a part, of which nothing was read yet.
    Start,
    Inside,
    /// Behind the data of a part.
    Behind,
}

impl Parts<'_> {
    fn new(body: &mut Reader, boundary: String) -> Parts<'_> {
        Parts {
            body,
            buffer: BytesMut::new(),
            ended: false,
            dashes: format!("--{boundary}").into_bytes(),
            newline: b"\r\n",
            state: State::Before,
        }
    }

    async fn more(&mut self) -> Result<(), Error> {
        match self.body.chunk().await? {
            Some(data) => self.buffer.extend_from_slice(&data),
            None => self.ended = true,
        }
        if self.body.received() > MOST {
            return Err(Problem::TooLarge.into());
        }
        Ok(())
    }

    /// A line with its end, which only the last one may lack.
    async fn line(&mut self) -> Result<BytesMut, Error> {
        let mut seen = 0;
        loop {
            if let Some(at) = self.buffer[seen..].iter().position(|c| *c == b'\n') {
                return Ok(self.buffer.split_to(seen + at + 1));
            }
            seen = self.buffer.len();
            if seen > LONGEST_HEAD {
                return Err(Problem::Format.into());
            }
            if self.ended {
                return Ok(self.buffer.split());
            }
            self.more().await?;
        }
    }

    /// The head of the next part; `None` behind the last one.
    async fn next(&mut self) -> Result<Option<Head>, Error> {
        let mut separated = false;
        loop {
            let line = self.line().await?;
            if let Some(rest) = line.strip_prefix(self.dashes.as_slice()) {
                let end = |rest: &[u8]| {
                    let from = rest.iter().position(|c| !matches!(c, b' ' | b'\t'));
                    rest[from.unwrap_or(rest.len())..].to_vec()
                };
                if let Some(rest) = rest.strip_prefix(b"--") {
                    let rest = end(rest);
                    if rest.is_empty() || rest == self.newline {
                        return Ok(None);
                    }
                }
                let rest = end(rest);
                if self.state == State::Before && rest == b"\n" {
                    self.newline = b"\n";
                }
                if rest == self.newline {
                    let head = self.head().await?;
                    self.state = State::Start;
                    return Ok(Some(head));
                }
            }
            if line.is_empty() || !line.ends_with(b"\n") || separated {
                return Err(Problem::Format.into());
            }
            if self.state == State::Before {
                continue;
            }
            if line != *self.newline {
                return Err(Problem::Format.into());
            }
            separated = true;
        }
    }

    async fn head(&mut self) -> Result<Head, Error> {
        let mut lines: Vec<String> = Vec::new();
        let mut length = 0;
        loop {
            let line = self.line().await?;
            length += line.len();
            if line.is_empty() || length > LONGEST_HEAD {
                return Err(Problem::Format.into());
            }
            let line = lossy(&line);
            let text = line.trim_end_matches(['\r', '\n']);
            if text.is_empty() {
                return Ok(Head(lines));
            }
            match lines.last_mut() {
                Some(last) if text.starts_with([' ', '\t']) => {
                    last.push(' ');
                    last.push_str(text.trim());
                }
                _ if text.contains(':') => lines.push(text.to_owned()),
                _ => return Err(Problem::Format.into()),
            }
        }
    }

    /// The next piece of the data of the part; `None` at its end.
    async fn data(&mut self) -> Result<Option<BytesMut>, Error> {
        if self.state == State::Behind {
            return Ok(None);
        }
        loop {
            let (length, end) = self.scan();
            if length > 0 {
                self.state = State::Inside;
                if end == End::Here {
                    self.state = State::Behind;
                }
                return Ok(Some(self.buffer.split_to(length)));
            }
            match end {
                End::Here => {
                    self.state = State::Behind;
                    return Ok(None);
                }
                End::Open if self.ended => return Err(Problem::Format.into()),
                End::Open => self.more().await?,
            }
        }
    }

    /// How much of the buffer is data for certain, and whether the part ends
    /// behind it.
    fn scan(&self) -> (usize, End) {
        let buffer = &self.buffer[..];
        if self.state == State::Start {
            // A part without any data
            if buffer.starts_with(&self.dashes) {
                match self.follows(&buffer[self.dashes.len()..]) {
                    Some(true) => return (0, End::Here),
                    Some(false) => return (self.dashes.len(), End::Open),
                    None => return (0, End::Open),
                }
            }
            if self.dashes.starts_with(buffer) {
                return (0, End::Open);
            }
        }
        let mark = [self.newline, &self.dashes].concat();
        let mut from = 0;
        while let Some(at) = find(&buffer[from..], &mark).map(|at| from + at) {
            let behind = at + mark.len();
            match self.follows(&buffer[behind..]) {
                Some(true) => return (at, End::Here),
                Some(false) => from = behind,
                None => return (at, End::Open),
            }
        }
        // The end may be the beginning of a mark
        let last = buffer.iter().rposition(|c| *c == mark[0]);
        match last {
            Some(at) if mark.starts_with(&buffer[at..]) => (at, End::Open),
            _ => (buffer.len(), End::Open),
        }
    }

    /// Whether what stands behind a boundary makes it one. `None` when that
    /// cannot be said yet.
    fn follows(&self, rest: &[u8]) -> Option<bool> {
        match rest {
            [] => self.ended.then_some(true),
            [b' ' | b'\t' | b'\r' | b'\n', ..] | [b'-', b'-', ..] => Some(true),
            [b'-'] => self.ended.then_some(false),
            _ => Some(false),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    Here,
    Open,
}

fn find(text: &[u8], what: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = text[from..].iter().position(|c| *c == what[0]) {
        if text[from + at..].starts_with(what) {
            return Some(from + at);
        }
        from += at + 1;
    }
    None
}

/// The lines before the data of a part.
struct Head(Vec<String>);

impl Head {
    /// The name of the field and that of the file, which is empty for a field
    /// that is no file. `None` for what is neither.
    fn names(&self) -> Option<(String, String)> {
        let disposition = self.0.iter().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-disposition")
                .then(|| value.trim())
        })?;
        let (kind, mut parameters) = media::parse(disposition)?;
        let field = parameters.remove("name").filter(|name| !name.is_empty())?;
        if kind != "form-data" {
            return None;
        }
        let file = parameters.remove("filename").unwrap_or_default();
        let last = file.trim_end_matches('/').rsplit('/').next();
        let file = match last.unwrap_or_default() {
            "" if !file.is_empty() => "/".to_owned(),
            name => name.to_owned(),
        };
        Some((field, file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_fields_and_files() {
        for (disposition, names) in [
            ("form-data; name=\"file\"", Some(("file", ""))),
            (
                "form-data; name=file; filename=a.torrent",
                Some(("file", "a.torrent")),
            ),
            (
                "form-data; name=\"file[]\"; filename=\"a \\\"b\\\"; c.torrent\"",
                Some(("file[]", "a \"b\"; c.torrent")),
            ),
            (
                "Form-Data; NAME=\"file\"; FileName=\"C:\\dir\\a.torrent\"",
                Some(("file", "C:\\dir\\a.torrent")),
            ),
            (
                "form-data; name=\"f\"; filename=\"/etc/../x/y\"",
                Some(("f", "y")),
            ),
            (
                "form-data; name=\"f\"; filename=\"x\"; filename*=UTF-8''%E4%B8%AD.torrent",
                Some(("f", "中.torrent")),
            ),
            ("form-data; name=\"\u{4e2d}\"", Some(("中", ""))),
            ("form-data; name=\"\"", None),
            ("form-data", None),
            ("attachment; name=\"file\"", None),
            ("form-data; name=\"file", None),
            ("form-data; name=\"a\"; name=\"b\"", None),
        ] {
            let head = Head(vec![
                "Content-Type: text/plain".to_owned(),
                format!("content-disposition: {disposition}"),
            ]);
            let expected = names.map(|(a, b)| (a.to_owned(), b.to_owned()));
            assert_eq!(head.names(), expected, "{disposition}");
        }
    }

    #[test]
    fn where_the_parts_are_apart() {
        let boundary = |header| media::parse(header)?.1.remove("boundary");
        assert_eq!(
            boundary("multipart/form-data; boundary=----x'y").as_deref(),
            Some("----x'y")
        );
        assert_eq!(
            boundary("multipart/form-data;boundary=\"a b\";").as_deref(),
            Some("a b")
        );
        assert_eq!(boundary("multipart/form-data"), None);
        assert_eq!(boundary("multipart/form-data; boundary"), None);
    }
}
