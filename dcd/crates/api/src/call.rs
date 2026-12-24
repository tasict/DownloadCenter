//! A request, as a handler gets it.

use std::borrow::Cow;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use dcd_auth::Address;
use dcd_compat::json::{self, Decode};
use dcd_compat::text::lossy;
use dcd_compat::url::Query;
use dcd_i18n::Language;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderName, Method};

use crate::answer::Error;
use crate::body::{Places, Reader};
use crate::compact::Wishes;
use crate::form::{self, Form};
use crate::mux::Params;

/// A body up to this size is read at once; a larger one takes a place among
/// the uploads.
const SMALL: usize = 64 << 10;

/// Counts the use of something for the usage statistics. The names are fixed
/// ones out of the code, never anything out of a request.
pub type Counter = Arc<dyn Fn(&str) + Send + Sync>;

/// What requests share.
pub(crate) struct Shared {
    pub places: Places,
    /// Where uploads go while they are needed.
    pub uploads: PathBuf,
    pub count: Option<Counter>,
}

/// A request of the REST API.
pub struct Call {
    pub(crate) method: Method,
    /// Without its escapes.
    pub(crate) path: String,
    pub(crate) headers: HeaderMap,
    pub(crate) params: Params,
    pub(crate) query: Query,
    pub(crate) peer: SocketAddr,
    pub(crate) address: Address,
    pub(crate) language: Language,
    /// Whose request it is; empty when that is not known.
    pub(crate) account: String,
    pub(crate) body: Reader,
    pub(crate) shared: Arc<Shared>,
}

impl Call {
    /// The part of the path the route has `{name}` for.
    pub fn param(&self, name: &str) -> &str {
        let mut params = self.params.iter();
        params
            .find(|(n, _)| *n == name)
            .map_or("", |(_, value)| value)
    }

    /// A parameter of the query; empty when there is none.
    pub fn query(&self, name: &str) -> Cow<'_, str> {
        self.query.get(name).map_or(Cow::Borrowed(""), lossy)
    }

    /// The other side of the connection, which may be the NAS's web server. For
    /// everything but [`Auth::authenticate`](dcd_auth::Auth::authenticate) there
    /// is [`Call::address`].
    pub fn peer(&self) -> SocketAddr {
        self.peer
    }

    pub fn method(&self) -> &Method {
        &self.method
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn header(&self, name: &HeaderName) -> Cow<'_, str> {
        let value = self.headers.get(name);
        value.map_or(Cow::Borrowed(""), |value| lossy(value.as_bytes()))
    }

    /// Who is asking, for limits and for people to read.
    pub fn address(&self) -> &Address {
        &self.address
    }

    /// The language of the page. English for programs that say nothing.
    pub fn language(&self) -> Language {
        self.language
    }

    /// How the caller wants long answers.
    pub fn wishes(&self) -> Wishes {
        Wishes::of(&self.headers)
    }

    /// A message in the language of the page.
    pub fn say<'m>(&self, message: &'m str) -> Cow<'m, str> {
        dcd_i18n::translate(self.language, message)
    }

    /// Counts the use of something; see [`Counter`].
    pub fn count(&self, name: &str) {
        if let Some(count) = &self.shared.count {
            count(name);
        }
    }

    /// Reads the JSON in the body. Nothing is changed when there is none.
    pub async fn json<T: Decode>(&mut self, into: &mut T) -> Result<(), Error> {
        let text = self.bytes(json::BODY_LIMIT).await?;
        Ok(json::decode_body(&text, into)?)
    }

    /// The body as it is, up to so many bytes; the rest is not looked at.
    pub async fn bytes(&mut self, most: usize) -> Result<Vec<u8>, Error> {
        let mut text = Vec::new();
        let mut place = None;
        while text.len() < most
            && let Some(chunk) = self.body.chunk().await?
        {
            text.extend_from_slice(&chunk);
            if text.len() > SMALL && place.is_none() {
                place = self.place().await;
            }
        }
        text.truncate(most);
        Ok(text)
    }

    /// Whether the body is a form with files.
    pub fn is_form(&self) -> bool {
        self.header(&CONTENT_TYPE).starts_with("multipart/")
    }

    /// Reads the form in the body. Only so many are read at once; the others
    /// wait.
    pub async fn form(&mut self) -> Result<Form, Error> {
        let place = self.place().await.ok_or_else(Error::internal)?;
        let content_type = self.header(&CONTENT_TYPE).into_owned();
        form::read(&content_type, &mut self.body, &self.shared.uploads, place).await
    }

    async fn place(&mut self) -> Option<crate::body::Place> {
        let place = self.shared.places.take(&self.account).await;
        self.body.begin();
        place
    }
}
