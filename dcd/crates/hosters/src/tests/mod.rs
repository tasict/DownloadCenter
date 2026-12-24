#![allow(clippy::unwrap_used)]

mod accounts;
mod drive;
mod noise;
mod proxies;
#[path = "../../../trackers/src/tests/server.rs"]
mod server;
mod services;
mod vectors;
#[path = "../../../compat/tests/vectors/mod.rs"]
mod vectors_file;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use dcd_compat::url::Query;
use dcd_net::Net;
use dcd_store::{AccountRow, Batch, Store};
use serde_json::{Value, json};

use crate::ask::Bases;
use crate::*;
use server::{Answer, Asked, Server, net};

const NOW: i64 = 1_800_000_000;
const DAY: i64 = 24 * 60 * 60;
/// What every service is given as password, key or token, and the escaped form
/// of it. Nothing that is shown may have it in it.
const SECRET: &str = "S3cret &Pass+w0rd";

/// The services as they answer, and an account of each of them.
struct World {
    hosters: Hosters,
    store: Store,
    server: Arc<Server>,
    clock: Arc<AtomicI64>,
    warnings: Arc<Mutex<Vec<Warning>>>,
    folder: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        self.store.close();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn json_answer(status: u16, body: Value) -> Answer {
    let headers = [("Content-Type", "application/json")];
    Answer::new(status, &headers, body.to_string())
}

/// The parameters in the address, and in the body when it is a form.
fn parameter(asked: &Asked, name: &str) -> String {
    let query = asked.target.split_once('?').map_or("", |(_, query)| query);
    let given = Query::parse(query);
    let form = Query::parse(&asked.body);
    let value = given.get(name).or(form.get(name)).unwrap_or_default();
    String::from_utf8(value.to_vec()).unwrap()
}

impl World {
    async fn new(answer: impl Fn(&Asked) -> Answer + Send + Sync + 'static) -> World {
        let server = Arc::new(Server::start(answer).await);
        World::at(server, net(&[]))
    }

