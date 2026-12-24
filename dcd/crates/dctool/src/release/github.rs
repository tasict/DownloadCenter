use std::io::{self, Read};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dcd_compat::json;
use dcd_compat::url::{Part, escape};
use dcd_net::{Caller, Net, Purpose, Request, Response, Roots};
use dcd_release::{Asset, Release};
use http::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use super::flags::Flags;
use crate::console::{Failure, Result, read};

pub const API: &str = "https://api.github.com";

/// What this program calls itself to servers.
pub const AGENT: &str = "dctool";

/// Packages are large, and the line of whoever makes a release can be slow.
const PATIENCE: Duration = Duration::from_secs(30 * 60);
const REDIRECTS: u32 = 10;
/// The most of an answer that is read. A list of releases has their notes.
const ANSWER: u64 = 8 << 20;
/// Releases come in pages of that many, and there are never more pages.
const PAGE: usize = 100;
const PAGES: usize = 20;

/// Where GitHub is, and the token from the environment.
pub struct Account {
    pub api: String,
    pub token: String,
}

/// The releases of one repository.
pub struct GitHub {
    runtime: Rc<Runtime>,
    net: Net,
    api: String,
    repository: String,
    token: String,
}

/// A release with what is needed to change it.
#[derive(Deserialize)]
pub struct Entry {
    id: i64,
    #[serde(default)]
    upload_url: Option<String>,
    #[serde(flatten)]
    pub release: Release,
}

/// What GitHub answers when it refuses something.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Refusal {
    message: String,
}

/// Requests that wait for each other, and trust whom the system trusts.
pub fn connect() -> io::Result<(Runtime, Net)> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    Ok((runtime, Net::new(Roots::load(Path::new("")))))
}

/// Sends a request, and follows where the answer leads. The token does not go
/// along to another server.
pub async fn send(
    net: &Net,
    mut request: Request,
) -> std::result::Result<Response, dcd_net::Error> {
    loop {
        let answer = net.send(&request).await?;
        match request.redirect(&answer, REDIRECTS) {
            Some(next) => request = next?,
            None => return Ok(answer),
        }
    }
}

impl GitHub {
    pub fn new(flags: &Flags, account: Account) -> Result<GitHub> {
        if flags.repository.is_empty() {
            return Err(Failure::new("missing -repo"));
        }
        let mut token = account.token;
        if !flags.token_file.is_empty() {
            let file = read(flags.token_file.as_ref())?;
            token = String::from_utf8_lossy(&file).trim().to_owned();
            if token.is_empty() {
                return Err(Failure::new(format!("{} is empty", flags.token_file)));
            }
        }
        if token.is_empty() {
            return Err(Failure::new(
                "no GitHub token (-token-file or $GITHUB_TOKEN)",
            ));
        }
        let (runtime, net) = connect()?;
        Ok(GitHub {
            runtime: Rc::new(runtime),
            net,
            api: account.api,
            repository: flags.repository.clone(),
            token,
        })
    }

    pub fn repository(&self) -> &str {
        &self.repository
    }

    fn url(&self, path: &str) -> String {
        format!("{}/repos/{}{path}", self.api, self.repository)
    }

    fn request(&self, method: Method, url: &str, accept: &str) -> Result<Request> {
        let request = Request::new(method, url, Caller::System, Purpose::Project)?
            .header("Accept", accept)?
            .header("User-Agent", AGENT)?
            .header("Authorization", format!("Bearer {}", self.token))?;
        Ok(request.timeout(PATIENCE))
    }

    /// Asks the API for something, with a body of some type or without one.
    fn call(&self, method: Method, url: &str, body: Option<(&str, Vec<u8>)>) -> Result<Vec<u8>> {
        let what = format!("{method} {url}");
        let mut request = self
            .request(method, url, "application/vnd.github+json")?
            .header("X-GitHub-Api-Version", "2022-11-28")?
            .limit(ANSWER);
        if let Some((kind, body)) = body {
            request = request.body(kind, body)?;
        }
        let failed = |error: dcd_net::Error| Failure::new(format!("{what}: {}", error.kind()));
        let (status, text) = self.runtime.block_on(async {
            let answer = send(&self.net, request).await.map_err(failed)?;
            let status = answer.status;
            let text = answer.beginning().await.map_err(failed)?;
            Ok::<_, Failure>((status, text))
        })?;
        if !status.is_success() {
            let refusal: Refusal = serde_json::from_slice(&text).unwrap_or_default();
            let message = match &*refusal.message {
                "" => String::from_utf8_lossy(&text).trim().to_owned(),
                message => message.to_owned(),
            };
            let status = status.as_u16();
            return Err(Failure::new(format!("{what}: HTTP {status}: {message}")));
        }
        Ok(text)
    }

