//! What a request is answered with.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use dcd_compat::json;
use dcd_i18n::Language;
use http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderName, HeaderValue, X_CONTENT_TYPE_OPTIONS};
use http::{HeaderMap, Response, StatusCode};
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use hyper::ext::ReasonPhrase;
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, spawn_blocking};

const JSON: &str = "application/json; charset=utf-8";
/// How much of a file is read at a time.
const CHUNK: u64 = 64 << 10;

/// An answer. What the API says goes out as JSON; see [`crate::file`] for
/// files.
#[derive(Debug)]
pub struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Body,
    /// Whether it is taken as it is, without what every answer of the API has.
    complete: bool,
}

impl Answer {
    /// `200`. The keys of a `serde_json` object come in the order of the
    /// alphabet, the fields of a type in the order they are declared.
    pub fn json(value: &(impl Serialize + ?Sized)) -> Answer {
        let mut text = Vec::new();
        match json::line(&mut text, value) {
            Ok(()) => Answer::bytes(text).with_header(CONTENT_TYPE, JSON),
            // Only a map whose keys are no text gets here
            Err(_) => Error::internal().answer(Language::ENGLISH),
        }
    }

    /// `{"ok":true}`
    pub fn ok() -> Answer {
        Answer::json(&json!({ "ok": true }))
    }

    /// `204`
    pub fn no_content() -> Answer {
        Answer {
            status: StatusCode::NO_CONTENT,
            ..Answer::bytes(Bytes::new())
        }
    }

    pub fn bytes(body: impl Into<Bytes>) -> Answer {
        Answer::with_body(Body(Kind::Bytes(Some(body.into()))))
    }

    /// Sends what comes out of the channel, until it is closed.
    pub fn stream(chunks: mpsc::Receiver<Bytes>) -> Answer {
        Answer::with_body(Body(Kind::Stream(chunks)))
    }

    pub(crate) fn pieces(file: File, pieces: impl IntoIterator<Item = Piece>) -> Answer {
        Answer::with_body(Body(Kind::File(Pieces {
            file: Arc::new(file),
            left: pieces.into_iter().collect(),
            reading: None,
        })))
    }

    fn with_body(body: Body) -> Answer {
        Answer {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body,
            complete: false,
        }
    }

    pub(crate) fn text(status: u16, text: &str) -> Answer {
        Answer::bytes(format!("{text}\n"))
            .with_status(status)
            .with_header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .with_header(X_CONTENT_TYPE_OPTIONS, "nosniff")
            .bare()
    }

    pub fn with_status(mut self, status: u16) -> Answer {
        self.status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        self
    }

    /// Sets a header. What would end the header early becomes a space.
    pub fn with_header(mut self, name: HeaderName, value: &str) -> Answer {
        let value = value.replace(['\r', '\n'], " ");
        if let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) {
            self.headers.insert(name, value);
        }
        self
    }

    /// Leaves out what every answer of the API has.
    pub(crate) fn bare(mut self) -> Answer {
        self.complete = true;
        self
    }

    pub fn status(&self) -> u16 {
        self.status.as_u16()
    }

    /// The whole text of a `200`. `None` when it comes out of a file or a
    /// channel.
    pub(crate) fn whole(&self) -> Option<&Bytes> {
        match &self.body.0 {
            Kind::Bytes(text) if self.status == StatusCode::OK => text.as_ref(),
            _ => None,
        }
    }

    /// With another text under the same headers.
    pub(crate) fn with_body_of(mut self, text: impl Into<Bytes>) -> Answer {
        self.body = Body(Kind::Bytes(Some(text.into())));
        self
    }

    #[cfg(test)]
    pub(crate) fn text_sent(&self) -> &[u8] {
        match &self.body.0 {
            Kind::Bytes(Some(text)) => text,
            _ => b"",
        }
    }

    #[cfg(test)]
    pub(crate) fn header(&self, name: &HeaderName) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// With `no-store` and `nosniff`, unless the answer says otherwise.
    pub(crate) fn of_the_api(mut self) -> Answer {
        if !self.complete {
            let headers = &mut self.headers;
            headers
                .entry(CACHE_CONTROL)
                .or_insert(HeaderValue::from_static("no-store"));
            headers
                .entry(X_CONTENT_TYPE_OPTIONS)
                .or_insert(HeaderValue::from_static("nosniff"));
        }
        self
    }
}

impl From<Answer> for Response<Body> {
    fn from(answer: Answer) -> Response<Body> {
        let mut response = Response::new(answer.body);
        *response.status_mut() = answer.status;
        *response.headers_mut() = answer.headers;
        // Two of them have another name in the standard now
        let name = match answer.status.as_u16() {
            413 => ReasonPhrase::from_static(b"Request Entity Too Large"),
            416 => ReasonPhrase::from_static(b"Requested Range Not Satisfiable"),
            _ => return response,
        };
        response.extensions_mut().insert(name);
        response
    }
}