    fn at(server: Arc<Server>, net: Net) -> World {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("dcd-hosters-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir_all(&folder).unwrap();
        let store = Store::open(&folder.join("dc.db")).unwrap();
        let clock = Arc::new(AtomicI64::new(NOW));
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let bases = Bases {
            one_fichier: server.url("/1f"),
            rapidgator: server.url("/rg"),
            real_debrid: server.url("/rd"),
            all_debrid: server.url("/ad"),
            drive: server.url("/download"),
        };
        let (heard, time) = (warnings.clone(), clock.clone());
        let setup = Setup {
            net,
            store: store.clone(),
            announce: Box::new(move |warning| heard.lock().unwrap().push(warning)),
        };
        let clock_of = Box::new(move || time.load(Ordering::Relaxed));
        World {
            hosters: Hosters::with(setup, bases, clock_of),
            store,
            server,
            clock,
            warnings,
            folder,
        }
    }

    fn later(&self, seconds: i64) {
        self.clock.fetch_add(seconds, Ordering::Relaxed);
    }

    async fn service_of(&self, link: &str) -> Result<Option<Service>, Failure> {
        let services = self.hosters.services_of(&[link.to_owned()]).await?;
        Ok(services[0])
    }

    /// Stores an account as if it had been there before.
    async fn put(&self, id: &str, owner: &str, kind: &str, username: &str, secret: &str) {
        let row = AccountRow {
            id: id.into(),
            owner: owner.into(),
            kind: kind.into(),
            host: String::new(),
            username: username.into(),
            enabled: true,
            info: "{}".into(),
            created_at: NOW,
        };
        self.put_row(row, secret).await;
    }

    async fn put_row(&self, row: AccountRow, secret: &str) {
        let mut batch = Batch::new();
        batch.set_secret(format!("account:{}", row.id), secret);
        batch.put_account(row);
        self.store.write(batch).await.unwrap();
    }

    async fn change(&self, id: &str, change: impl FnOnce(&mut AccountRow)) {
        let key = id.to_owned();
        let row = self.store.read(move |db| db.account(&key)).await.unwrap();
        let mut row = row.unwrap();
        change(&mut row);
        let mut batch = Batch::new();
        batch.put_account(row);
        self.store.write(batch).await.unwrap();
    }

    async fn info(&self, owner: &str, id: &str) -> Info {
        let accounts = self.hosters.accounts(owner).await.unwrap();
        let account = accounts.into_iter().find(|a| a.id == id);
        account.unwrap().info
    }

    async fn resolve(&self, owner: &str, url: &str) -> Result<Found, Failure> {
        self.resolve_with(owner, "", url).await
    }

    async fn resolve_with(&self, owner: &str, account: &str, url: &str) -> Result<Found, Failure> {
        let link = Link {
            account: Some(account),
            ..link(owner, url)
        };
        Ok(self.hosters.resolve(&link).await?.unwrap())
    }

    /// The warnings about the accounts of an owner.
    fn reasons(&self, owner: &str) -> Vec<&'static str> {
        let warnings = self.warnings.lock().unwrap();
        let of = warnings.iter().filter(|w| w.owner == owner);
        of.map(|w| w.reason).collect()
    }
}

fn link<'a>(owner: &'a str, url: &'a str) -> Link<'a> {
    Link {
        url,
        owner,
        admin: true,
        proxy: "",
        account: Some(""),
    }
}

/// The answers of the four services, with the fields their documentation names.
/// `SECRET` is the right key everywhere.
fn services(asked: &Asked) -> Answer {
    let bearer = asked.header("authorization").unwrap_or_default();
    let key = bearer.strip_prefix("Bearer ").unwrap_or_default();
    let body: Value = serde_json::from_str(&asked.body).unwrap_or_default();
    let time = |seconds: i64| {
        // The written times are of 2027, the year of NOW
        assert_eq!(seconds, NOW + 3 * DAY);
        "2027-01-18 08:00:00"
    };
    match asked.path() {
        path if path.starts_with("/1f/") && key == "ended" => json_answer(
            403,
            json!({"status": "KO", "message": "Must be a premium or access user"}),
        ),
        path if path.starts_with("/1f/") && key != SECRET => json_answer(
            401,
            json!({"status": "KO", "message": "Not authenticated #247"}),
        ),
        "/1f/download/get_token.cgi" if body["url"].as_str().unwrap().contains("gone") => {
            json_answer(
                404,
                json!({"status": "KO", "message": "Resource not found #606"}),
            )
        }
        "/1f/download/get_token.cgi" => json_answer(
            200,
            json!({"status": "OK", "url": "https://a-1.1fichier.com/c123456"}),
        ),
        "/1f/file/info.cgi" => {
            json_answer(200, json!({"filename": "movie.mkv", "size": 1_234_567}))
        }
        "/1f/user/info.cgi" => json_answer(
            200,
            json!({"email": "x@example.com", "offer": "premium", "premium_expire": time(NOW + 3 * DAY)}),
        ),
        path if path.starts_with("/rg/") => rapidgator(asked),
        "/rd/hosts/domains" => json_answer(
            200,
            json!(["uptobox.com", "www.katfile.com", "1fichier.com"]),
        ),
        path if path.starts_with("/rd/") && key != SECRET => {
            json_answer(401, json!({"error": "bad_token", "error_code": 8}))
        }
        "/rd/unrestrict/link" if parameter(asked, "link").contains("gone") => {
            json_answer(503, json!({"error": "unavailable_file", "error_code": 24}))
        }
        "/rd/unrestrict/link" => json_answer(
            200,
            json!({"filename": "rd.zip", "filesize": 999, "download": "https://xyz.download.real-debrid.com/d/rd.zip"}),
        ),
        "/rd/user" => json_answer(
            200,
            json!({"username": "u", "type": "premium", "expiration": "2027-04-25T08:00:00.000Z"}),
        ),
        "/ad/hosts/domains" => json_answer(
            200,
            json!({"status": "success", "data": {"hosts": ["turbobit.net", "nitroflare.com"], "redirectors": ["ouo.io"]}}),
        ),
        path if path.starts_with("/ad/") && key != SECRET => json_answer(
            200,
            json!({"status": "error", "error": {"code": "AUTH_BAD_APIKEY", "message": "The auth apikey is invalid"}}),
        ),
        "/ad/link/unlock" if parameter(asked, "link").contains("nosupport") => json_answer(
            200,
            json!({"status": "error", "error": {"code": "LINK_HOST_NOT_SUPPORTED", "message": "This host is not supported"}}),
        ),
        "/ad/link/unlock" if parameter(asked, "link").contains("delayed") => {
            json_answer(200, json!({"status": "success", "data": {"delayed": 5}}))
        }
        "/ad/link/unlock" if parameter(asked, "link").contains("nothing") => {
            json_answer(200, json!({"status": "success", "data": {}}))
        }
        "/ad/link/unlock" => json_answer(
            200,
            json!({"status": "success", "data": {"link": "https://ad.example/dl/file.bin", "filename": "file.bin", "filesize": 77}}),
        ),
        "/ad/user" => json_answer(
            200,
            json!({"status": "success", "data": {"user": {"username": "u", "isPremium": true, "premiumUntil": NOW + 3 * DAY}}}),
        ),
        _ => Answer::new(404, &[], "not here"),
    }
}

/// Its tokens are `tok <password> <name>`, and the first one for `stale` has
/// ended.
fn rapidgator(asked: &Asked) -> Answer {
    static LOGINS: AtomicU32 = AtomicU32::new(0);
    let answer = |status: u16, details: Value, response: Value| {
        json_answer(
            200,
            json!({"response": response, "status": status, "details": details}),
        )
    };
    let parameter = |name| parameter(asked, name);
    let file = parameter("file_id");
    match asked.path() {
        "/rg/user/login" if parameter("password") != SECRET => {
            answer(401, json!("Error: Invalid login or password"), Value::Null)
        }
        "/rg/user/login" => {
            let name = parameter("login");
            let left = if name == "empty" { 0 } else { 500 };
            let user = json!({
                "email": name, "is_premium": name != "free", "premium_end_time": NOW + 60 * DAY,
                "traffic": {"total": 1000, "left": left},
            });
            let count = LOGINS.fetch_add(1, Ordering::Relaxed);
            let token = format!("tok {name} {count}");
            answer(200, Value::Null, json!({"token": token, "user": user}))
        }
        "/rg/file/download" if file == "missing" => {
            answer(404, json!("File not found"), Value::Null)
        }
        "/rg/file/download" => answer(
            200,
            Value::Null,
            json!({"download_url": format!("https://pr.rapidgator.net/d/{file}")}),
        ),
        "/rg/file/info" => answer(
            200,
            Value::Null,
            json!({"file": {"name": "archive.rar", "size": "2048"}}),
        ),
        _ => Answer::new(404, &[], ""),
    }
}
