//! What an account sees of itself: who it is, its preferences and its access
//! tokens; and for administrators, who may use Download Center.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use dcd_auth::{AuditEntry, Auth, PrefsError, Principal, Scope, Session, Token, TokenError};
use dcd_compat::json::{self, Any};
use dcd_i18n::Language;
use dcd_qts::Qts;
use dcd_sys::LocalTime;
use http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderName};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use crate::answer::{Answer, Error, Object};
use crate::app::{Api, Tell};
use crate::call::Call;
use crate::hooks::{Daemon, Engine, EngineKind};
use crate::route::AdminSession;
use crate::{routes, usage};

/// What is shown of the audit.
const AUDITED: usize = 200;
const DAY: i64 = 86_400;

struct Accounts {
    auth: Auth,
    qts: Qts,
    daemon: Arc<dyn Daemon>,
    version: &'static str,
    /// What others say in `GET /me`.
    told: BTreeMap<&'static str, Tell>,
}

pub(crate) fn serve(api: &mut Api) {
    let accounts = Arc::new(Accounts {
        auth: api.auth.clone(),
        qts: api.qts.clone(),
        daemon: api.daemon.clone(),
        version: api.version,
        told: std::mem::take(&mut api.told),
    });
    api.serve(routes::ME, &accounts, me);
    api.serve(routes::SET_PREFS, &accounts, set_prefs);
    api.serve(routes::PORTRAIT, &accounts, portrait);
    api.serve(routes::LOGOUT, &accounts, logout);
    api.serve(routes::STATS, &accounts, stats);
    api.serve(routes::USERS, &accounts, users);
    api.serve(routes::TOKENS, &accounts, tokens);
    api.serve(routes::CREATE_TOKEN, &accounts, create_token);
    api.serve(routes::EDIT_TOKEN, &accounts, edit_token);
    api.serve(routes::REVOKE_TOKEN, &accounts, revoke_token);
    api.serve(routes::REGENERATE_TOKEN, &accounts, regenerate_token);
    api.serve(routes::TOKEN_AUDIT, &accounts, token_audit);
}

impl Accounts {
    /// Does something that may wait for a disk, where it holds nobody up.
    async fn ask<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&dyn Daemon) -> T + Send + 'static,
    ) -> Result<T, Error> {
        let daemon = self.daemon.clone();
        let answer = spawn_blocking(move || ask(&*daemon)).await;
        answer.map_err(|_| Error::internal())
    }

    /// The preferences of an account. Its notifications and chats are written
    /// in the language it uses the page in.
    async fn prefs(&self, caller: &Principal, call: &Call) -> Value {
        let read = async || {
            let user = self.auth.user(caller.user()).await.ok().flatten()?;
            serde_json::to_value(user.prefs).ok()
        };
        let prefs = read().await.unwrap_or_else(|| json!({}));
        let code = call.header(&HeaderName::from_static("x-dc-lang"));
        let Some(person) = caller.person().filter(|_| !code.is_empty()) else {
            return prefs;
        };
        let language = Language::of_request(&code).code();
        if prefs["lang"] == language {
            return prefs;
        }
        let mut text = Any::default();
        // A code is a word of capital letters
        let _ = json::decode(format!("\"{language}\"").as_bytes(), &mut text);
        let change = BTreeMap::from([("lang".to_owned(), text)]);
        // The page works in any language without it
        let _ = self.auth.set_prefs(person.into(), &change).await;
        read().await.unwrap_or(prefs)
    }
}