    fn call_with(&self, method: Method, url: &str, body: &Value) -> Result<Vec<u8>> {
        let body = json::string(body)?.into_bytes();
        self.call(method, url, Some(("application/json", body)))
    }

    /// Every release, and the drafts too, which the token may see.
    pub fn releases(&self) -> Result<Vec<Entry>> {
        let mut all = Vec::new();
        for page in 1..=PAGES {
            let url = self.url(&format!("/releases?per_page={PAGE}&page={page}"));
            let answer = self.call(Method::GET, &url, None)?;
            let some: Vec<Entry> = serde_json::from_slice(&answer)?;
            let last = some.len() < PAGE;
            all.extend(some);
            if last {
                break;
            }
        }
        Ok(all)
    }

    pub fn release_of(&self, tag: &str) -> Result<Option<Entry>> {
        let mut releases = self.releases()?.into_iter();
        Ok(releases.find(|entry| entry.release.tag_name == tag))
    }

    /// Makes a release that nobody else sees. The tag is made at the commit when
    /// it is published, unless there is one by then.
    pub fn create_draft(
        &self,
        tag: &str,
        commit: &str,
        name: &str,
        notes: &str,
        prerelease: bool,
    ) -> Result<Entry> {
        let body = json!({
            "tag_name": tag,
            "target_commitish": commit,
            "name": name,
            "body": notes,
            "draft": true,
            "prerelease": prerelease,
        });
        let answer = self.call_with(Method::POST, &self.url("/releases"), &body)?;
        Ok(serde_json::from_slice(&answer)?)
    }

    pub fn delete(&self, asset: &Asset) -> Result<()> {
        let url = self.url(&format!("/releases/assets/{}", asset.id));
        self.call(Method::DELETE, &url, None).map(drop)
    }

    pub fn upload(&self, to: &Entry, name: &str, content: Vec<u8>) -> Result<()> {
        // It is a template: https://…/assets{?name,label}
        let url = to.upload_url.as_deref().unwrap_or_default();
        let url = match url.split('{').next().unwrap_or_default() {
            "" => return Err(Failure::new("GitHub did not say where to upload files")),
            url => format!("{url}?name={}", escape(name, Part::Query)),
        };
        let body = ("application/octet-stream", content);
        self.call(Method::POST, &url, Some(body)).map(drop)
    }

    pub fn publish(&self, draft: &Entry, notes: &str, prerelease: bool) -> Result<()> {
        let body = json!({
            "draft": false,
            "body": notes,
            "prerelease": prerelease,
            "make_latest": (!prerelease).to_string(),
        });
        let url = self.url(&format!("/releases/{}", draft.id));
        self.call_with(Method::PATCH, &url, &body).map(drop)
    }

    /// Opens a file of a release, of a draft too: its address for the browser
    /// is of no use before it is published.
    pub fn open(&self, asset: &Asset) -> io::Result<Box<dyn Read>> {
        let failed = |why: String| io::Error::other(format!("download {}: {why}", asset.name));
        let request = self.request(Method::GET, &asset.url, "application/octet-stream");
        let request = request.map_err(|error| failed(error.to_string()))?;
        // How large it may be is for the reader to say
        let answer = send(&self.net, request.limit(u64::MAX));
        let answer = self.runtime.block_on(answer);
        let answer = answer.map_err(|error| failed(error.to_string()))?;
        if !answer.status.is_success() {
            return Err(failed(format!("HTTP {}", answer.status.as_u16())));
        }
        Ok(Box::new(Body {
            runtime: self.runtime.clone(),
            answer,
            piece: io::Cursor::default(),
        }))
    }
}

/// What a server sends, for a reader that waits for it.
struct Body {
    answer: Response,
    piece: io::Cursor<Vec<u8>>,
    // After the answer, whose connection belongs to it
    runtime: Rc<Runtime>,
}

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let read = self.piece.read(buffer)?;
            if read > 0 || buffer.is_empty() {
                return Ok(read);
            }
            let next = self.runtime.block_on(self.answer.chunk());
            match next.map_err(io::Error::other)? {
                Some(piece) => self.piece = io::Cursor::new(piece.into()),
                None => return Ok(0),
            }
        }
    }
}
