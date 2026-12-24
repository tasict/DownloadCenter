//! From a request to its answer: which route it is for, whether the caller may
//! use it, and what is written down about it.

use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use dcd_auth::{Auth, Principal};
use dcd_compat::text::lossy;
use dcd_compat::url::{Part, Query, unescape};
use dcd_i18n::Language;
use dcd_qts::Qts;
use http::header::{
    ALLOW, AUTHORIZATION, CONNECTION, CONTENT_TYPE, EXPECT, HOST, HeaderValue, TRANSFER_ENCODING,
    USER_AGENT,
};
use http::request::Parts;
use http::{Method, Request, Version};
use hyper::body::Incoming;
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use crate::accounts;
use crate::answer::{Answer, Error};
use crate::body::{Places, Reader};
use crate::call::{Call, Counter, Shared};
use crate::endpoint::{Attached, Caught, Endpoint, Handler};
use crate::hooks::{Daemon, Engine};
use crate::mux::{Found, Mux, Params};
use crate::route::{Level, Route, Rule};
use crate::{BASE, routes, usage, web, widget};

/// What the server is made of.
pub struct Setup {
    pub auth: Auth,
    pub qts: Qts,
    pub daemon: Arc<dyn Daemon>,
    pub version: &'static str,
    /// The folder with the page.
    pub web: PathBuf,
    /// A folder nobody else can look into, for uploads while they are needed.
    pub uploads: PathBuf,
    /// Counts for the usage statistics.
    pub count: Option<Counter>,
}

/// The REST API and the page. The parts of the daemon put their handlers on
/// the routes before it is started with [`crate::run`].
pub struct Api {
    pub(crate) auth: Auth,
    pub(crate) qts: Qts,
    pub(crate) daemon: Arc<dyn Daemon>,
    pub(crate) version: &'static str,
    web: PathBuf,
    shared: Arc<Shared>,
    mux: Mux<Target>,
    entries: Vec<Entry>,
    pub(crate) told: BTreeMap<&'static str, Tell>,
}

enum Target {
    /// By its place in the table.
    Route(usize),
    Health,
    /// The path of the package without its slash.
    Home,
    /// What versions up to 1.4.5 answered here is gone. Its callers are to
    /// see that, not the page.
    Gone,
    Page,
}

/// A route of the table.
struct Entry {
    rule: Rule,
    /// In the usage statistics.
    name: String,
    endpoint: Option<Box<dyn Endpoint>>,
}

type About = dyn Fn(&Principal, Language) -> Value + Send + Sync;

/// Something `GET /me` says for others.
pub(crate) struct Tell {
    pub admins_only: bool,
    pub tell: Box<About>,
}

impl Api {
    pub fn new(setup: Setup) -> Arc<Api> {
        Api::with(setup, |_| {})
    }

    /// With the handlers and values that `attach` puts on it.
    pub fn with(setup: Setup, attach: impl FnOnce(&mut Api)) -> Arc<Api> {
        let mut mux = Mux::new();
        mux.add("GET", BASE, "/healthz", Target::Health);
        mux.add("GET", BASE, "", Target::Home);
        mux.add("GET", BASE, "/", Target::Page);
        mux.add("GET", BASE, "/downloadstation", Target::Gone);
        mux.add("GET", BASE, "/downloadstation/", Target::Gone);
        mux.add("POST", BASE, "/downloadstation/", Target::Gone);
        let api = format!("{BASE}/api/v1");
        let mut entries = Vec::new();
        for (place, rule) in routes::ALL.iter().enumerate() {
            mux.add(rule.method, &api, rule.path, Target::Route(place));
            entries.push(Entry {
                rule: *rule,
                name: usage::of_route(rule.method, rule.path),
                endpoint: None,
            });
        }
        let mut api = Api {
            auth: setup.auth,
            qts: setup.qts,
            daemon: setup.daemon,
            version: setup.version,
            web: setup.web,
            shared: Arc::new(Shared {
                places: Places::new(),
                uploads: setup.uploads,
                count: setup.count,
            }),
            mux,
            entries,
            told: BTreeMap::new(),
        };
        attach(&mut api);
        accounts::serve(&mut api);
        widget::serve(&mut api);
        Arc::new(api)
    }

