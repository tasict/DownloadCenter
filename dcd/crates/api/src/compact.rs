//! Long answers that are asked for again and again: a caller that understands
//! compression gets them compressed, and one that names what it has already is
//! only told that nothing changed.
//!
//! Neither reaches a caller that does not ask. Answers with secrets in them do
//! not belong here: the length of a compressed one says something about them.

use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::sync::LazyLock;

use flate2::Compression;
use flate2::write::GzEncoder;
use http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, ETAG, GetAll, IF_NONE_MATCH, VARY};
use http::{HeaderMap, HeaderValue};

use crate::answer::Answer;

/// A shorter answer fits into one packet as it is.
const SHORT: usize = 1400;

/// What a caller said about a long answer.
#[derive(Clone, Debug, Default)]
pub struct Wishes {
    gzip: bool,
    /// It has these already.
    known: Vec<HeaderValue>,
}

impl Wishes {
    pub(crate) fn of(headers: &HeaderMap) -> Wishes {
        Wishes {
            gzip: takes_gzip(headers.get_all(ACCEPT_ENCODING)),
            known: headers.get_all(IF_NONE_MATCH).iter().cloned().collect(),
        }
    }

    /// The answer in the shape the caller wants. This takes a while: call it
    /// where nobody else waits.
    pub fn shape(&self, answer: impl Into<Answer>) -> Answer {
        let answer = answer.into();
        if !self.gzip && self.known.is_empty() {
            return answer;
        }
        let Some(text) = answer.whole().cloned() else {
            return answer;
        };
        let tag = tag(&text);
        if self.known.iter().any(|list| names(list.as_bytes(), &tag)) {
            return Answer::bytes("")
                .with_status(304)
                .with_header(ETAG, &tag)
                .with_header(VARY, "Accept-Encoding");
        }
        let answer = answer
            .with_header(ETAG, &tag)
            .with_header(VARY, "Accept-Encoding");
        if !self.gzip || text.len() < SHORT {
            return answer;
        }
        match compressed(&text) {
            Ok(short) => answer
                .with_body_of(short)
                .with_header(CONTENT_ENCODING, "gzip"),
            Err(_) => answer,
        }
    }
}

/// The same for the same text, until dcd is started again. A weak one: the
/// compressed text has it too.
fn tag(text: &[u8]) -> String {
    static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    format!("W/\"{:016x}\"", KEY.hash_one(text))
}

/// Whether a list of tags has this one, weak or not. `*` is none: who says
/// that has no copy to go on with, and always got an answer.
fn names(list: &[u8], tag: &str) -> bool {
    let plain = |tag: &[u8]| tag.strip_prefix(b"W/").unwrap_or(tag).to_vec();
    let tag = plain(tag.as_bytes());
    let mut list = list.split(|c| *c == b',').map(<[u8]>::trim_ascii);
    list.any(|known| plain(known) == tag)
}

/// Whether a caller names gzip. `*` is not enough: that is also what programs
/// say that cannot decompress anything.
fn takes_gzip(lists: GetAll<'_, HeaderValue>) -> bool {
    let lists = lists.iter().filter_map(|list| list.to_str().ok());
    for one in lists.flat_map(|list| list.split(',')) {
        let mut parts = one.split(';').map(str::trim);
        let name = parts.next().unwrap_or("");
        if name.eq_ignore_ascii_case("gzip") {
            let quality = parts.find_map(|part| part.strip_prefix("q="));
            return quality.is_none_or(|q| q.parse::<f32>().is_ok_and(|q| q > 0.0));
        }
    }
    false
}

fn compressed(text: &[u8]) -> std::io::Result<Vec<u8>> {
    let room = Vec::with_capacity(text.len() / 6);
    let mut encoder = GzEncoder::new(room, Compression::fast());
    encoder.write_all(text)?;
    encoder.finish()
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::GzDecoder;

    use super::*;

    fn wishes(headers: &[(http::HeaderName, &str)]) -> Wishes {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(name, value.parse().unwrap());
        }
        Wishes::of(&map)
    }

    fn header(answer: &Answer, name: http::HeaderName) -> Option<&str> {
        answer.header(&name)
    }

    fn long() -> Answer {
        Answer::json(&vec!["the same words again"; 500])
    }

    #[test]
    fn who_does_not_ask_gets_what_there_always_was() {
        let answer = wishes(&[(ACCEPT_ENCODING, "deflate, br")]).shape(long());
        assert_eq!(answer.text_sent(), long().text_sent());
        for name in [ETAG, VARY, CONTENT_ENCODING] {
            assert_eq!(header(&answer, name), None);
        }
    }

    #[test]
    fn compressed_for_who_takes_it() {
        let answer = wishes(&[(ACCEPT_ENCODING, "gzip, deflate")]).shape(long());
        assert_eq!(header(&answer, CONTENT_ENCODING), Some("gzip"));
        assert_eq!(header(&answer, VARY), Some("Accept-Encoding"));
        let short = answer.text_sent();
        let mut text = Vec::new();
        GzDecoder::new(short).read_to_end(&mut text).unwrap();
        assert_eq!(text, long().text_sent());
        assert!(short.len() * 10 < text.len());

        let answer = wishes(&[(ACCEPT_ENCODING, "gzip")]).shape(Answer::ok());
        assert_eq!(header(&answer, CONTENT_ENCODING), None);
        assert_eq!(answer.text_sent(), Answer::ok().text_sent());
    }

    #[test]
    fn only_what_changed_is_sent_again() {
        let first = wishes(&[(ACCEPT_ENCODING, "gzip")]).shape(long());
        let tag = header(&first, ETAG).unwrap();
        let strong = tag.trim_start_matches("W/");
        for known in [tag, strong, &format!("\"other\", {tag}")] {
            let again = wishes(&[(IF_NONE_MATCH, known)]).shape(long());
            assert_eq!(again.status(), 304, "{known}");
            assert!(again.text_sent().is_empty());
            assert_eq!(header(&again, ETAG), Some(tag));
        }
        let any = wishes(&[(IF_NONE_MATCH, "*")]).shape(long());
        assert_eq!((any.status(), any.text_sent()), (200, long().text_sent()));
        let changed = wishes(&[(IF_NONE_MATCH, tag)]).shape(Answer::ok());
        assert_eq!(changed.status(), 200);
        assert_ne!(header(&changed, ETAG), Some(tag));
        assert_eq!(changed.text_sent(), Answer::ok().text_sent());
    }

    #[test]
    fn refusals_stay_as_they_are() {
        let refusal = || crate::Error::not_found("No such task").answer(Default::default());
        let answer = wishes(&[(ACCEPT_ENCODING, "gzip")]).shape(refusal());
        assert_eq!(answer.status(), 404);
        assert_eq!(header(&answer, ETAG), None);
    }

    #[test]
    fn who_takes_gzip() {
        for (list, takes) in [
            ("gzip", true),
            ("br, GZIP;q=0.5", true),
            ("gzip;q=0", false),
            ("gzip; q=0.0, *", false),
            ("*", false),
            ("identity", false),
            ("xgzip", false),
            ("", false),
        ] {
            assert_eq!(wishes(&[(ACCEPT_ENCODING, list)]).gzip, takes, "{list}");
        }
        assert!(!Wishes::default().gzip);
    }
}
