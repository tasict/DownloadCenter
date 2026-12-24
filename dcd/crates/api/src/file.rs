//! Answering with a file: the conditions of a request, and parts of the file.

use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dcd_compat::url::{Part, escape};
use http::HeaderMap;
use http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_RANGE, CONTENT_TYPE, ETAG, HeaderName, IF_MATCH,
    IF_MODIFIED_SINCE, IF_NONE_MATCH, IF_RANGE, IF_UNMODIFIED_SINCE, LAST_MODIFIED, RANGE,
};

use crate::answer::{Answer, Piece};

/// The value of `Content-Disposition` for a file of this name, `inline` or as an
/// `attachment`.
pub fn disposition(kind: &str, name: &str) -> String {
    let simple = |c: char| match c {
        '"' | '\\' => '_',
        ' '..='~' => c,
        _ => '_',
    };
    let ascii: String = name.chars().map(simple).collect();
    let escaped = escape(name, Part::Segment);
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{escaped}")
}

/// What separates the parts when several were asked for: 60 digits nobody can
/// have put into a file.
fn boundary() -> String {
    let mut digits: String = std::iter::repeat_with(|| RandomState::new().hash_one(()))
        .take(4)
        .map(|number| format!("{number:016x}"))
        .collect();
    digits.truncate(60);
    digits
}

/// A file, or its beginning, that is to be sent.
#[derive(Debug)]
pub struct Content {
    pub file: File,
    /// How much of the file there is to see.
    pub size: u64,
    pub modified: SystemTime,
    pub content_type: String,
}

impl Content {
    /// The answer to a `GET` with these headers: the file, a part of it, or
    /// that it did not change. `headers` go with it.
    pub fn answer(self, request: &HeaderMap, headers: &[(HeaderName, &str)]) -> Answer {
        let dress = |mut answer: Answer, without: &[HeaderName]| {
            for (name, value) in headers {
                if !without.contains(name) {
                    answer = answer.with_header(name.clone(), value);
                }
            }
            answer
        };
        let modified = whole_seconds(self.modified);
        let dated = |answer: Answer| match modified {
            Some(time) => answer.with_header(LAST_MODIFIED, &httpdate::fmt_http_date(time)),
            None => answer,
        };
        let condition = Conditions { request, modified };
        if !condition.still_wanted() {
            let answer = Answer::bytes("").with_status(412);
            return dated(dress(answer, &[])).with_header(CONTENT_TYPE, &self.content_type);
        }
        if condition.known_already() {
            return dated(dress(Answer::bytes("").with_status(304), &[]));
        }
        let ranges = match condition.ranges(self.size) {
            Ok(ranges) => ranges,
            Err(error) => {
                let answer = Answer::text(416, error.message());
                // What belongs to the file does not go with a refusal
                let answer = dress(answer, &[CACHE_CONTROL, ETAG, LAST_MODIFIED]);
                return match error {
                    BadRange::Beyond => {
                        answer.with_header(CONTENT_RANGE, &format!("bytes */{}", self.size))
                    }
                    BadRange::Nonsense => answer,
                };
            }
        };
        let answer = match ranges[..] {
            [] => Answer::pieces(
                self.file,
                [Piece::File {
                    at: 0,
                    length: self.size,
                }],
            )
            .with_header(CONTENT_TYPE, &self.content_type),
            [range] => Answer::pieces(self.file, [range.piece()])
                .with_status(206)
                .with_header(CONTENT_TYPE, &self.content_type)
                .with_header(CONTENT_RANGE, &range.of(self.size)),
            _ => {
                let mut pieces = Vec::new();
                let boundary = boundary();
                for (number, range) in ranges.iter().enumerate() {
                    let head = format!(
                        "{}--{boundary}\r\nContent-Range: {}\r\nContent-Type: {}\r\n\r\n",
                        if number == 0 { "" } else { "\r\n" },
                        range.of(self.size),
                        self.content_type,
                    );
                    pieces.push(Piece::Text(head.into()));
                    pieces.push(range.piece());
                }
                pieces.push(Piece::Text(format!("\r\n--{boundary}--\r\n").into()));
                Answer::pieces(self.file, pieces)
                    .with_status(206)
                    .with_header(
                        CONTENT_TYPE,
                        &format!("multipart/byteranges; boundary={boundary}"),
                    )
            }
        };
        dated(dress(answer, &[])).with_header(ACCEPT_RANGES, "bytes")
    }
}