    /// Puts a handler on a route of [`crate::routes`]: an `async fn` that takes
    /// the state, the caller as the route has it, and the [`Call`].
    ///
    /// # Panics
    ///
    /// When there is one already.
    pub fn serve<S, L, H>(&mut self, route: Route<L>, state: &Arc<S>, handler: H)
    where
        S: Send + Sync + 'static,
        L: Level,
        H: for<'a> Handler<'a, S, L>,
    {
        let rule = route.rule;
        let endpoint = Box::new(Attached {
            state: state.clone(),
            handler,
            level: PhantomData,
        });
        for entry in &mut self.entries {
            if entry.rule == rule {
                let before = entry.endpoint.replace(endpoint);
                assert!(before.is_none(), "{} {} twice", rule.method, rule.path);
                return;
            }
        }
    }

    /// Adds a value to `GET /me`.
    pub fn tell(
        &mut self,
        key: &'static str,
        tell: impl Fn(&Principal, Language) -> Value + Send + Sync + 'static,
    ) {
        let tell = Box::new(tell);
        self.told.insert(
            key,
            Tell {
                admins_only: false,
                tell,
            },
        );
    }

    /// Adds a value to `GET /me` that only administrators get.
    pub fn tell_admins(
        &mut self,
        key: &'static str,
        tell: impl Fn(&Principal, Language) -> Value + Send + Sync + 'static,
    ) {
        let tell = Box::new(tell);
        self.told.insert(
            key,
            Tell {
                admins_only: true,
                tell,
            },
        );
    }

    /// The answer, and whether the connection can take another request.
    pub(crate) async fn respond(
        self: Arc<Api>,
        request: Request<Incoming>,
        peer: SocketAddr,
    ) -> (Answer, bool) {
        let (parts, body) = request.into_parts();
        if let Err(refused) = check_request(&parts) {
            return (refused, false);
        }
        let path = parts.uri.path();
        let body = Reader::new(body);
        let (answer, body) = match self.mux.find(parts.method.as_str(), path) {
            Found::Target(Target::Route(place), params) => {
                let entry = &self.entries[*place];
                self.of_a_route(entry, params, &parts, body, peer).await
            }
            other => (self.of_no_route(other, &parts).await, body),
        };
        // Whoever waits to be asked for the rest is not asked any more, and
        // whoever leaves after this does not have to send it
        let waits = body.received() == 0 && parts.headers.contains_key(EXPECT);
        let goes_on = if waits || leaves(&parts) {
            body.is_over()
        } else {
            body.finish().await
        };
        (answer, goes_on)
    }

    async fn of_no_route(self: &Arc<Api>, found: Found<'_, Target>, parts: &Parts) -> Answer {
        match found {
            Found::Target(Target::Health, _) => self.health().await,
            Found::Target(Target::Home, _) => {
                web::redirect(&parts.method, 301, &format!("{BASE}/"))
            }
            Found::Target(Target::Page, _) => self.page(parts).await,
            Found::Target(..) | Found::Nothing => web::not_found(),
            Found::Moved(mut to) => {
                if let Some(query) = parts.uri.query().filter(|query| !query.is_empty()) {
                    to = format!("{to}?{query}");
                }
                web::redirect(&parts.method, 307, &to)
            }
            Found::Methods(methods) => {
                Answer::text(405, "Method Not Allowed").with_header(ALLOW, &methods)
            }
        }
    }

    async fn page(self: &Arc<Api>, parts: &Parts) -> Answer {
        let api = self.clone();
        let (uri, headers) = (parts.uri.clone(), parts.headers.clone());
        spawn_blocking(move || {
            web::answer(
                &api.web,
                uri.path(),
                uri.query().unwrap_or_default(),
                &headers,
            )
        })
        .await
        .unwrap_or_else(|_| Error::internal().answer(Language::ENGLISH))
    }

