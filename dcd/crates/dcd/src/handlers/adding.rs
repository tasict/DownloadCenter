//! Adding tasks, and what the add window asks before.

use std::collections::BTreeMap;
use std::sync::Arc;

use dcd_api::{Answer, Api, Call, Error, Form, Object, routes};
use dcd_auth::Principal;
use dcd_compat::json::Any;
use dcd_compat::json_fields;
use dcd_compat::number::truncate;
use dcd_core::{AccountChoice, Added, Asked, Choices, Error as CoreError, Refused, Way};
use dcd_torrent::{InvalidTorrent, Torrent};
use serde::Serialize;

use super::{Backend, looking, may_use, who};

/// The most links in one request.
const LINKS: usize = 500;
/// The most that is read of a `.torrent` file. A larger one ends in the middle.
const TORRENT: u64 = 16 << 20;

pub fn serve(api: &mut Api, backend: &Arc<Backend>) {
    api.serve(routes::ADD_TASKS, backend, add);
    api.serve(routes::ADD_TORRENTS, backend, add_torrents);
    api.serve(routes::CHECK_TASKS, backend, check);
    api.serve(routes::PROBE, backend, probe);
    api.serve(routes::EXTRACT_LINKS, backend, extract);
}

fn bad_request(message: &'static str) -> Error {
    Error::new(400, "bad_request", message)
}

#[derive(Default)]
struct New {
    source: String,
    sources: Vec<String>,
    folder: Option<String>,
    move_to: Option<String>,
    /// `all`, or the indices of the files.
    files: Any,
    auto_remove: Option<String>,
    start: Option<bool>,
    account: Option<Account>,
    content_of: String,
    headers: Vec<String>,
    name: String,
    proxy: String,
    skip_cert_check: Option<bool>,
}

json_fields!(New {
    source,
    sources,
    folder,
    move_to,
    files,
    auto_remove,
    start,
    account,
    content_of,
    headers,
    name,
    proxy,
    skip_cert_check,
});

#[derive(Default)]
struct Account {
    mode: String,
    id: String,
    user: String,
    password: String,
}

json_fields!(Account { mode, id, user, password => "pass" });

impl New {
    fn choices(self, by: &Principal) -> Choices {
        let account = self.account.unwrap_or_default();
        let files = self.files.value().items();
        let files = files.map(|files| files.filter_map(|file| file.as_f64()).map(truncate));
        Choices {
            who: who(by),
            folder: self.folder.unwrap_or_default(),
            move_to: self.move_to,
            files: files.map(Vec::from_iter),
            auto_remove: self.auto_remove.unwrap_or_else(|| "default".to_owned()),
            account: AccountChoice {
                mode: account.mode,
                id: account.id,
                user: account.user,
                password: account.password,
            },
            paused: self.start == Some(false),
            caller: by.caller(),
            headers: match by.is_admin() {
                true => self.headers,
                false => Vec::new(),
            },
            name: file_name(&self.name),
            content_of: self.content_of,
            proxy: self.proxy,
            skip_cert_check: self.skip_cert_check == Some(true),
        }
    }
}

/// The name of one file, whatever was typed.
fn file_name(name: &str) -> String {
    match name.replace('/', "_").trim() {
        "." | ".." => String::new(),
        name => name.to_owned(),
    }
}

/// What a token is limited to counts for the folders of the settings as well.
pub(super) async fn check_folders(
    own: &Backend,
    by: &Principal,
    choices: &Choices,
) -> Result<(), Error> {
    if by.folders().is_empty() {
        return Ok(());
    }
    let settings = own.snapshot().settings.clone();
    let folder = match choices.folder.as_str() {
        "" => settings.temp_dir.clone(),
        folder => folder.to_owned(),
    };
    let move_to = choices.move_to.clone();
    let move_to = move_to.unwrap_or_else(|| settings.move_dir.clone());
    let (files, by) = (own.files().clone(), by.clone());
    let look = move || {
        let may_use = |shown: &String| {
            let folder = files.find_folder(by.user(), shown);
            shown.is_empty() || folder.is_some_and(|folder| may_use(&files, &by, &folder))
        };
        [folder, move_to].iter().all(may_use)
    };
    match looking(look).await? {
        true => Ok(()),
        false => {
            let message = "The token may not use this folder";
            Err(Error::new(403, "folder_not_allowed", message))
        }
    }
}

/// What became of one source.
#[derive(Serialize)]
struct Outcome {
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    merged: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    duplicate: bool,
    /// The code and the message.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<BTreeMap<&'static str, String>>,
    #[serde(skip)]
    status: u16,
}

impl Outcome {
    fn new(source: String, result: Result<Added, Refused>, call: &Call) -> Outcome {
        let (task, merged, error) = match result {
            Ok(Added { id, name, merged }) => (Some((id, name)), merged, None),
            Err(Refused { error, task }) => (task, false, Some(error)),
        };
        let (id, name) = task.unzip();
        Outcome {
            source,
            id,
            name,
            merged,
            duplicate: matches!(error, Some(CoreError::Duplicate)),
            status: error.as_ref().map_or(200, |error| error.status()),
            error: error.map(|error| {
                let message = call.say(&error.to_string()).into_owned();
                BTreeMap::from([("code", error.code().to_owned()), ("message", message)])
            }),
        }
    }
}

