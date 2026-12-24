use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use dcd_compat::encoding::hex;
use dcd_compat::json;
use dcd_store::{Batch, TokenRow};
use serde::Serialize;

use crate::address::{Origin, valid_entry};
use crate::random::{NoRandom, random_id, secret};
use crate::recent::{Counters, Recent};
use crate::scope::Scope;
use crate::{
    Address, AdminInPerson, Auth, Denied, Kind, Principal, Refusal, Session, lock, same_secret,
    sha256,
};

/// Wrong tokens one client may send in ten minutes.
const FAILURES: i64 = 20;
/// Requests a minute for a token that does not say.
const RATE: i64 = 120;

/// What an account can have at most. Tokens that are larger already stay.
const TOKENS: usize = 50;
const NAME: usize = 100;
const ENTRIES: usize = 32;
/// Bytes of an entry; a folder can be as long as a path.
const ENTRY: usize = 4096;
const MOST_RATE: i64 = 600;

/// In front of the hash of a token that may not have the contents of files.
/// Versions up to 1.5 know nothing of that limit: for them such a hash equals
/// that of no token, so they refuse it instead of letting it do more.
const NO_FILES: &str = "no-files:";

pub(crate) struct Tokens {
    failures: Mutex<Counters<Origin>>,
    /// Requests of a token.
    requests: Mutex<Counters<String>>,
    /// What was reported a moment ago.
    reported: Mutex<Recent<(Origin, Refusal), ()>>,
    /// Held while a token is read, changed and written.
    changes: tokio::sync::Mutex<()>,
}

impl Default for Tokens {
    fn default() -> Tokens {
        let minute = Duration::from_secs(60);
        Tokens {
            failures: Mutex::new(Counters::new(10 * minute, 10_000)),
            requests: Mutex::new(Counters::new(minute, 10_000)),
            reported: Mutex::new(Recent::new(minute, 1000)),
            changes: Default::default(),
        }
    }
}

/// A token as its owner sees it, without its value. A list that was never
/// given is `null`, one read from the database is there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Token {
    pub id: String,
    pub owner: String,
    pub name: String,
    pub scopes: Vec<String>,
    /// `own` or `all`.
    pub tasks: String,
    pub folders: Option<Vec<String>>,
    pub sources: Option<Vec<String>>,
    pub ip_allow: Option<Vec<String>>,
    /// 0: never.
    pub expires_at: i64,
    /// Requests a minute.
    pub rate_limit: i64,
    pub created_at: i64,
    pub last_used_at: i64,
    pub last_used_ip: String,
    pub use_count: i64,
    /// It may see what files there are, but not what is in them. Only there
    /// when it is so.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_file_content: bool,
    #[serde(skip)]
    pub(crate) hash: Hash,
}

/// The hash of a token's secret.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Hash(String);

impl fmt::Debug for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

impl Hash {
    fn of(secret: &str) -> Hash {
        Hash(hex(&sha256(secret)))
    }
}

/// Why a token was not made or changed. The texts are for the user, to be
/// translated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenError {
    /// What was asked for is not possible.
    Refused(String),
    /// The account has no such token.
    NotFound,
    NoRandom,
    Store(dcd_store::Error),
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenError::Refused(why) => f.write_str(why),
            TokenError::NotFound => f.write_str("Token not found"),
            TokenError::NoRandom => NoRandom.fmt(f),
            TokenError::Store(why) => why.fmt(f),
        }
    }
}

impl std::error::Error for TokenError {}

impl From<NoRandom> for TokenError {
    fn from(_: NoRandom) -> TokenError {
        TokenError::NoRandom
    }
}

impl From<dcd_store::Error> for TokenError {
    fn from(why: dcd_store::Error) -> TokenError {
        TokenError::Store(why)
    }
}

fn refused(why: impl Into<String>) -> TokenError {
    TokenError::Refused(why.into())
}

impl Token {
    fn read(row: TokenRow) -> Token {
        let hash = row.secret_hash.strip_prefix(NO_FILES);
        Token {
            no_file_content: hash.is_some(),
            hash: Hash(hash.unwrap_or(&row.secret_hash).to_owned()),
            id: row.id,
            owner: row.owner,
            name: row.name,
            scopes: list(&row.scopes).unwrap_or_default(),
            tasks: row.tasks,
            folders: list(&row.folders),
            sources: list(&row.sources),
            ip_allow: list(&row.ip_allow),
            expires_at: row.expires_at,
            rate_limit: row.rate_limit,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            last_used_ip: row.last_used_ip,
            use_count: row.use_count,
        }
    }

