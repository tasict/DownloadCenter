//! Notification channels, webhooks, the services both are sent with, and chats.
//!
//! `/webhooks` has the channels of one service, with an answer of its own.

use std::sync::Arc;

use dcd_api::{AdminSession, Answer, Api, Call, Error, Object, routes};
use dcd_auth::{Admin, Principal, Session};
use dcd_compat::json::Any;
use dcd_compat::json_fields;
use dcd_core::{Added, Choices, LinkOutcome, Refused as NotAdded};
use dcd_i18n::Language;
use dcd_logs::log;
use dcd_notify::{
    Adding, ChannelInput, Downloads, EVENTS, Field, Made, Notifications, Refused, Unheard,
};
use dcd_torrent::Torrent;
use http::HeaderName;
use serde::Serialize;

use super::adding::check_folders;
use super::diagnostics::in_person;
use super::{Backend, who};

/// The service of the routes under `/webhooks`.
const WEBHOOK: Option<&str> = Some("webhook");
/// What is read of a request of LINE.
const LINE_LIMIT: usize = 1 << 20;
const LINE_SIGNATURE: HeaderName = HeaderName::from_static("x-line-signature");
const PAGE_LANGUAGE: HeaderName = HeaderName::from_static("x-dc-lang");

pub fn serve(api: &mut Api, notifications: &Notifications) {
    let own = Arc::new(notifications.clone());
    api.serve(routes::CHANNELS, &own, list);
    api.serve(routes::ADD_CHANNEL, &own, add);
    api.serve(routes::EDIT_CHANNEL, &own, edit);
    api.serve(routes::REMOVE_CHANNEL, &own, remove);
    api.serve(routes::TEST_CHANNEL, &own, test);
    api.serve(routes::CHANNEL_DELIVERIES, &own, deliveries);
    api.serve(routes::PAIR_CHANNEL, &own, pair);
    api.serve(routes::CHANNEL_LINKS, &own, links);
    api.serve(routes::REMOVE_LINK, &own, unlink);
    api.serve(routes::CHAT_LINKS, &own, chat_links);

    api.serve(routes::WEBHOOKS, &own, list_webhooks);
    api.serve(routes::ADD_WEBHOOK, &own, add_webhook);
    api.serve(routes::EDIT_WEBHOOK, &own, edit_webhook);
    api.serve(routes::REMOVE_WEBHOOK, &own, remove_webhook);
    api.serve(routes::TEST_WEBHOOK, &own, test_webhook);
    api.serve(routes::WEBHOOK_DELIVERIES, &own, webhook_deliveries);

    api.serve(routes::ADAPTERS, &own, adapters);
    api.serve(routes::ADD_ADAPTER, &own, add_adapter);
    api.serve(routes::REMOVE_ADAPTER, &own, remove_adapter);
    api.serve(routes::COMMANDS, &own, command);
    api.serve(routes::LINE, &own, line);
}

fn refused(refused: Refused) -> Error {
    let message = refused.to_string();
    match refused {
        Refused::NotFound => Error::not_found(message),
        Refused::NotOwner => Error::new(403, "not_owner", message),
        Refused::TooMany => Error::new(409, "too_many_channels", message),
        Refused::NoService => Error::new(400, "bad_request", message),
        Refused::Invalid(_) => Error::new(400, "invalid", message),
        Refused::Failed(_) => Error::new(500, "failed", message),
    }
}

fn answer(key: &'static str, value: &(impl Serialize + ?Sized)) -> Answer {
    let mut object = Object::default();
    object.set(key, value);
    object.into()
}

async fn list(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let everybody = call.query("all") == "1";
    let channels = own.list(by, None, everybody).await.map_err(refused)?;
    let services = own.services(by, call.language()).await.map_err(refused)?;
    let mut object = Object::default();
    object.set("channels", &channels);
    object.set("services", &services);
    object.set("events", &EVENTS);
    object.set("adapters", &own.adapters().await.map_err(refused)?);
    Ok(object.into())
}

async fn list_webhooks(
    own: &Notifications,
    by: &Principal,
    call: &mut Call,
) -> Result<Answer, Error> {
    let everybody = call.query("all") == "1";
    let webhooks = own.list(by, WEBHOOK, everybody).await.map_err(refused)?;
    let mut object = Object::default();
    object.set("webhooks", &webhooks);
    object.set("channels", &webhooks);
    Ok(object.into())
}