    async fn health(&self) -> Answer {
        let daemon = self.daemon.clone();
        let engines = spawn_blocking(move || engine_states(&daemon.engines()));
        let time = self.qts.clock().unix();
        let is_alive = self.daemon.is_alive();
        // Whoever watches over the daemon starts it again
        let status = if is_alive { 200 } else { 503 };
        Answer::json(&json!({
            "ok": is_alive,
            "version": self.version,
            "engines": engines.await.unwrap_or_default(),
            "time": time,
        }))
        .with_status(status)
        .bare()
    }

    async fn of_a_route(
        &self,
        entry: &Entry,
        params: Params,
        parts: &Parts,
        body: Reader,
        peer: SocketAddr,
    ) -> (Answer, Reader) {
        let path = parts.uri.path();
        let path = unescape(path, Part::Path).unwrap_or_else(|_| path.into());
        let language = parts.headers.get("x-dc-lang");
        let mut call = Call {
            method: parts.method.clone(),
            path: lossy(&path).into_owned(),
            headers: parts.headers.clone(),
            params,
            query: Query::parse(parts.uri.query().unwrap_or_default()),
            peer,
            address: self.auth.client(&parts.headers, peer),
            language: language.map_or(Language::ENGLISH, |code| {
                Language::of_request(&lossy(code.as_bytes()))
            }),
            account: String::new(),
            body,
            shared: self.shared.clone(),
        };
        let answer = match self.allowed(entry, &mut call).await {
            Ok(answer) => answer,
            Err(refused) => refused.answer(call.language),
        };
        (answer.of_the_api(), call.body)
    }

    /// The checks, in the order their errors have always come in: nothing says
    /// that a token is wrong before it is known that it was not in the query.
    async fn allowed(&self, entry: &Entry, call: &mut Call) -> Result<Answer, Error> {
        if entry.rule.public {
            return self.handled(entry, None, call).await;
        }
        let in_query = ["sid", "token", "access_token"];
        if in_query.iter().any(|name| call.query.get(name).is_some()) {
            return Err(Error::new(
                400,
                "credentials_in_query",
                "Session ids and tokens are not accepted in the query string",
            ));
        }
        let caller = match self.auth.authenticate(&call.headers, call.peer).await {
            Ok(caller) => caller,
            Err(denied) => {
                if let Some(address) = denied.report {
                    let data = json!({ "ip": address, "reason": denied.refusal.code() });
                    self.daemon.emit("security.token_rejected", "", data);
                }
                let refused = Error::from(denied.refusal);
                if !call.header(&AUTHORIZATION).is_empty() {
                    count_error(call, refused.status());
                }
                return Err(refused);
            }
        };
        call.account = caller.user().to_owned();
        let Some(token) = caller.token() else {
            check_session(entry, &caller, call)?;
            return self.handled(entry, Some(&caller), call).await;
        };
        call.count(&entry.name);
        let client = usage::of_client(&call.header(&USER_AGENT));
        call.count(&format!("api_client_{client}"));
        let answer = match check_token(entry, &caller) {
            Ok(()) => self.handled(entry, Some(&caller), call).await,
            Err(refused) => Err(refused),
        };
        let answer = answer.unwrap_or_else(|refused| refused.answer(call.language));
        self.auth.audit(
            &token.id,
            caller.user(),
            &call.address,
            call.method.as_str(),
            &call.path,
            answer.status(),
        );
        count_error(call, answer.status());
        Ok(answer)
    }

    async fn handled(
        &self,
        entry: &Entry,
        caller: Option<&Principal>,
        call: &mut Call,
    ) -> Result<Answer, Error> {
        let Some(endpoint) = &entry.endpoint else {
            return Err(Error::new(
                503,
                "not_built_yet",
                "This part of Download Center is not there yet",
            ));
        };
        // The checks were for this; it is asked again where the proof is made
        let answer = endpoint.answer(caller, call).ok_or_else(Error::internal)?;
        Caught(answer).await.unwrap_or_else(|| {
            let Rule { method, path, .. } = entry.rule;
            dcd_logs::log!("api: {method} {path} ended in a panic");
            Err(Error::internal())
        })
    }
}