async fn me(own: &Accounts, caller: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let mut me = Object::default();
    me.set("prefs", &own.prefs(caller, call).await);
    me.set("user", caller.user());
    me.set("role", caller.role());
    me.set("admin", &caller.is_admin());
    me.set("qts_admin", &caller.is_admin());
    me.set("via", caller.via());
    me.set(
        "scopes",
        &Vec::from_iter(caller.scopes().iter().map(Scope::name)),
    );
    me.set("tasks", if caller.sees_all() { "all" } else { "own" });

    let (user, admin) = (caller.user().to_owned(), caller.is_admin());
    let (home, folder, move_to, auto_remove, engines) = own
        .ask(move |daemon| {
            let settings = daemon.settings();
            let shown = |folder: &str| match folder {
                "" => String::new(),
                folder => daemon.shown_folder(&user, Path::new(folder)),
            };
            let home = if admin {
                String::new()
            } else {
                daemon.shown_folder(&user, &daemon.download_folder(&user))
            };
            let folder = shown(&settings.temp_dir);
            let move_to = shown(&settings.move_dir);
            let auto_remove = settings.auto_remove.clone();
            (home, folder, move_to, auto_remove, daemon.engines())
        })
        .await?;
    me.set("home_folder", &home);
    me.set(
        "defaults",
        &json!({ "folder": folder, "move_to": move_to, "auto_remove": auto_remove }),
    );
    let of_kind = |kind| engines.iter().find(|engine: &&Engine| engine.kind == kind);
    let torrents = of_kind(EngineKind::Torrents);
    me.set("bt_engine", torrents.map_or("", |engine| engine.name));
    me.set(
        "caps",
        &torrents.map(|engine| engine.caps).unwrap_or_default(),
    );
    let urls = of_kind(EngineKind::Urls);
    me.set(
        "url_caps",
        &urls.map(|engine| engine.caps).unwrap_or_default(),
    );
    let caps = engines.iter().map(|engine| (engine.name, engine.caps));
    me.set("engines", &BTreeMap::from_iter(caps));

    me.set(
        "nas",
        &json!({
            "hostname": own.qts.hostname(),
            "firmware": own.qts.firmware().await,
            "version": own.version,
            "time": own.qts.clock().unix(),
            "tz_offset": LocalTime::now().offset,
        }),
    );
    if let Some(token) = caller.token() {
        let mut about = json!({
            "id": token.id,
            "name": token.name,
            "expires_at": token.expires_at,
            "folders": token.folders,
            "sources": token.sources,
            "ip_allow": token.ip_allow,
            "rate_limit": token.rate_limit,
        });
        if token.no_file_content {
            about["no_file_content"] = json!(true);
        }
        me.set("token", &about);
    }
    for (key, about) in &own.told {
        if admin || !about.admins_only {
            me.set(key, &(about.tell)(caller, call.language()));
        }
    }
    Ok(me.into())
}

async fn set_prefs(own: &Accounts, caller: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut changes = BTreeMap::<String, Any>::new();
    call.json(&mut changes).await?;
    match own.auth.set_prefs(caller, &changes).await {
        Ok(()) => Ok(Answer::ok()),
        Err(PrefsError::Store(why)) => Err(why.into()),
        Err(why) => Err(Error::failed(why)),
    }
}

/// The picture QTS has of an account. QTS gives it away for a session id in
/// the address; asking for it here keeps the id out of the page.
async fn portrait(own: &Accounts, caller: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let picture = match caller.session_id() {
        Some(id) => own.qts.portrait(id).await,
        None => Ok(None),
    };
    let answer = match picture {
        Ok(Some(picture)) => Answer::bytes(picture.data).with_header(CONTENT_TYPE, picture.kind),
        Ok(None) => Error::new(404, "no_portrait", "No profile picture").answer(call.language()),
        Err(_) => return Err(Error::new(502, "unavailable", "QTS did not answer")),
    };
    Ok(answer.with_header(CACHE_CONTROL, "private, max-age=300"))
}

async fn logout(own: &Accounts, caller: Session<'_>, _: &mut Call) -> Result<Answer, Error> {
    if let Some(id) = caller.session_id() {
        own.auth.forget_session(id.as_str());
    }
    Ok(Answer::ok())
}