/// The answer about one source has its outcome at the top as well, and its
/// status when it was refused.
fn answer(outcomes: &[Outcome]) -> Answer {
    let mut object = Object::default();
    if let [only] = outcomes {
        if let Some(error) = &only.error {
            object.set("error", error);
            if let Some(id) = &only.id {
                object.set("id", id);
            }
            return Answer::from(object).with_status(only.status);
        }
        object.set("id", &only.id);
        object.set("name", &only.name);
        object.set("merged", &only.merged);
    }
    object.set("results", outcomes);
    object.into()
}

async fn add(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let mut new = New::default();
    call.json(&mut new).await?;
    let mut links = std::mem::take(&mut new.sources);
    if !new.source.is_empty() {
        links.insert(0, std::mem::take(&mut new.source));
    }
    if links.is_empty() {
        return Err(bad_request("No links to add"));
    }
    if links.len() > LINKS {
        return Err(bad_request("Up to 500 links at a time"));
    }
    let choices = new.choices(by);
    check_folders(own, by, &choices).await?;
    let outcomes = own.downloads.adder.add(links, choices).await;
    let outcomes = outcomes.into_iter();
    let outcomes = outcomes.map(|one| Outcome::new(one.source, one.result, call));
    Ok(answer(&Vec::from_iter(outcomes)))
}

fn may_add_torrents(by: &Principal) -> Result<(), Error> {
    match by.may_add_from("torrent") {
        true => Ok(()),
        false => Err(CoreError::NotForToken(Way::Torrent).into()),
    }
}

async fn add_torrents(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    may_add_torrents(by)?;
    let form = call.form().await?;
    let field = |name| form.field(name).map(str::to_owned);
    let new = New {
        folder: field("folder"),
        move_to: field("move_to"),
        auto_remove: field("auto_remove"),
        start: form
            .field("start")
            .map(|start| !matches!(start, "false" | "0")),
        content_of: field("content_of").unwrap_or_default(),
        ..New::default()
    };
    let mut choices = new.choices(by);
    let files = form
        .field("files")
        .filter(|files| !matches!(*files, "" | "all"));
    let index = |index: &str| index.trim().parse().ok();
    choices.files = files.map(|files| files.split(',').filter_map(index).collect());
    check_folders(own, by, &choices).await?;
    if form.files().next().is_none() {
        return Err(bad_request("No .torrent file received"));
    }
    let mut outcomes = Vec::new();
    for upload in form.files() {
        let content = upload.read(TORRENT).await.map_err(|_| Error::internal())?;
        let result = match parse(content).await? {
            Ok(torrent) => own.downloads.adder.add_torrent(torrent, &choices).await,
            Err(InvalidTorrent) => Err(CoreError::BadTorrent.into()),
        };
        outcomes.push(Outcome::new(upload.name.clone(), result, call));
    }
    Ok(answer(&outcomes))
}

/// A large one takes a while.
async fn parse(content: Vec<u8>) -> Result<Result<Torrent, InvalidTorrent>, Error> {
    looking(move || Torrent::parse(content)).await
}

#[derive(Default)]
struct ToCheck {
    sources: Vec<String>,
    folder: String,
}

json_fields!(ToCheck { sources, folder });

/// Whether sources are in the list, or their files in the folder, already.
async fn check(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let (mut asked, folder) = if call.is_form() {
        may_add_torrents(by)?;
        let form = call.form().await?;
        let mut asked = Vec::new();
        for upload in form.files() {
            let content = upload.read(TORRENT).await.map_err(|_| Error::internal())?;
            asked.push(Asked::File(upload.name.clone(), content));
        }
        (asked, form.field("folder").unwrap_or_default().to_owned())
    } else {
        let mut check = ToCheck::default();
        call.json(&mut check).await?;
        let links = check.sources.iter().map(|link| link.trim().to_owned());
        (links.map(Asked::Link).collect(), check.folder)
    };
    let mut object = Object::default();
    if asked.is_empty() {
        object.set("items", &());
        return Ok(object.into());
    }
    let folder = own.folder_to_look_at(by, folder).await?;
    let asked = std::mem::take(&mut asked);
    let adder = &own.downloads.adder;
    let who = who(by);
    let mut checked = adder.check(asked, &who, folder.as_deref()).await?;
    if by.is_agent() {
        adder.mark_internal(&mut checked, &who).await;
    }
    object.set("items", &checked);
    Ok(object.into())
}