/// What is refused whatever it asks for. The NAS's web server sends none of
/// these.
fn check_request(parts: &Parts) -> Result<(), Answer> {
    let refuse = |status, text: &str| {
        let answer = Answer::bytes(text.to_owned()).with_status(status);
        Err(answer
            .with_header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .bare())
    };
    let coded = parts.headers.get(TRANSFER_ENCODING);
    if coded.is_some_and(|coded| !coded.as_bytes().eq_ignore_ascii_case(b"chunked")) {
        return refuse(501, "Unsupported transfer encoding");
    }
    let mut hosts = parts.headers.get_all(HOST).iter();
    let host = match (hosts.next(), hosts.next()) {
        (Some(host), None) => host.as_bytes(),
        (None, _) if parts.version == Version::HTTP_10 => b"",
        (None, _) => return refuse(400, "400 Bad Request: missing required Host header"),
        (Some(_), Some(_)) => return refuse(400, "400 Bad Request"),
    };
    if !host
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || b"!$%&()*+,-.:;=[]'_~".contains(c))
    {
        return refuse(400, "400 Bad Request: malformed Host header");
    }
    let path = parts.uri.path();
    if !path.starts_with('/') || unescape(path, Part::Path).is_err() {
        return refuse(400, "400 Bad Request");
    }
    let expected = parts.headers.get(EXPECT).map(HeaderValue::as_bytes);
    match expected {
        None => Ok(()),
        Some(expected) if expected.eq_ignore_ascii_case(b"100-continue") => Ok(()),
        Some(_) => Err(Answer::bytes("").with_status(417).bare()),
    }
}

/// Whether the caller closes the connection after this answer.
fn leaves(parts: &Parts) -> bool {
    let says = |what: &str| {
        let values = parts.headers.get_all(CONNECTION).iter();
        let mut words = values.filter_map(|value| value.to_str().ok());
        words.any(|value| {
            value
                .split(',')
                .any(|word| word.trim().eq_ignore_ascii_case(what))
        })
    };
    says("close") || (parts.version == Version::HTTP_10 && !says("keep-alive"))
}

/// `{"builtin":"up"}`
pub(crate) fn engine_states(engines: &[Engine]) -> Value {
    let state = |up| if up { "up" } else { "down" };
    let states = engines
        .iter()
        .map(|engine| (engine.name.to_owned(), state(engine.up).into()));
    Value::Object(states.collect())
}

fn check_token(entry: &Entry, caller: &Principal) -> Result<(), Error> {
    if entry.rule.session {
        return Err(Error::new(
            403,
            "session_required",
            "This endpoint is available to the web UI only",
        ));
    }
    if let Some(scope) = entry.rule.scope.filter(|scope| !caller.can(*scope)) {
        let message = format!("The token lacks the scope {scope}");
        return Err(Error::new(403, "insufficient_scope", message));
    }
    if entry.rule.contents && !caller.may_read_files() {
        let message = "The token may not read the contents of files";
        return Err(Error::new(403, "insufficient_scope", message));
    }
    check_admin(entry, caller)
}

/// A browser sends the cookie with whatever a page of somebody else asks for,
/// but not this header.
fn check_session(entry: &Entry, caller: &Principal, call: &Call) -> Result<(), Error> {
    let reads = matches!(call.method, Method::GET | Method::HEAD);
    let own = call.headers.get("x-requested-with");
    if !reads && own.is_none_or(|value| value != "XMLHttpRequest") {
        let message = "Missing X-Requested-With header";
        return Err(Error::new(403, "csrf", message));
    }
    check_admin(entry, caller)
}

fn check_admin(entry: &Entry, caller: &Principal) -> Result<(), Error> {
    if entry.rule.admin && !caller.is_admin() {
        return Err(Error::new(403, "admin_only", "Administrators only"));
    }
    Ok(())
}

fn count_error(call: &Call, status: u16) {
    if (400..600).contains(&status) {
        call.count(&format!("api_status_{status}"));
    }
}