    pub(crate) fn row(&self) -> TokenRow {
        let limit = if self.no_file_content { NO_FILES } else { "" };
        TokenRow {
            id: self.id.clone(),
            owner: self.owner.clone(),
            name: self.name.clone(),
            secret_hash: format!("{limit}{}", self.hash.0),
            scopes: text(Some(&self.scopes)),
            tasks: self.tasks.clone(),
            folders: text(self.folders.as_ref()),
            sources: text(self.sources.as_ref()),
            ip_allow: text(self.ip_allow.as_ref()),
            expires_at: self.expires_at,
            rate_limit: self.rate_limit,
            created_at: self.created_at,
            last_used_at: self.last_used_at,
            last_used_ip: self.last_used_ip.clone(),
            use_count: self.use_count,
        }
    }

    /// The whole token, which is shown once.
    fn value(&self, secret: &str) -> String {
        let id = self.id.strip_prefix("tok_").unwrap_or(&self.id);
        format!("dct_{id}_{secret}")
    }

    /// Whether it can be used now and from there.
    fn valid(&self, unix: i64, address: &Address) -> Result<(), Refusal> {
        if self.expires_at > 0 && unix > self.expires_at {
            return Err(Refusal::TokenExpired);
        }
        let list = self.ip_allow.as_deref().unwrap_or_default();
        if !list.is_empty() && !address.is_in(list) {
            return Err(Refusal::AddressNotAllowed);
        }
        Ok(())
    }

    /// Checks what a token may do, and takes away what its owner cannot give.
    fn check(&mut self, admin: bool) -> Result<(), TokenError> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            return Err(refused("Enter a name"));
        }
        for name in &self.scopes {
            let scope = Scope::parse(name);
            let scope = scope.ok_or_else(|| refused(format!("unknown scope {name}")))?;
            if scope.admin_only() && !admin {
                return Err(refused(
                    "Only administrators can create tokens with settings permissions",
                ));
            }
        }
        if self.scopes.is_empty() {
            return Err(refused("Choose at least one permission"));
        }
        if self.tasks != "all" || !admin {
            self.tasks = "own".to_owned();
        }
        if !admin {
            self.folders = None;
        }
        let list = self.ip_allow.as_deref().unwrap_or_default();
        if let Some(wrong) = list.iter().find(|entry| !valid_entry(entry)) {
            return Err(refused(format!("Invalid IP format: {wrong}")));
        }
        if self.rate_limit <= 0 {
            self.rate_limit = RATE;
        }
        Ok(())
    }

    /// Checks the sizes. What was so before may stay so.
    fn check_size(&mut self, before: Option<&Token>) -> Result<(), TokenError> {
        let too_long = |what: &str| refused(format!("The field {what} is too long"));
        if self.name.chars().count() > NAME && before.is_none_or(|b| b.name != self.name) {
            return Err(too_long("name"));
        }
        let scopes = before.map(|before| &before.scopes);
        let folders = before.and_then(|before| before.folders.as_ref());
        let sources = before.and_then(|before| before.sources.as_ref());
        let addresses = before.and_then(|before| before.ip_allow.as_ref());
        let lists = [
            ("scopes", Some(&self.scopes), scopes),
            ("folders", self.folders.as_ref(), folders),
            ("sources", self.sources.as_ref(), sources),
            ("ip_allow", self.ip_allow.as_ref(), addresses),
        ];
        for (what, list, before) in lists {
            let long = |list: &Vec<String>| {
                list.len() > ENTRIES || list.iter().any(|entry| entry.len() > ENTRY)
            };
            if list != before && list.is_some_and(long) {
                return Err(too_long(what));
            }
        }
        // Like a limit that is not there, one that is none is set right
        if before.is_none_or(|before| before.rate_limit != self.rate_limit) {
            self.rate_limit = self.rate_limit.min(MOST_RATE);
        }
        Ok(())
    }
}

/// A list from the database.
fn list(text: &str) -> Option<Vec<String>> {
    let mut list = None;
    let _ = json::decode(text.as_bytes(), &mut list);
    list
}