impl Backend {
    /// The folder, unless the token of the caller is limited to others.
    async fn folder_to_look_at(
        &self,
        by: &Principal,
        folder: String,
    ) -> Result<Option<String>, Error> {
        if by.folders().is_empty() {
            return Ok(Some(folder));
        }
        let shown = match folder.as_str() {
            "" => self.snapshot().settings.temp_dir.clone(),
            folder => folder.to_owned(),
        };
        let (files, by) = (self.files().clone(), by.clone());
        let look = move || {
            let found = files.find_folder(by.user(), &shown);
            found.is_some_and(|found| may_use(&files, &by, &found))
        };
        Ok(looking(look).await?.then_some(folder))
    }

    /// The free bytes where a torrent with these folders goes, -1 when nobody
    /// can tell or the caller is not to know.
    async fn free_for(
        &self,
        by: &Principal,
        folder: &str,
        move_to: Option<&str>,
    ) -> Result<i64, Error> {
        for folder in [Some(folder), move_to].into_iter().flatten() {
            let folder = folder.to_owned();
            if self.folder_to_look_at(by, folder).await?.is_none() {
                return Ok(-1);
            }
        }
        let adder = &self.downloads.adder;
        let free = adder.free_space(&who(by), folder, move_to).await?;
        Ok(free.unwrap_or(-1))
    }
}

#[derive(Default)]
struct Probe {
    magnet: String,
    cancel: bool,
    folder: String,
    move_to: Option<String>,
}

json_fields!(Probe {
    magnet,
    cancel,
    folder,
    move_to
});

/// What is in a `.torrent` file or behind a magnet link. That takes a while, so
/// the page asks until it is there.
async fn probe(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    if call.is_form() {
        may_add_torrents(by)?;
        let form = call.form().await?;
        return probe_file(own, by, &form).await;
    }
    let mut probe = Probe::default();
    call.json(&mut probe).await?;
    let adder = &own.downloads.adder;
    if probe.cancel {
        adder.end_look_up(&probe.magnet, &who(by));
        return Ok(Answer::ok());
    }
    let looked = adder.look_up(&probe.magnet, &who(by)).await?;
    let mut object = Object::default();
    object.set("infohash", &looked.info_hash);
    let Some(torrent) = looked.torrent else {
        object.set("state", "pending");
        return Ok(object.into());
    };
    let free = own.free_for(by, &probe.folder, probe.move_to.as_deref());
    ready(&mut object, torrent, free.await?).await?;
    Ok(object.into())
}

async fn probe_file(own: &Backend, by: &Principal, form: &Form) -> Result<Answer, Error> {
    let upload = form.files().next();
    let upload = upload.ok_or_else(|| bad_request("No .torrent file received"))?;
    let content = upload.read(TORRENT).await.map_err(|_| Error::internal())?;
    let torrent = parse(content).await?;
    let torrent = torrent.map_err(|InvalidTorrent| CoreError::BadTorrent)?;
    let mut object = Object::default();
    object.set("infohash", torrent.info_hash());
    let folder = form.field("folder").unwrap_or_default();
    let free = own.free_for(by, folder, form.field("move_to")).await?;
    ready(&mut object, torrent, free).await?;
    Ok(object.into())
}

/// A torrent as the add window shows it.
#[derive(Serialize)]
struct Contents<'a> {
    comment: &'a str,
    files: Vec<Part>,
    infohash: &'a str,
    is_folder: bool,
    name: &'a str,
    private: bool,
    size: i64,
    trackers: usize,
}

#[derive(Serialize)]
struct Part {
    index: i64,
    path: String,
    size: i64,
}

async fn ready(object: &mut Object, torrent: Torrent, free: i64) -> Result<(), Error> {
    let mut with = std::mem::take(object);
    let make = move || {
        let files = torrent.files().filter(|file| !file.is_padding);
        let part = |file: dcd_torrent::File<'_>| Part {
            index: file.index as i64,
            path: file.path(),
            size: file.size,
        };
        with.set("state", "ready");
        with.set("free", &free);
        with.set(
            "torrent",
            &Contents {
                comment: torrent.comment(),
                files: files.map(part).collect(),
                infohash: torrent.info_hash(),
                is_folder: torrent.is_folder(),
                name: torrent.name(),
                private: torrent.is_private(),
                size: torrent.size(),
                trackers: torrent.trackers().len(),
            },
        );
        with
    };
    *object = looking(make).await?;
    Ok(())
}

#[derive(Default)]
struct Extract {
    text: String,
    url: String,
}

json_fields!(Extract { text, url });

/// The links in a text, or those to files in a web page.
async fn extract(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let mut extract = Extract::default();
    call.json(&mut extract).await?;
    let adder = &own.downloads.adder;
    let mut object = Object::default();
    if extract.url.is_empty() {
        object.set("links", &adder.links_in_text(&extract.text).await?);
        return Ok(object.into());
    }
    let found = adder.links_in_page(&extract.url, &who(by)).await;
    let (links, page) =
        found.map_err(|error| Error::new(error.status(), error.code(), error.to_string()))?;
    object.set("links", &links);
    object.set("page", &page);
    Ok(object.into())
}