/// Headers have seconds only. No date at all when the file has none.
fn whole_seconds(time: SystemTime) -> Option<SystemTime> {
    let seconds = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    (seconds > 0).then(|| UNIX_EPOCH + Duration::from_secs(seconds))
}

struct Conditions<'a> {
    request: &'a HeaderMap,
    modified: Option<SystemTime>,
}

impl Conditions<'_> {
    fn header(&self, name: HeaderName) -> Option<&[u8]> {
        let value = self.request.get(name)?.as_bytes();
        (!value.is_empty()).then_some(value)
    }

    fn date(&self, name: HeaderName) -> Option<SystemTime> {
        let text = std::str::from_utf8(self.header(name)?).ok()?;
        httpdate::parse_http_date(text).ok()
    }

    /// There are no tags, so only `*` ever matches one.
    fn still_wanted(&self) -> bool {
        if let Some(tags) = self.header(IF_MATCH) {
            return any_tag(tags);
        }
        match (self.date(IF_UNMODIFIED_SINCE), self.modified) {
            (Some(date), Some(modified)) => modified <= date,
            _ => true,
        }
    }

    fn known_already(&self) -> bool {
        if let Some(tags) = self.header(IF_NONE_MATCH) {
            return any_tag(tags);
        }
        match (self.date(IF_MODIFIED_SINCE), self.modified) {
            (Some(date), Some(modified)) => modified <= date,
            _ => false,
        }
    }

    /// Nothing when the whole file is to be sent.
    fn ranges(&self, size: u64) -> Result<Vec<Range>, BadRange> {
        let Some(ranges) = self.header(RANGE) else {
            return Ok(Vec::new());
        };
        if self.header(IF_RANGE).is_some() {
            let date = self.date(IF_RANGE);
            if date.is_none() || date != self.modified {
                return Ok(Vec::new());
            }
        }
        match parse_ranges(ranges, size) {
            // Some players ask for a range of whatever it is
            Err(BadRange::Beyond) if size == 0 => Ok(Vec::new()),
            // More than the file: not worth the trouble
            Ok(ranges) if ranges.iter().map(|range| range.length).sum::<u64>() > size => {
                Ok(Vec::new())
            }
            ranges => ranges,
        }
    }
}

/// Whether a list of tags has a `*` where one is expected.
fn any_tag(list: &[u8]) -> bool {
    let mut rest = list;
    loop {
        rest = rest.trim_ascii_start();
        rest = match rest {
            [b'*', ..] => return true,
            [b',', rest @ ..] => rest,
            _ => match after_tag(rest) {
                Some(rest) => rest,
                None => return false,
            },
        };
    }
}

/// What stands behind `"tag"` or `W/"tag"`.
fn after_tag(text: &[u8]) -> Option<&[u8]> {
    let text = text
        .strip_prefix(b"W/")
        .unwrap_or(text)
        .strip_prefix(b"\"")?;
    let end = text
        .iter()
        .position(|c| !matches!(c, 0x21 | 0x23..=0x7e | 0x80..))?;
    (text[end] == b'"').then(|| &text[end + 1..])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    start: u64,
    length: u64,
}

impl Range {
    fn of(self, size: u64) -> String {
        // An empty range at the start has no last byte: -1
        let last = (self.start + self.length) as i64 - 1;
        format!("bytes {}-{last}/{size}", self.start)
    }