fn text(list: Option<&Vec<String>>) -> String {
    let text = list.map(json::string);
    text.and_then(Result::ok).unwrap_or_else(|| "[]".to_owned())
}

impl Auth {
    /// The caller with this token.
    ///
    /// The token is looked at before the failures of its address: who knows a
    /// token must not be locked out by somebody behind the same address who
    /// guesses.
    pub async fn from_token(&self, value: &str, address: &Address) -> Result<Principal, Refusal> {
        let Some(token) = self.look_up(value).await? else {
            return Err(self.failed(address));
        };
        token.valid(self.unix(), address)?;
        let requests = lock(&self.0.tokens.requests).add(self.now(), &token.id);
        if requests > token.rate_limit {
            return Err(Refusal::RateLimited);
        }
        let id = token.id.clone();
        let caller = self.token_caller(token).await?;
        self.token_used(&id, address);
        Ok(caller)
    }

    async fn look_up(&self, value: &str) -> Result<Option<Token>, Refusal> {
        let mut parts = value.splitn(3, '_');
        let (Some("dct"), Some(id), Some(secret)) = (parts.next(), parts.next(), parts.next())
        else {
            return Ok(None);
        };
        let token = self.stored_token(format!("tok_{id}")).await?;
        let hash = Hash::of(secret);
        Ok(token.filter(|token| same_secret(token.hash.0.as_bytes(), hash.0.as_bytes())))
    }

    async fn stored_token(&self, id: String) -> Result<Option<Token>, Refusal> {
        let row = self.0.store.read(move |db| db.token(&id)).await;
        // The database failing says nothing about the token
        Ok(row.map_err(|_| Refusal::Unavailable)?.map(Token::read))
    }

    /// Counts a wrong token.
    pub(crate) fn failed(&self, address: &Address) -> Refusal {
        if !address.countable() {
            return Refusal::TokenInvalid;
        }
        let (now, origin) = (self.now(), address.origin());
        let mut failures = lock(&self.0.tokens.failures);
        if failures.count(now, &origin) >= FAILURES {
            return Refusal::RateLimited;
        }
        failures.add(now, &origin);
        Refusal::TokenInvalid
    }

    /// What a token may do now: what it was given, within what its owner may
    /// do.
    async fn token_caller(&self, token: Token) -> Result<Principal, Refusal> {
        let admin = self.0.qts.is_admin(&token.owner);
        let caller = self.account(&token.owner, admin, Kind::Token).await;
        let caller = caller.map_err(|why| match why {
            Refusal::Unavailable => why,
            _ => Refusal::TokenInvalid,
        })?;
        Ok(Principal {
            scopes: token
                .scopes
                .iter()
                .filter_map(|s| Scope::parse(s))
                .collect(),
            all_tasks: token.tasks == "all",
            token: Some(Box::new(token)),
            ..caller
        })
    }

    pub(crate) async fn refresh_token(
        &self,
        before: &Token,
        address: &Address,
    ) -> Result<Principal, Refusal> {
        let token = self.stored_token(before.id.clone()).await?;
        let token = token.ok_or(Refusal::TokenInvalid)?;
        if token.hash != before.hash {
            // Somebody else may have had the old value: that is why there is a
            // new one
            return Err(Refusal::TokenInvalid);
        }
        token.valid(self.unix(), address)?;
        self.token_caller(token).await
    }

    /// Refuses a request with a token, and says whether that is worth an
    /// event: one for each address and reason in a minute.
    pub(crate) fn denied(&self, refusal: Refusal, address: &Address) -> Denied {
        let mut denied = Denied::from(refusal);
        if matches!(refusal, Refusal::TokenInvalid | Refusal::TokenExpired) {
            let (now, key) = (self.now(), (address.origin(), refusal));
            let mut reported = lock(&self.0.tokens.reported);
            if reported.get(now, &key).is_none() {
                reported.put(now, key, ());
                denied.report = Some(address.to_string());
            }
        }
        denied
    }