/// With what is only shown once: a code for whoever may write to it, and the
/// key of a new webhook.
fn made(made: &Made) -> Object {
    let mut object = Object::default();
    object.set("channel", &made.channel);
    if let Some(pair) = &made.pair {
        object.set("pair", pair);
    }
    if let Some(secret) = &made.secret {
        object.set("webhook", &made.channel);
        object.set("secret", secret);
    }
    object
}

async fn add_to(
    own: &Notifications,
    by: &Principal,
    call: &mut Call,
    service: Option<&str>,
) -> Result<Answer, Error> {
    let mut input = ChannelInput::default();
    call.json(&mut input).await?;
    let channel = own.add(by, input, service).await.map_err(refused)?;
    Ok(made(&channel).into())
}

async fn add(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    add_to(own, by, call, None).await
}

async fn add_webhook(
    own: &Notifications,
    by: &Principal,
    call: &mut Call,
) -> Result<Answer, Error> {
    add_to(own, by, call, WEBHOOK).await
}

async fn change(
    own: &Notifications,
    by: &Principal,
    call: &mut Call,
    service: Option<&str>,
) -> Result<Answer, Error> {
    let mut input = ChannelInput::default();
    if let Err(error) = call.json(&mut input).await {
        // Whether there is such a channel counts more
        let channel = own.check(by, call.param("id"), service).await;
        return Err(channel.err().map_or(error, refused));
    }
    let changed = own.change(by, call.param("id"), service, input).await;
    Ok(made(&changed.map_err(refused)?).into())
}

async fn edit(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    change(own, by, call, None).await
}

async fn edit_webhook(
    own: &Notifications,
    by: &Principal,
    call: &mut Call,
) -> Result<Answer, Error> {
    change(own, by, call, WEBHOOK).await
}

async fn remove(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let removed = own.remove(by, call.param("id"), None).await;
    removed.map(|()| Answer::ok()).map_err(refused)
}

async fn remove_webhook(
    own: &Notifications,
    by: &Principal,
    call: &mut Call,
) -> Result<Answer, Error> {
    let removed = own.remove(by, call.param("id"), WEBHOOK).await;
    removed.map(|()| Answer::ok()).map_err(refused)
}

/// What went wrong is in the answer; the request itself did work.
fn tried(tested: Result<Option<String>, Refused>, call: &Call) -> Result<Answer, Error> {
    let error = tested.map_err(refused)?;
    let mut object = Object::default();
    object.set("ok", &error.is_none());
    object.set("error", &call.say(error.as_deref().unwrap_or_default()));
    Ok(object.into())
}

async fn test(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    tried(own.test(by, call.param("id"), None).await, call)
}

async fn test_webhook(
    own: &Notifications,
    by: &Principal,
    call: &mut Call,
) -> Result<Answer, Error> {
    tried(own.test(by, call.param("id"), WEBHOOK).await, call)
}

async fn sent(
    own: &Notifications,
    by: &Principal,
    call: &Call,
    service: Option<&str>,
) -> Result<Answer, Error> {
    let rows = own.deliveries(by, call.param("id"), service).await;
    let mut rows = rows.map_err(refused)?;
    for row in &mut rows {
        row.error = call.say(&row.error).into_owned();
    }
    Ok(answer("deliveries", &rows))
}

async fn deliveries(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    sent(own, by, call, None).await
}

async fn webhook_deliveries(
    own: &Notifications,
    by: &Principal,
    call: &mut Call,
) -> Result<Answer, Error> {
    sent(own, by, call, WEBHOOK).await
}

#[derive(Default)]
struct Wanted {
    scopes: Vec<String>,
}

json_fields!(Wanted { scopes });

async fn pair(own: &Notifications, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut wanted = Wanted::default();
    // Without any that can be read it is the usual ones
    let _ = call.json(&mut wanted).await;
    let pair = own.pair(&by, call.param("id"), &wanted.scopes).await;
    Ok(Answer::json(&pair.map_err(refused)?))
}

async fn links(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let links = own.links(by, call.param("id")).await.map_err(refused)?;
    Ok(answer("links", &links))
}

async fn unlink(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let (channel, user) = (call.param("id"), call.param("chat_user"));
    let removed = own.unlink(by, channel, user).await;
    removed.map(|()| Answer::ok()).map_err(refused)
}