async fn stats(own: &Accounts, caller: &Principal, _: &mut Call) -> Result<Answer, Error> {
    let who = caller.clone();
    let now = own.qts.clock().unix();
    let stats = own.ask(move |daemon| {
        let settings = daemon.settings();
        let activity = daemon.activity(&|owner| who.sees_owner(owner));
        let phase = settings
            .timetable()
            .phase(now, |at| i64::from(offset_at(at)));
        let mut schedule = json!({
            "enabled": settings.schedule.enabled,
            "mode": phase.mode.name(),
        });
        if let Some((at, mode)) = phase.next {
            schedule["next_change"] = at.into();
            schedule["next_mode"] = mode.name().into();
        }
        let mut folders: Vec<PathBuf> = if who.is_admin() {
            let set = [&settings.temp_dir, &settings.move_dir];
            set.into_iter().map(PathBuf::from).collect()
        } else {
            vec![daemon.download_folder(who.user())]
        };
        folders.retain(|folder| !folder.as_os_str().is_empty());
        folders.dedup();
        let folders = Vec::from_iter(folders.iter().map(|folder| {
            let free = dcd_sys::free_space(folder);
            json!({
                "path": daemon.shown_folder(who.user(), folder),
                "free": free.map_or(-1, |free| free as i64),
            })
        }));
        let mut stats = json!({
            "down_rate": activity.down,
            "up_rate": activity.up,
            "downloading": activity.downloading,
            "schedule": schedule,
            // Not an empty list: that is how it was
            "folders": (!folders.is_empty()).then_some(folders),
        });
        if who.is_admin() {
            stats["engines"] = crate::app::engine_states(&daemon.engines());
        }
        stats
    });
    Ok(Answer::json(&stats.await?))
}

/// Seconds east of UTC at a Unix time.
fn offset_at(time: i64) -> i32 {
    let since = std::time::Duration::from_secs(time.max(0) as u64);
    LocalTime::from(UNIX_EPOCH + since).offset
}

async fn users(own: &Accounts, caller: AdminSession<'_>, _: &mut Call) -> Result<Answer, Error> {
    let mut users = Object::default();
    users.set("access", &own.auth.members(caller.into()).await);
    let qts = own.qts.clone();
    let homes = spawn_blocking(move || qts.folders().homes.is_some()).await;
    users.set("homes_enabled", &homes.unwrap_or_default());
    Ok(users.into())
}

/// What is asked of a token. A field that is not there says nothing.
#[derive(Default)]
struct Wanted {
    name: Option<String>,
    scopes: Option<Vec<String>>,
    tasks: Option<String>,
    folders: Option<Vec<String>>,
    sources: Option<Vec<String>>,
    ip_allow: Option<Vec<String>>,
    expires_days: Option<i64>,
    rate_limit: Option<i64>,
    no_file_content: Option<bool>,
}

dcd_compat::json_fields!(Wanted {
    name,
    scopes,
    tasks,
    folders,
    sources,
    ip_allow,
    expires_days,
    rate_limit,
    no_file_content,
});

impl Wanted {
    async fn check_folders(&self, own: &Accounts, caller: Session<'_>) -> Result<(), Error> {
        let Some(folders) = self.folders.clone().filter(|folders| !folders.is_empty()) else {
            return Ok(());
        };
        let user = caller.user().to_owned();
        let missing = own.ask(move |daemon| {
            let missing = |folder: &String| daemon.find_folder(&user, folder).is_none();
            folders.into_iter().find(missing)
        });
        match missing.await? {
            None => Ok(()),
            Some(folder) => {
                let message = format!("Folder {folder} not found");
                Err(Error::new(400, "folder_not_found", message))
            }
        }
    }

    fn apply(self, token: &mut Token, now: i64) {
        fn set<T>(field: &mut T, value: Option<T>) {
            if let Some(value) = value {
                *field = value;
            }
        }
        set(&mut token.name, self.name);
        set(&mut token.scopes, self.scopes);
        set(&mut token.tasks, self.tasks);
        set(&mut token.folders, self.folders.map(Some));
        set(&mut token.sources, self.sources.map(Some));
        set(&mut token.ip_allow, self.ip_allow.map(Some));
        set(&mut token.rate_limit, self.rate_limit);
        set(&mut token.no_file_content, self.no_file_content);
        if let Some(days) = self.expires_days {
            token.expires_at = match days {
                ..=0 => 0,
                days => now.saturating_add(days.saturating_mul(DAY)),
            };
        }
    }
}

