//! Rapidgator: a login that gives a token for an hour. Its API takes both in
//! the address, and nothing else is documented.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use dcd_compat::json::Any;
use dcd_compat::url::Query;
use dcd_store::AccountRow;
use ring::digest::{SHA256, digest};

use super::{Found, other, plan, says};
use crate::Info;
use crate::ask::Ask;
use crate::error::Failure;
use crate::link::file_name;
use crate::value::Value;

const HOUR: i64 = 60 * 60;

/// The tokens of the accounts, by their ids. Kept in memory only.
#[derive(Default)]
pub(crate) struct Sessions(Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<Session>>>>>);

pub(crate) struct Session {
    token: String,
    /// When it was given.
    at: i64,
    /// Of the name and the password it was given for.
    login: Vec<u8>,
}

impl Sessions {
    fn of(&self, account: &str) -> Arc<tokio::sync::Mutex<Option<Session>>> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.entry(account.to_owned()).or_default().clone()
    }

    pub fn forget(&self, account: &str) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.remove(account);
    }
}

struct Answer {
    status: i64,
    details: String,
    all: Any,
}

impl Answer {
    fn response(&self) -> Value<'_> {
        Value::from(&self.all).get("response")
    }

    fn failure(&self) -> Failure {
        failure(self.status, &self.details)
    }
}

async fn ask_for(
    ask: &Ask<'_>,
    endpoint: &str,
    question: [(&str, &str); 2],
) -> Result<Answer, Failure> {
    let mut query = Query::default();
    for (name, value) in question {
        query.add(name, value);
    }
    let url = format!("{}{endpoint}?{}", ask.bases.rapidgator, query.encode());
    let (status, all) = ask.object(ask.get(&url)?).await?;
    let answer = Value::from(&all);
    Ok(Answer {
        status: match answer.get("status").whole() {
            0 => status.into(),
            status => status,
        },
        details: answer.get("details").text(),
        all,
    })
}

pub(crate) fn failure(status: i64, message: &str) -> Failure {
    let says = |words: &[&str]| says(message, words);
    if status == 401 || says(&["invalid login", "wrong", "password"]) {
        Failure::BadLogin
    } else if status == 404 || says(&["not found", "deleted"]) {
        Failure::Missing
    } else if says(&["traffic", "bandwidth", "limit"]) {
        Failure::NoTraffic
    } else if says(&["premium", "expired"]) {
        Failure::Expired
    } else {
        other("Rapidgator", message, || format!("Error {status}"))
    }
}

/// What the answer to a login says about the account.
pub(crate) struct User {
    pub premium: bool,
    pub expires_at: i64,
    /// -1 when it is not known.
    pub traffic_left: i64,
}

impl User {
    pub fn read(user: Value<'_>) -> User {
        let left = user.get("traffic").get("left");
        User {
            premium: user.get("is_premium").is_true(),
            expires_at: user.get("premium_end_time").time(),
            traffic_left: if left.is_there() { left.whole() } else { -1 },
        }
    }

    pub fn info(&self) -> Info {
        let plan = plan(self.premium);
        crate::info(plan, self.premium, self.expires_at, self.traffic_left)
    }
}

/// A token, and the user when it is a new one. The one that is known is taken
/// unless `refused` says otherwise. Two tasks do not log in at the same time:
/// the later login would end the token of the first.
async fn log_in(
    ask: &Ask<'_>,
    sessions: &Sessions,
    account: &AccountRow,
    password: &str,
    refused: impl Fn(&str) -> bool,
) -> Result<(String, Option<User>), Failure> {
    let login = format!("{}\0{password}", account.username);
    let login = digest(&SHA256, login.as_bytes()).as_ref().to_vec();
    let session = sessions.of(&account.id);
    let mut session = session.lock().await;
    if let Some(known) = &*session
        && known.login == login
        && (0..HOUR).contains(&(ask.now - known.at))
        && !refused(&known.token)
    {
        return Ok((known.token.clone(), None));
    }
    let question = [("login", account.username.as_str()), ("password", password)];
    let answer = ask_for(ask, "/user/login", question).await?;
    let token = answer.response().get("token").text();
    if answer.status != 200 || token.is_empty() {
        return Err(answer.failure());
    }
    *session = Some(Session {
        token: token.clone(),
        at: ask.now,
        login,
    });
    let user = User::read(answer.response().get("user"));
    Ok((token, Some(user)))
}

/// The id in `…/file/<id>/<name>.html`.
fn file_id(link: &str) -> Option<&str> {
    let ids = link.split("/file/").skip(1).map(|rest| {
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric());
        &rest[..end.unwrap_or(rest.len())]
    });
    ids.into_iter().find(|id| !id.is_empty())
}

pub(crate) async fn resolve(
    ask: &Ask<'_>,
    sessions: &Sessions,
    account: &AccountRow,
    password: &str,
    link: &str,
) -> Result<Found, Failure> {
    let id = file_id(link).ok_or(Failure::Missing)?;
    let mut refused: Option<String> = None;
    loop {
        let again = refused.is_some();
        let old = |token: &str| refused.as_deref() == Some(token);
        let (token, user) = log_in(ask, sessions, account, password, old).await?;
        match user {
            Some(user) if !user.premium => return Err(Failure::Expired),
            Some(user) if user.traffic_left == 0 => return Err(Failure::NoTraffic),
            _ => {}
        }
        let question = [("file_id", id), ("token", token.as_str())];
        let answer = ask_for(ask, "/file/download", question).await?;
        if answer.status == 401 && !again {
            refused = Some(token);
            continue;
        }
        let url = answer.response().get("download_url").text();
        if answer.status != 200 || url.is_empty() {
            return Err(answer.failure().without(&[&token]));
        }
        let mut found = Found {
            url,
            name: file_name(link),
            expires_at: ask.now + 2 * HOUR,
            ..Found::default()
        };
        // The download does without these
        if let Ok(answer) = ask_for(ask, "/file/info", question).await
            && answer.status == 200
        {
            let file = answer.response().get("file");
            let name = file.get("name").text();
            if !name.is_empty() {
                found.name = name;
            }
            found.size = file.get("size").whole().max(0);
        }
        return Ok(found);
    }
}

pub(crate) async fn verify(
    ask: &Ask<'_>,
    sessions: &Sessions,
    account: &AccountRow,
    password: &str,
) -> Result<Info, Failure> {
    let (_, user) = log_in(ask, sessions, account, password, |_| true).await?;
    let user = user.ok_or(Failure::BadLogin)?;
    let mut info = user.info();
    if !user.premium {
        let text = "This Rapidgator account is not Premium and cannot download";
        info.insert("error".into(), text.into());
    }
    Ok(info)
}