    /// Makes a token for the caller's account and returns it with its value,
    /// which cannot be had later. `wanted` says what it may do; its id, its
    /// owner and its times are set here.
    pub async fn create_token(
        &self,
        by: Session<'_>,
        wanted: impl FnOnce(&mut Token),
    ) -> Result<(Token, String), TokenError> {
        let mut token = Token::default();
        wanted(&mut token);
        token.check(by.is_admin())?;
        token.check_size(None)?;
        let _changes = self.0.tokens.changes.lock().await;
        let owner = by.user().to_owned();
        let has = self.0.store.read(move |db| db.tokens(Some(&owner))).await?;
        if has.len() >= TOKENS {
            return Err(refused(format!(
                "An account can have at most {TOKENS} tokens"
            )));
        }
        let secret = secret()?;
        token.id = random_id("tok_", 8)?;
        token.owner = by.user().to_owned();
        token.created_at = self.unix();
        (token.last_used_at, token.last_used_ip, token.use_count) = (0, String::new(), 0);
        token.hash = Hash::of(&secret);
        let mut batch = Batch::new();
        batch.add_token(token.row());
        self.0.store.write(batch).await?;
        let value = token.value(&secret);
        Ok((token, value))
    }

    /// Changes what a token of the caller may do, by the rules for a new one.
    /// Its value stays.
    pub async fn update_token(
        &self,
        by: Session<'_>,
        id: &str,
        change: impl FnOnce(&mut Token),
    ) -> Result<Token, TokenError> {
        let _changes = self.0.tokens.changes.lock().await;
        let before = self.own_token(by, id).await?.ok_or(TokenError::NotFound)?;
        let mut token = before.clone();
        change(&mut token);
        (token.id, token.owner) = (before.id.clone(), before.owner.clone());
        token.check(by.is_admin())?;
        token.check_size(Some(&before))?;
        self.write_token(token.row()).await?;
        self.token(by, id).await?.ok_or(TokenError::NotFound)
    }

    /// Gives a token of the caller a new value; the old one is worth nothing
    /// any more. What the token may do stays.
    pub async fn regenerate_token(&self, by: Session<'_>, id: &str) -> Result<String, TokenError> {
        let _changes = self.0.tokens.changes.lock().await;
        let mut token = self.own_token(by, id).await?.ok_or(TokenError::NotFound)?;
        let secret = secret()?;
        token.hash = Hash::of(&secret);
        self.write_token(token.row()).await?;
        Ok(token.value(&secret))
    }

    async fn write_token(&self, row: TokenRow) -> Result<(), TokenError> {
        let mut batch = Batch::new();
        let op = batch.update_token(row);
        let done = self.0.store.write(batch).await?;
        (done.rows(op) > 0)
            .then_some(())
            .ok_or(TokenError::NotFound)
    }

    /// A token of the caller.
    pub async fn token(&self, by: Session<'_>, id: &str) -> Result<Option<Token>, TokenError> {
        // With its last use up to this moment
        let _ = self.flush().await;
        self.own_token(by, id).await
    }

    async fn own_token(&self, by: Session<'_>, id: &str) -> Result<Option<Token>, TokenError> {
        let id = id.to_owned();
        let row = self.0.store.read(move |db| db.token(&id)).await?;
        Ok(row.filter(|row| row.owner == by.user()).map(Token::read))
    }

    /// The tokens of the caller, newest first.
    pub async fn tokens(&self, by: Session<'_>) -> Result<Vec<Token>, TokenError> {
        self.list_tokens(Some(by.user().to_owned())).await
    }

    /// The tokens of all accounts, newest first.
    pub async fn all_tokens(&self, _: AdminInPerson<'_>) -> Result<Vec<Token>, TokenError> {
        self.list_tokens(None).await
    }

    async fn list_tokens(&self, owner: Option<String>) -> Result<Vec<Token>, TokenError> {
        let _ = self.flush().await;
        let rows = self.0.store.read(move |db| db.tokens(owner.as_deref()));
        Ok(rows.await?.into_iter().map(Token::read).collect())
    }

    /// Ends a token of the caller, or of anybody when that is an administrator
    /// in person. Returns whose it was; `None` when there is none to end.
    pub async fn revoke_token(
        &self,
        by: Session<'_>,
        id: &str,
    ) -> Result<Option<String>, TokenError> {
        let _changes = self.0.tokens.changes.lock().await;
        let wanted = id.to_owned();
        let row = self.0.store.read(move |db| db.token(&wanted)).await?;
        let may = |owner: &str| owner == by.user() || by.admin_in_person().is_some();
        let Some(row) = row.filter(|row| may(&row.owner)) else {
            return Ok(None);
        };
        let mut batch = Batch::new();
        batch.delete_token(id, row.owner.as_str());
        self.0.store.write(batch).await?;
        Ok(Some(row.owner))
    }