async fn chat_links(
    own: &Notifications,
    by: AdminSession<'_>,
    _: &mut Call,
) -> Result<Answer, Error> {
    in_person(by)?;
    let links = own.chat_links(by.into()).await.map_err(refused)?;
    Ok(answer("links", &links))
}

async fn adapters(own: &Notifications, _: &Principal, _: &mut Call) -> Result<Answer, Error> {
    Ok(answer("adapters", &own.adapters().await.map_err(refused)?))
}

#[derive(Default)]
struct Described {
    /// The description itself, or a text with it.
    manifest: Any,
}

json_fields!(Described { manifest });

/// An adapter, as whoever adds it is told.
#[derive(Serialize)]
struct Known<'a> {
    fields: &'a Option<Vec<Field<String>>>,
    id: &'a str,
    title: &'a str,
}

async fn add_adapter(own: &Notifications, by: Admin<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut described = Described::default();
    call.json(&mut described).await?;
    let manifest = described.manifest.value();
    let text = match manifest.as_str() {
        Some(text) => text.into_owned(),
        None if manifest.is_null() => String::new(),
        None => manifest.to_string(),
    };
    let adapter = own.add_adapter(by, text.as_bytes()).await;
    let adapter = adapter.map_err(refused)?;
    let known = Known {
        fields: &adapter.fields,
        id: &adapter.id,
        title: &adapter.title,
    };
    Ok(answer("adapter", &known))
}

async fn remove_adapter(
    own: &Notifications,
    by: Admin<'_>,
    call: &mut Call,
) -> Result<Answer, Error> {
    let removed = own.remove_adapter(by, call.param("id")).await;
    removed.map(|()| Answer::ok()).map_err(refused)
}

#[derive(Default)]
struct Command {
    text: String,
    locale: String,
}

json_fields!(Command { text, locale });

async fn command(own: &Notifications, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let mut command = Command::default();
    call.json(&mut command).await?;
    if command.text.trim().is_empty() {
        return Err(Error::new(400, "bad_request", "text is required"));
    }
    // Without either it is the language of the account, not English
    let is_a_page = !call.header(&PAGE_LANGUAGE).is_empty();
    let language = Language::of_tag(&command.locale).or(is_a_page.then(|| call.language()));
    Ok(Answer::json(
        &own.command(by, language, &command.text).await,
    ))
}

/// LINE cannot sign in: it is known by its signature.
async fn line(own: &Notifications, (): (), call: &mut Call) -> Result<Answer, Error> {
    let body = call.bytes(LINE_LIMIT).await;
    let body = body.map_err(|_| Error::new(400, "bad_request", "bad body"))?;
    let signature = call.header(&LINE_SIGNATURE);
    match own.hear_line(call.param("id"), &signature, &body).await {
        Ok(Ok(())) => Ok(Answer::ok()),
        Ok(Err(Unheard::NoChannel)) => Err(Error::not_found("not found")),
        Ok(Err(Unheard::BadSignature)) => {
            Err(Error::new(401, "bad_signature", "signature mismatch"))
        }
        Err(error) => {
            log!("notify: the database: {error}");
            Err(Error::internal())
        }
    }
}

/// Adds what somebody writes to a chat.
pub struct Chats(pub Arc<Backend>);

impl Chats {
    /// What is chosen in a chat is nothing. A token that is limited to folders
    /// gets the first of them.
    fn choices(by: &Principal) -> Choices {
        Choices {
            who: who(by),
            folder: by.folders().first().cloned().unwrap_or_default(),
            auto_remove: "default".to_owned(),
            // Whatever is no token talks like one, a page that sends commands too
            caller: by
                .token()
                .map_or_else(|| "Chat".to_owned(), |_| by.caller()),
            ..Choices::default()
        }
    }
}

impl Downloads for Chats {
    fn add(&self, by: &Principal, links: Vec<String>) -> Adding<Option<Vec<LinkOutcome>>> {
        let (backend, by, choices) = (self.0.clone(), by.clone(), Chats::choices(by));
        Box::pin(async move {
            check_folders(&backend, &by, &choices).await.ok()?;
            Some(backend.downloads.adder.add(links, choices).await)
        })
    }

    fn add_torrent(&self, by: &Principal, torrent: Torrent) -> Adding<Result<Added, NotAdded>> {
        let (backend, choices) = (self.0.clone(), Chats::choices(by));
        Box::pin(async move { backend.downloads.adder.add_torrent(torrent, &choices).await })
    }
}