/// An object whose keys come in the order of the alphabet, while the fields of
/// a value stay in the order they are declared.
#[derive(Clone, Debug, Default)]
pub struct Object(BTreeMap<&'static str, Vec<u8>>);

impl Object {
    pub fn set(&mut self, key: &'static str, value: &(impl Serialize + ?Sized)) {
        let mut text = Vec::new();
        if json::append(&mut text, value).is_ok() {
            self.0.insert(key, text);
        }
    }

    /// Sets what is JSON already.
    pub fn set_text(&mut self, key: &'static str, json: Vec<u8>) {
        self.0.insert(key, json);
    }

    fn into_text(self) -> Vec<u8> {
        let values = self
            .0
            .iter()
            .map(|(key, value)| key.len() + value.len() + 4);
        let mut text = Vec::with_capacity(values.sum::<usize>() + 3);
        text.push(b'{');
        for (key, value) in self.0 {
            if text.len() > 1 {
                text.push(b',');
            }
            text.extend_from_slice(format!("\"{key}\":").as_bytes());
            text.extend(value);
        }
        text.push(b'}');
        text
    }
}

impl From<Object> for Answer {
    fn from(object: Object) -> Answer {
        let mut text = object.into_text();
        text.push(b'\n');
        Answer::bytes(text).with_header(CONTENT_TYPE, JSON)
    }
}

/// A request that is refused, or did not work out. It is sent as
/// `{"error":{"code","message"}}` with the message in the language of the
/// caller.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    status: u16,
    code: &'static str,
    message: Cow<'static, str>,
    more: Map<String, Value>,
}

impl Error {
    /// The message is English; it is the key of its translations.
    pub fn new(status: u16, code: &'static str, message: impl Into<Cow<'static, str>>) -> Error {
        Error {
            status,
            code,
            message: message.into(),
            more: Map::new(),
        }
    }

    /// `400 failed`, with a message of its own.
    pub fn failed(message: impl ToString) -> Error {
        Error::new(400, "failed", message.to_string())
    }

    pub fn not_found(message: impl Into<Cow<'static, str>>) -> Error {
        Error::new(404, "not_found", message)
    }

    /// Something is wrong here, not with the request.
    pub fn internal() -> Error {
        Error::new(500, "internal", "Internal error")
    }

    /// Says something beside the error.
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Error {
        self.more.insert(key.to_owned(), value.into());
        self
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn answer(mut self, language: Language) -> Answer {
        let message = dcd_i18n::translate(language, &self.message);
        let error = json!({ "code": self.code, "message": message });
        self.more.insert("error".to_owned(), error);
        Answer::json(&self.more).with_status(self.status)
    }
}

impl From<dcd_core::Error> for Error {
    fn from(error: dcd_core::Error) -> Error {
        Error::new(error.status(), error.code(), error.to_string())
    }
}

impl From<dcd_auth::Refusal> for Error {
    fn from(refusal: dcd_auth::Refusal) -> Error {
        Error::new(refusal.status(), refusal.code(), refusal.message())
    }
}

impl From<json::BodyError> for Error {
    fn from(error: json::BodyError) -> Error {
        Error::new(400, "bad_request", error.to_string())
    }
}

impl From<dcd_store::Error> for Error {
    fn from(error: dcd_store::Error) -> Error {
        dcd_logs::log!("api: the database: {error}");
        Error::internal()
    }
}

/// What is sent after the headers.
#[derive(Debug)]
pub struct Body(Kind);

#[derive(Debug)]
enum Kind {
    Bytes(Option<Bytes>),
    File(Pieces),
    Stream(mpsc::Receiver<Bytes>),
}

/// A part of an answer made from a file.
#[derive(Debug)]
pub(crate) enum Piece {
    Text(Bytes),
    /// So many bytes from a place in the file.
    File {
        at: u64,
        length: u64,
    },
}

/// A file is read while it is sent, so a large one takes no more memory than
/// a small one.
#[derive(Debug)]
struct Pieces {
    file: Arc<File>,
    left: VecDeque<Piece>,
    reading: Option<JoinHandle<io::Result<Bytes>>>,
}

impl Pieces {
    fn poll(&mut self, context: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        loop {
            if let Some(reading) = &mut self.reading {
                let read = ready!(Pin::new(reading).poll(context));
                self.reading = None;
                return Poll::Ready(Some(read.map_err(io::Error::other).flatten()));
            }
            match self.left.pop_front() {
                None => return Poll::Ready(None),
                Some(Piece::Text(text)) => return Poll::Ready(Some(Ok(text))),
                Some(Piece::File { length: 0, .. }) => {}
                Some(Piece::File { at, length }) => {
                    let now = length.min(CHUNK);
                    self.left.push_front(Piece::File {
                        at: at + now,
                        length: length - now,
                    });
                    let file = self.file.clone();
                    self.reading = Some(spawn_blocking(move || {
                        let mut chunk = vec![0; now as usize];
                        file.read_exact_at(&mut chunk, at)?;
                        Ok(chunk.into())
                    }));
                }
            }
        }
    }

    fn length(&self) -> u64 {
        let length = |piece: &Piece| match piece {
            Piece::Text(text) => text.len() as u64,
            Piece::File { length, .. } => *length,
        };
        self.left.iter().map(length).sum()
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let chunk = match &mut self.0 {
            Kind::Bytes(bytes) => bytes.take().map(Ok),
            Kind::File(pieces) => ready!(pieces.poll(context)),
            Kind::Stream(chunks) => ready!(chunks.poll_recv(context)).map(Ok),
        };
        Poll::Ready(chunk.map(|chunk| chunk.map(Frame::data)))
    }

    fn is_end_stream(&self) -> bool {
        match &self.0 {
            Kind::Bytes(bytes) => bytes.as_ref().is_none_or(Bytes::is_empty),
            Kind::File(pieces) => pieces.reading.is_none() && pieces.length() == 0,
            Kind::Stream(_) => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.0 {
            Kind::Bytes(bytes) => {
                SizeHint::with_exact(bytes.as_ref().map_or(0, |bytes| bytes.len() as u64))
            }
            // Only asked before anything is read
            Kind::File(pieces) if pieces.reading.is_none() => SizeHint::with_exact(pieces.length()),
            _ => SizeHint::default(),
        }
    }
}