    fn piece(self) -> Piece {
        Piece::File {
            at: self.start,
            length: self.length,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BadRange {
    Beyond,
    Nonsense,
}

impl BadRange {
    fn message(self) -> &'static str {
        match self {
            BadRange::Beyond => "invalid range: failed to overlap",
            BadRange::Nonsense => "invalid range",
        }
    }
}

fn parse_ranges(text: &[u8], size: u64) -> Result<Vec<Range>, BadRange> {
    let text = text.strip_prefix(b"bytes=").ok_or(BadRange::Nonsense)?;
    let mut ranges = Vec::new();
    let mut beyond = false;
    for range in text.split(|c| *c == b',') {
        let range = range.trim_ascii();
        if range.is_empty() {
            continue;
        }
        let dash = range.iter().position(|c| *c == b'-');
        let (start, end) = range.split_at(dash.ok_or(BadRange::Nonsense)?);
        let (start, end) = (start.trim_ascii(), end[1..].trim_ascii());
        if start.is_empty() {
            // The last bytes
            let length = number(end)?.min(size);
            ranges.push(Range {
                start: size - length,
                length,
            });
            continue;
        }
        let start = number(start)?;
        if start >= size {
            beyond = true;
            continue;
        }
        let last = match end {
            [] => size - 1,
            end => number(end)?.min(size - 1),
        };
        if last < start {
            return Err(BadRange::Nonsense);
        }
        ranges.push(Range {
            start,
            length: last - start + 1,
        });
    }
    if beyond && ranges.is_empty() {
        return Err(BadRange::Beyond);
    }
    Ok(ranges)
}

fn number(digits: &[u8]) -> Result<u64, BadRange> {
    std::str::from_utf8(digits)
        .ok()
        .and_then(|digits| digits.parse::<i64>().ok())
        .and_then(|number| u64::try_from(number).ok())
        .ok_or(BadRange::Nonsense)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use http::Response;
    use http_body_util::BodyExt;

    use super::*;

    /// 2026-10-02 12:00:00 UTC, and half a second.
    const TIME: Duration = Duration::from_millis(1_790_942_400_500);

    async fn ask(text: &str, headers: &[(&'static str, &str)]) -> String {
        let path = std::env::temp_dir().join(format!(
            "dcd-api-file-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        File::create(&path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        let content = Content {
            file: File::open(&path).unwrap(),
            size: text.len() as u64,
            modified: UNIX_EPOCH + TIME,
            content_type: "text/plain".to_owned(),
        };
        std::fs::remove_file(&path).unwrap();
        let mut request = HeaderMap::new();
        for (name, value) in headers {
            request.insert(*name, value.parse().unwrap());
        }
        let answer = content.answer(&request, &[(CACHE_CONTROL, "no-cache")]);
        let response = Response::from(answer);
        let mut told = response.status().as_u16().to_string();
        for name in [
            "content-type",
            "content-range",
            "last-modified",
            "cache-control",
        ] {
            if let Some(value) = response.headers().get(name) {
                told += &format!(" {}", value.to_str().unwrap());
            }
        }
        let body = response.into_body().collect().await.unwrap().to_bytes();
        format!("{told}: {}", String::from_utf8_lossy(&body))
    }

    const DATE: &str = "Fri, 02 Oct 2026 12:00:00 GMT";

    #[tokio::test]
    async fn the_whole_file() {
        let whole = format!("200 text/plain {DATE} no-cache: 0123456789");
        assert_eq!(ask("0123456789", &[]).await, whole);
        for headers in [
            &[("if-none-match", "\"a\", W/\"b\"")][..],
            &[("if-match", "*")],
            &[("if-modified-since", "Fri, 02 Oct 2026 11:59:59 GMT")],
            &[("if-modified-since", "yesterday")],
            &[("if-unmodified-since", DATE)],
            // The tag decides alone
            &[("if-none-match", "\"a\""), ("if-modified-since", DATE)],
            &[("range", "bytes=0-9,0-9")],
            &[("range", "bytes=1-2"), ("if-range", "\"a\"")],
            &[
                ("range", "bytes=1-2"),
                ("if-range", "Fri, 02 Oct 2026 11:59:59 GMT"),
            ],
        ] {
            assert_eq!(ask("0123456789", headers).await, whole, "{headers:?}");
        }
    }

    #[tokio::test]
    async fn it_did_not_change() {
        let known = format!("304 {DATE} no-cache: ");
        for headers in [
            &[("if-none-match", "*")][..],
            &[("if-none-match", "\"a\" , *")],
            &[("if-modified-since", DATE)],
            &[("if-modified-since", "Fri, 02 Oct 2099 12:00:00 GMT")],
            &[("if-modified-since", DATE), ("range", "bytes=1-2")],
        ] {
            assert_eq!(ask("0123456789", headers).await, known, "{headers:?}");
        }
        for headers in [
            &[("if-match", "\"a\"")][..],
            &[("if-unmodified-since", "Fri, 02 Oct 2026 11:59:59 GMT")],
        ] {
            let answer = ask("0123456789", headers).await;
            assert!(answer.starts_with("412 "), "{headers:?}: {answer}");
        }
    }

    #[tokio::test]
    async fn parts() {
        for (range, answer) in [
            ("bytes=2-4", "bytes 2-4/10 @ no-cache: 234"),
            ("bytes=8-", "bytes 8-9/10 @ no-cache: 89"),
            ("bytes=-3", "bytes 7-9/10 @ no-cache: 789"),
            ("bytes=5-500", "bytes 5-9/10 @ no-cache: 56789"),
            ("bytes=0-0, 30-40", "bytes 0-0/10 @ no-cache: 0"),
            ("bytes= -20", "bytes 0-9/10 @ no-cache: 0123456789"),
        ] {
            let answer = format!("206 text/plain {}", answer.replace('@', DATE));
            assert_eq!(ask("0123456789", &[("range", range)]).await, answer);
        }
        let several = ask("0123456789", &[("range", "bytes=0-1,8-")]).await;
        let (head, body) = several.split_once(": ").unwrap();
        let head = head
            .strip_prefix("206 multipart/byteranges; boundary=")
            .unwrap();
        let (boundary, head) = head.split_once(' ').unwrap();
        assert_eq!(
            (boundary.len(), head),
            (60, format!("{DATE} no-cache").as_str())
        );
        assert_eq!(
            body.replace(boundary, "B"),
            "--B\r\nContent-Range: bytes 0-1/10\r\nContent-Type: text/plain\r\n\r\n01\r\n\
             --B\r\nContent-Range: bytes 8-9/10\r\nContent-Type: text/plain\r\n\r\n89\r\n--B--\r\n"
        );
    }

    #[tokio::test]
    async fn no_such_part() {
        let plain = "text/plain; charset=utf-8";
        assert_eq!(
            ask("0123456789", &[("range", "bytes=10-")]).await,
            format!("416 {plain} bytes */10: invalid range: failed to overlap\n")
        );
        for range in [
            "2-4",
            "bytes=a-b",
            "bytes=4-2",
            "bytes=-",
            "bytes=--1",
            "bytes=3",
        ] {
            assert_eq!(
                ask("0123456789", &[("range", range)]).await,
                format!("416 {plain}: invalid range\n"),
                "{range}"
            );
        }
        // An empty file has no parts
        assert_eq!(
            ask("", &[("range", "bytes=0-")]).await,
            format!("200 text/plain {DATE} no-cache: ")
        );
    }

    #[tokio::test]
    async fn a_large_file_comes_in_pieces() {
        let text = "0123456789abcdef".repeat(20_000);
        let answer = ask(&text, &[("range", "bytes=65530-262200")]).await;
        assert_eq!(answer.split_once(": ").unwrap().1, &text[65530..=262_200]);
    }
}