impl From<TokenError> for Error {
    fn from(error: TokenError) -> Error {
        match error {
            TokenError::Refused(why) => Error::failed(why),
            TokenError::NotFound => Error::not_found("Token not found"),
            TokenError::Store(why) => why.into(),
            TokenError::NoRandom => Error::internal(),
        }
    }
}

async fn tokens(own: &Accounts, caller: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    #[derive(Serialize)]
    struct Tokens {
        scopes: Vec<&'static str>,
        tokens: Vec<Token>,
    }
    let everybody = caller
        .admin_in_person()
        .filter(|_| call.query("all") == "1");
    let tokens = match everybody {
        Some(admin) => own.auth.all_tokens(admin).await?,
        None => own.auth.tokens(caller).await?,
    };
    Ok(Answer::json(&Tokens {
        scopes: Vec::from_iter(Scope::ALL.map(Scope::name)),
        tokens,
    }))
}

#[derive(Serialize)]
struct Made<'a> {
    token: &'a Token,
    value: &'a str,
}

async fn create_token(
    own: &Accounts,
    caller: Session<'_>,
    call: &mut Call,
) -> Result<Answer, Error> {
    let mut wanted = Wanted::default();
    call.json(&mut wanted).await?;
    wanted.check_folders(own, caller).await?;
    let now = own.qts.clock().unix();
    let made = own
        .auth
        .create_token(caller, |token| wanted.apply(token, now));
    let (token, value) = made.await?;
    own.daemon.emit(
        "security.token_created",
        "",
        json!({ "token": token.id, "owner": token.owner, "name": token.name }),
    );
    for name in usage::of_token(&token, caller.is_admin()) {
        call.count(&name);
    }
    Ok(Answer::json(&Made {
        token: &token,
        value: &value,
    }))
}

async fn edit_token(own: &Accounts, caller: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let id = call.param("id").to_owned();
    if own.auth.token(caller, &id).await?.is_none() {
        return Err(TokenError::NotFound.into());
    }
    let mut wanted = Wanted::default();
    call.json(&mut wanted).await?;
    wanted.check_folders(own, caller).await?;
    let now = own.qts.clock().unix();
    let changed = own
        .auth
        .update_token(caller, &id, |token| wanted.apply(token, now));
    let token = changed.await?;
    call.count("tok_edited");
    let mut answer = Object::default();
    answer.set("token", &token);
    Ok(answer.into())
}

async fn regenerate_token(
    own: &Accounts,
    caller: Session<'_>,
    call: &mut Call,
) -> Result<Answer, Error> {
    let value = own.auth.regenerate_token(caller, call.param("id")).await?;
    call.count("tok_regenerated");
    Ok(Answer::json(&json!({ "value": value })))
}

/// An administrator in person may end the token of anybody. Its owner sees that
/// in the audit.
async fn revoke_token(
    own: &Accounts,
    caller: Session<'_>,
    call: &mut Call,
) -> Result<Answer, Error> {
    let id = call.param("id");
    if let Some(owner) = own.auth.revoke_token(caller, id).await? {
        call.count("tok_revoked");
        if owner != caller.user() {
            let (method, path) = (call.method.as_str(), &call.path);
            own.auth
                .audit(id, &owner, call.address(), method, path, 200);
            dcd_logs::log!("a token of another account was revoked by an administrator");
        }
    }
    // Also when there was none
    Ok(Answer::ok())
}

async fn token_audit(
    own: &Accounts,
    caller: Session<'_>,
    call: &mut Call,
) -> Result<Answer, Error> {
    #[derive(Serialize)]
    struct Audit {
        audit: Vec<AuditEntry>,
    }
    let everybody = caller.admin().filter(|_| call.query("all") == "1");
    let audit = match everybody {
        Some(admin) => own.auth.whole_audit_log(admin, AUDITED).await?,
        None => own.auth.audit_log(caller, AUDITED).await?,
    };
    Ok(Answer::json(&Audit { audit }))
}