    /// Whether a token is neither revoked nor expired, for what was set up with
    /// it and goes on without it.
    pub async fn token_exists(&self, id: &str) -> Result<bool, dcd_store::Error> {
        let id = id.to_owned();
        let row = self.0.store.read(move |db| db.token(&id)).await?;
        let now = self.unix();
        Ok(row.is_some_and(|row| row.expires_at == 0 || now < row.expires_at))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn strings(list: &Value) -> Option<Vec<String>> {
        let list = list.as_array()?;
        Some(list.iter().map(|s| s.as_str().unwrap().into()).collect())
    }

    #[test]
    fn what_a_token_may_be() {
        let cases = crate::vectors::cases("token-check");
        assert!(cases.len() >= 60);
        for case in cases {
            let given = &case.input["token"];
            let text = |name: &str| given[name].as_str().unwrap().to_owned();
            let number = |name: &str| given[name].as_i64().unwrap();
            let mut token = Token {
                id: text("id"),
                owner: text("owner"),
                name: text("name"),
                scopes: strings(&given["scopes"]).unwrap_or_default(),
                tasks: text("tasks"),
                folders: strings(&given["folders"]),
                sources: strings(&given["sources"]),
                ip_allow: strings(&given["ip_allow"]),
                expires_at: number("expires_at"),
                rate_limit: number("rate_limit"),
                created_at: number("created_at"),
                last_used_at: number("last_used_at"),
                last_used_ip: text("last_used_ip"),
                use_count: number("use_count"),
                ..Token::default()
            };
            let result = token.check(case.input["administrator"].as_bool().unwrap());
            let result = result.map(|()| serde_json::to_value(&token).unwrap());
            let result = result.map_err(|why| why.to_string());
            assert_eq!(result, case.output, "{}", case.name);
        }
    }

    /// The order of the fields is that of 1.x, and the new one is not there
    /// unless it is used.
    #[test]
    fn a_token_as_json() {
        let mut token = Token {
            id: "tok_x".into(),
            ip_allow: Some(vec![]),
            hash: Hash::of("secret"),
            ..Token::default()
        };
        let old = r#"{"id":"tok_x","owner":"","name":"","scopes":[],"tasks":"","folders":null,"sources":null,"ip_allow":[],"expires_at":0,"rate_limit":0,"created_at":0,"last_used_at":0,"last_used_ip":"","use_count":0}"#;
        assert_eq!(json::string(&token).unwrap(), old);
        token.no_file_content = true;
        let new = serde_json::to_value(&token).unwrap();
        assert_eq!(new["no_file_content"], json!(true));
        assert!(!format!("{token:?}").contains(&token.hash.0));
    }

    #[test]
    fn sizes() {
        type Change<'a> = &'a dyn Fn(&mut Token);
        let long = |n: usize| "x".repeat(n);
        let with = |change: Change<'_>| {
            let mut token = Token::default();
            change(&mut token);
            token
        };
        let fine: [Change<'_>; 3] = [
            &|t| t.name = "é".repeat(100),
            &|t| t.folders = Some(vec![long(4096); 32]),
            &|t| t.ip_allow = Some(vec![]),
        ];
        for change in fine {
            assert_eq!(with(change).check_size(None), Ok(()));
        }
        let wrong: [(&str, Change<'_>); 5] = [
            ("name", &|t| t.name = long(101)),
            ("scopes", &|t| t.scopes = vec!["tasks:read".into(); 33]),
            ("folders", &|t| t.folders = Some(vec![long(4097)])),
            ("sources", &|t| t.sources = Some(vec!["http".into(); 33])),
            ("ip_allow", &|t| t.ip_allow = Some(vec!["::1".into(); 33])),
        ];
        for (what, change) in wrong {
            let mut token = with(change);
            let why = refused(format!("The field {what} is too long"));
            assert_eq!(token.check_size(None), Err(why));
            // One that is so already can be changed in other ways
            let before = token.clone();
            token.tasks = "own".into();
            assert_eq!(token.check_size(Some(&before)), Ok(()));
        }
        let mut fast = with(&|t| t.rate_limit = 100_000);
        let before = fast.clone();
        fast.check_size(Some(&before)).unwrap();
        assert_eq!(fast.rate_limit, 100_000);
        fast.check_size(None).unwrap();
        assert_eq!(fast.rate_limit, 600);
    }
}
