//! The tasks: the list, the details of one, and what is done to them.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use dcd_api::{Answer, Api, Call, Error, Object, disposition, routes};
use dcd_auth::{Principal, Scope, Session};
use dcd_compat::json::Any;
use dcd_compat::json_fields;
use dcd_compat::number::truncate;
use dcd_compat::text::lower;
use dcd_core::{
    Answer as Outcome, Command, Files, Kind, Moved, Near, NoSearch, Place, Snapshot, State, Task,
    TaskAnswer, anchor, ranks, sort,
};
use dcd_i18n::{Language, translate};
use dcd_logs::log;
use dcd_net::TrackerProblem;
use dcd_store::{FileRow, LogRow};
use dcd_torrent::link;
use dcd_trackers::check;
use http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use serde::Serialize;
use tokio::task::JoinSet;

use super::{Backend, looking, number, owner_of};

/// So many lines of its log are in the details of a task, and so many are there
/// for whoever asks for the log.
const LOG_IN_DETAILS: usize = 50;
const LOG: usize = 200;
/// The most tasks in one answer.
const PAGE: usize = 1000;
/// The most trackers in one request.
const TRACKERS: usize = 200;

pub fn serve(api: &mut Api, backend: &Arc<Backend>) {
    api.serve(routes::TASKS, backend, list);
    api.serve(routes::TASK, backend, details);
    api.serve(routes::EDIT_TASK, backend, edit);
    api.serve(routes::REMOVE_TASK, backend, remove);
    api.serve(routes::UNDO_REMOVE, backend, undo);
    api.serve(routes::PAUSE, backend, pause);
    api.serve(routes::RESUME, backend, resume);
    api.serve(routes::RETRY, backend, retry);
    api.serve(routes::BULK, backend, bulk);
    api.serve(routes::TASK_FILES, backend, files);
    api.serve(routes::TASK_PEERS, backend, peers);
    api.serve(routes::TASK_FOLDER, backend, folder);
    api.serve(routes::TASK_LOG, backend, task_log);
    api.serve(routes::TASK_TORRENT, backend, torrent);
    api.serve(routes::ADD_TRACKERS, backend, add_trackers);
    api.serve(routes::FIND_PEERS, backend, find_peers);
    api.serve(routes::HISTORY, backend, history);
}

/// How a caller sees tasks: folders by its account, messages in its language.
#[derive(Clone)]
pub struct View {
    files: Files,
    user: String,
    language: Language,
}

impl View {
    fn new(own: &Backend, by: &Principal, call: &Call) -> View {
        View::of(own.files().clone(), by.user(), call.language())
    }

    pub fn of(files: Files, user: &str, language: Language) -> View {
        View {
            files,
            user: user.to_owned(),
            language,
        }
    }

    /// Whether both show the same of the same task.
    pub fn is_like(&self, other: &View) -> bool {
        (&self.user, self.language) == (&other.user, other.language)
            && self.files.shows_like(&other.files)
    }

    /// Looks up the shared folders once for all that it shows from now on.
    fn at_this_moment(self) -> View {
        View {
            files: self.files.at_this_moment(),
            ..self
        }
    }

    fn folder(&self, path: &str) -> String {
        self.files.shown_folder(&self.user, Path::new(path))
    }

    /// It may look at the disks.
    pub fn task<'a>(&self, task: &'a Task) -> TaskAnswer<'a> {
        let mut answer = task.answer(|path| self.folder(path));
        if let Some(error) = &mut answer.error {
            let message = std::mem::take(&mut error.message);
            error.message = match message {
                Cow::Borrowed(message) => translate(self.language, message),
                message => message,
            };
        }
        answer
    }
}

/// `null` rather than an empty list, as it has always been.
fn some<T>(list: &[T]) -> Option<&[T]> {
    (!list.is_empty()).then_some(list)
}

async fn list(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    own.handle().look();
    let asked = |name| call.query(name).into_owned();
    let (state, kind, owner) = (asked("state"), asked("kind"), asked("owner"));
    let (by_field, order) = (asked("sort"), asked("order"));
    let (after, text) = (asked("after"), lower(&asked("q")));
    let limit = usize::try_from(number(&asked("limit"))).unwrap_or(0);
    let limit = if (1..=PAGE).contains(&limit) {
        limit
    } else {
        PAGE
    };

    let (snapshot, view, by) = (own.snapshot(), View::new(own, by, call), by.clone());
    let (wishes, lists) = (call.wishes(), own.lists.clone());
    let make = move || {
        let queue = snapshot.queue();
        let mut counts = BTreeMap::from(
            [
                "all",
                "downloading",
                "waiting",
                "paused",
                "seeding",
                "done",
                "error",
            ]
            .map(|name| (name, 0)),
        );
        let (mut down, mut up) = (0, 0);
        let mut tasks = Vec::new();
        for task in &queue {
            if !by.sees_owner(&task.owner) || !(owner.is_empty() || task.owner == owner) {
                continue;
            }
            let group = task.group();
            *counts.entry("all").or_default() += 1;
            *counts.entry(group).or_default() += 1;
            down += task.live.down_rate;
            up += task.live.up_rate;
            let is_state =
                matches!(&*state, "" | "all") || group == state || task.state.name() == state;
            let is_kind = matches!(&*kind, "" | "all")
                || task.public_kind() == kind
                || task.kind.name() == kind;
            if is_state && is_kind && has_text(task, &text) {
                tasks.push(*task);
            }
        }
        sort(&mut tasks, &by_field, &order);
        // The page after the one that ended with this task
        let begin = tasks
            .iter()
            .position(|task| !after.is_empty() && task.hash == after);
        let mut tasks = tasks.split_off(begin.map_or(0, |at| at + 1));
        let next = tasks.get(limit).and_then(|_| tasks.get(limit - 1));
        let next = next.map_or("", |task| &task.hash);
        tasks.truncate(limit);

        let ranks = ranks(&queue);
        let mut list = lists.take(view.at_this_moment());
        let mut shown = vec![b'['];
        for task in &tasks {
            // The list is made of what the snapshot has
            let Some(task) = snapshot.task(&task.hash) else {
                continue;
            };
            if shown.len() > 1 {
                shown.push(b',');
            }
            let rank = ranks.get(&task.hash).copied().unwrap_or(0);
            list.write(&mut shown, task, rank)?;
        }
        shown.push(b']');
        list.tidy(|hash| snapshot.task(hash));
        lists.keep(list);
        let mut object = Object::default();
        object.set_text("tasks", shown);
        object.set("next", next);
        object.set("counts", &counts);
        object.set("down_rate", &down);
        object.set("up_rate", &up);
        Ok(wishes.shape(object))
    };
    looking(make).await?
}

/// Whether a text is in the name or the source of a task, as they are shown.
fn has_text(task: &Task, text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    lower(&format!("{} {}", task.name, task.shown_source())).contains(text)
}

/// Another torrent of a task.
#[derive(Serialize)]
struct Source {
    hash: String,
    kind: String,
    source: String,
    name: String,
    active: bool,
    added_at: i64,
}

#[derive(Serialize)]
struct Line {
    time: i64,
    msg: String,
}

fn lines(rows: Vec<LogRow>, language: Language) -> Option<Vec<Line>> {
    let line = |row: LogRow| Line {
        time: row.time,
        msg: translate(language, &row.msg).into_owned(),
    };
    (!rows.is_empty()).then(|| rows.into_iter().map(line).collect())
}

async fn details(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    own.handle().look();
    let hash = task.hash.clone();
    let read = own.store.read(move |db| {
        let sources = db.sources(&hash)?;
        Ok((sources, db.task_log(&hash, LOG_IN_DETAILS)?))
    });
    let (sources, log) = read.await?;
    let source = |row: dcd_store::SourceRow| Source {
        hash: row.source_hash,
        kind: row.kind,
        // Without a password, like that of the task
        source: link::display(&row.source),
        name: row.name,
        active: row.active,
        added_at: row.added_at,
    };
    let sources = Vec::from_iter(sources.into_iter().map(source));
    let mut object = Object::default();
    object.set("sources", &some(&sources));
    object.set("log", &lines(log, call.language()));
    object.set("trackers", &some(&task.options.trackers));
    object.set("public_trackers", &some(&task.options.public_trackers));
    if task.kind == Kind::Bt
        && let Ok(health) = own.handle().health(&task.hash).await
    {
        object.set("health", &health);
    }

    let snapshot = own.snapshot();
    let is_admins = own.qts.is_admin(&task.owner);
    let diag_code = match by.admin_in_person() {
        Some(_) => own.logs.diagnostics.code(&task.hash),
        None => String::new(),
    };
    let public = match task.kind {
        Kind::Bt => own.trackers.current(),
        _ => Vec::new(),
    };
    let view = View::new(own, by, call);
    let make = move || {
        let mut answer = view.task(&task).with_pieces(&task);
        answer.diag_code = diag_code;
        answer.queue_rank = snapshot.rank(&task.hash);
        // The engine knows it of a magnet whose list of files has arrived
        let says = snapshot.facts(&task.hash);
        answer.private = task.live.private || says.is_some_and(|facts| facts.private);
        if let Some(info) = snapshot.tracker_info(&task.hash, &public) {
            answer.tracker_count = Some(info.count as i64);
            answer.public_missing = Some(info.public_missing as i64);
        }
        if task.kind != Kind::Bt {
            let choice = &task.options.proxy;
            let link = task.proxy_link().as_bytes();
            match snapshot.proxies.choose(choice, link, is_admins) {
                Ok(proxy) => {
                    answer.proxy_name = proxy.map(|p| p.name.clone()).unwrap_or_default();
                }
                Err(problem) => {
                    // English, as it has always been
                    answer.proxy_error = problem.to_string();
                }
            }
        }
        object.set("task", &answer);
        object
    };
    Ok(looking(make).await?.into())
}

/// What a change is answered with: the task as it is now, if it is still in the
/// list.
async fn changed(own: &Backend, by: &Principal, call: &Call, hash: &str) -> Result<Object, Error> {
    let task = own.snapshot().task(hash).cloned();
    let view = View::new(own, by, call);
    let make = move || {
        let mut object = Object::default();
        object.set("ok", &true);
        if let Some(task) = task {
            object.set("task", &view.task(&task));
        }
        object
    };
    looking(make).await
}

async fn command(
    own: &Backend,
    by: &Principal,
    call: &Call,
    task: &Task,
    command: Command,
) -> Result<Answer, Error> {
    own.handle().command(&task.hash, command).await?;
    Ok(changed(own, by, call, &task.hash).await?.into())
}

fn user() -> String {
    "user".to_owned()
}

#[derive(Default)]
struct PauseFor {
    minutes: i64,
}

json_fields!(PauseFor { minutes });

async fn pause(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let mut pause = PauseFor::default();
    // What cannot be read is a pause without an end
    let _ = call.json(&mut pause).await;
    let pause = Command::Pause {
        minutes: pause.minutes,
        by: user(),
    };
    command(own, by, call, &task, pause).await
}

async fn resume(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    command(own, by, call, &task, Command::Resume { by: user() }).await
}

async fn retry(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    command(own, by, call, &task, Command::Retry).await
}

async fn remove(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let delete_data = matches!(&*call.query("delete_files"), "true" | "1");
    if delete_data && !by.can(Scope::FilesDelete) {
        let message = "Deleting data needs the files:delete scope";
        return Err(Error::new(403, "insufficient_scope", message));
    }
    let remove = Command::Remove { delete_data };
    let handle = own.handle();
    handle.command(&task.hash, remove).await?;
    // Whoever looks at the folder now finds nothing of it any more
    handle.gone(&task.hash).await;
    Ok(Answer::ok())
}

async fn undo(own: &Backend, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let owner = (!by.is_admin()).then(|| by.user());
    match own.handle().undo(call.param("id"), owner).await {
        Ok(()) => Ok(Answer::ok()),
        Err(dcd_core::Error::NotFound) => Err(Error::not_found("This cannot be undone")),
        Err(error) => Err(error.into()),
    }
}

async fn history(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let limit = number(&call.query("limit"));
    let tasks = own.handle().history(owner_of(by), limit).await?;
    let (view, wishes) = (View::new(own, by, call), call.wishes());
    let make = move || {
        let view = view.at_this_moment();
        let mut object = Object::default();
        let tasks = Vec::from_iter(tasks.iter().map(|task| view.task(task)));
        object.set("tasks", &tasks);
        wishes.shape(object)
    };
    looking(make).await
}

#[derive(Serialize)]
struct File<'a> {
    index: i64,
    path: &'a str,
    size: i64,
    done: i64,
    priority: i64,
}

async fn files(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let rows = own.handle().files(&task.hash).await?;
    let files = rows.iter().map(|row| File {
        index: row.index,
        path: &row.path,
        size: row.size,
        done: row.done,
        priority: row.priority,
    });
    let mut object = Object::default();
    object.set("files", &Vec::from_iter(files));
    Ok(object.into())
}

/// With the rates of the task, so that the chart has both of the same moment.
async fn peers(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    own.handle().look();
    // `null` when nobody can say
    let peers = own.handle().peers(&task.hash).await.ok();
    let mut object = Object::default();
    object.set("peers", &peers);
    object.set("down_rate", &task.live.down_rate);
    object.set("up_rate", &task.live.up_rate);
    Ok(object.into())
}

/// Where the data is right now, for "open folder".
async fn folder(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let (files, user) = (own.files().clone(), by.user().to_owned());
    let look = move || {
        let shown = files.folder_of(&task);
        (files.shown_folder(&user, &shown.folder), shown.file)
    };
    let (path, file) = looking(look).await?;
    let mut object = Object::default();
    object.set("path", &path);
    object.set("file", &file.unwrap_or_default());
    Ok(object.into())
}

async fn task_log(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let hash = task.hash.clone();
    let rows = own.store.read(move |db| db.task_log(&hash, LOG)).await?;
    let mut object = Object::default();
    object.set("log", &lines(rows, call.language()));
    Ok(object.into())
}

async fn torrent(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let torrents = own.handle().torrents().clone();
    let hash = task.hash.clone();
    let content = looking(move || torrents.read(&hash)).await?;
    let content = content.unwrap_or_else(|error| {
        log!("api: a torrent file cannot be read: {error}");
        None
    });
    let content = content.ok_or_else(|| Error::not_found("This task has no .torrent file"))?;
    let name = format!("{}.torrent", task.name);
    Ok(Answer::bytes(content)
        .with_header(CONTENT_TYPE, "application/x-bittorrent")
        .with_header(CONTENT_DISPOSITION, &disposition("attachment", &name)))
}

#[derive(Default)]
struct NewTrackers {
    trackers: Vec<String>,
    public: bool,
}

json_fields!(NewTrackers { trackers, public });

async fn add_trackers(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let mut new = NewTrackers::default();
    call.json(&mut new).await?;
    let bad_request = |message| Err(Error::new(400, "bad_request", message));
    if new.trackers.len() > TRACKERS {
        return bad_request("Up to 200 trackers at a time");
    }
    // Those on the NAS itself only for an administrator in person
    let anywhere = by.admin_in_person().is_some();
    let manual = check(&own.net, new.trackers, anywhere).map_err(|refused| {
        let code = match refused.problem {
            TrackerProblem::Invalid => "tracker_invalid",
            TrackerProblem::NotAllowed => "tracker_not_allowed",
        };
        Error::new(400, code, refused.to_string())
    })?;
    if manual.is_empty() && !new.public {
        return bad_request("No trackers to add");
    }
    let public = match new.public {
        true => own.trackers.current(),
        false => Vec::new(),
    };
    let add = Command::AddTrackers {
        manual,
        public,
        guard: !anywhere,
    };
    let (added, public) = match own.handle().command(&task.hash, add).await? {
        Outcome::Trackers { added, public } => (added, public),
        _ => (0, false),
    };
    let mut object = Object::default();
    object.set("ok", &true);
    object.set("added", &added);
    object.set("public_added", &public);
    Ok(object.into())
}

/// Makes a torrent without a connection look for peers right away.
async fn find_peers(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let outcome = own.handle().command(&task.hash, Command::FindPeers).await?;
    let mut object = Object::default();
    let reason = match outcome {
        Outcome::NoSearch(NoSearch::Connected) => "connected",
        Outcome::NoSearch(NoSearch::NotRunning) => "not_running",
        Outcome::NoSearch(NoSearch::TooSoon(seconds)) => {
            object.set("retry_after", &seconds);
            "too_soon"
        }
        _ => "",
    };
    object.set("refreshed", &reason.is_empty());
    if !reason.is_empty() {
        object.set("reason", reason);
    }
    Ok(object.into())
}

#[derive(Default)]
struct Edit {
    /// A word, a number, or a task to be next to.
    position: Any,
    /// The files to download, or the priority of each.
    files: Any,
    max_down: Option<i64>,
    max_up: Option<i64>,
    sequential: Option<bool>,
    auto_remove: Option<String>,
    proxy: Option<String>,
    skip_cert_check: Option<bool>,
}

json_fields!(Edit {
    position,
    files,
    max_down => "max_download",
    max_up => "max_upload",
    sequential,
    auto_remove,
    proxy,
    skip_cert_check,
});

/// One change after the other, until one is refused.
async fn edit(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    let mut edit = Edit::default();
    call.json(&mut edit).await?;
    let (handle, hash) = (own.handle(), &task.hash);
    let mut moved = None;
    let position = edit.position.value();
    if position.members().is_some() {
        let (id, after) = anchor(&edit.position).ok_or(dcd_core::Error::BadPosition)?;
        let near = Near { anchor: &id, after };
        let names = own.snapshot();
        let done = handle
            .arrange_near(vec![hash.clone()], near, owner_of(by))
            .await?;
        moved = Some((done, names));
    } else if !position.is_null() {
        let place = match position.as_f64() {
            Some(number) => truncate(number).to_string(),
            None => position.as_str().unwrap_or_default().into_owned(),
        };
        handle
            .arrange(hash, Place::parse(&place)?, owner_of(by))
            .await?;
    }
    if !edit.files.value().is_null() {
        let known = handle.files(hash).await?;
        handle
            .set_files(hash, priorities(&edit.files, &known))
            .await?;
    }
    if edit.max_down.is_some() || edit.max_up.is_some() {
        let limits = Command::SetLimits {
            down: edit.max_down.unwrap_or(task.options.max_down),
            up: edit.max_up.unwrap_or(task.options.max_up),
        };
        let _ = handle.command(hash, limits).await;
    }
    let changes = [
        edit.sequential.map(Command::SetSequential),
        edit.auto_remove.map(Command::SetAutoRemove),
        edit.proxy.map(Command::SetProxy),
        edit.skip_cert_check.map(Command::SkipCertificateCheck),
    ];
    for change in changes.into_iter().flatten() {
        handle.command(hash, change).await?;
    }
    let mut object = changed(own, by, call, hash).await?;
    if let Some((moved, names)) = moved {
        set_moved(&mut object, &moved, &names);
    }
    Ok(object.into())
}

/// A list names the files to download, an object the priority of each file it
/// names. Anything else changes nothing.
fn priorities(files: &Any, known: &[FileRow]) -> BTreeMap<i64, i64> {
    let files = files.value();
    if let Some(chosen) = files.items() {
        let none = known.iter().map(|file| (file.index, 0));
        let chosen = chosen.filter_map(|index| Some((truncate(index.as_f64()?), 1)));
        return none.chain(chosen).collect();
    }
    let members = files.members().into_iter().flatten();
    members
        .filter_map(|(index, priority)| Some((index.parse().ok()?, truncate(priority.as_f64()?))))
        .collect()
}

#[derive(Serialize)]
struct Named<'a> {
    id: &'a str,
    name: &'a str,
}

/// The tasks that got a slot by a move, and those that lost theirs.
fn set_moved(object: &mut Object, moved: &Moved, names: &Snapshot) {
    let named = |ids: &[String]| {
        let task = |id: &String| names.task(id).cloned();
        let tasks = Vec::from_iter(ids.iter().filter_map(task));
        serde_json::to_value(Vec::from_iter(tasks.iter().map(|task| Named {
            id: &task.hash,
            name: &task.name,
        })))
        .unwrap_or_default()
    };
    object.set("started", &named(&moved.started));
    object.set("stopped", &named(&moved.stopped));
}

#[derive(Default)]
struct Bulk {
    /// Ids, or `all`.
    ids: Any,
    action: String,
    delete_files: bool,
    minutes: i64,
    /// Of all only those that are done.
    completed: bool,
    before: String,
    after: String,
}

json_fields!(Bulk {
    ids,
    action,
    delete_files,
    minutes,
    completed,
    before,
    after
});

async fn bulk(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let mut bulk = Bulk::default();
    call.json(&mut bulk).await?;
    let action = bulk.action.as_str();
    let actions = [
        "pause",
        "resume",
        "start",
        "retry",
        "remove",
        "top",
        "up",
        "down",
        "bottom",
        "move",
        "add_public_trackers",
    ];
    if !actions.contains(&action) {
        return Err(Error::new(400, "bad_request", "unknown action"));
    }
    let snapshot = own.snapshot();
    let mut ids = chosen(&bulk, &snapshot, by);
    let need = match action {
        "remove" => &[Scope::TasksRemove, Scope::FilesDelete][..],
        _ => &[Scope::TasksControl],
    };
    let need = need.iter().take(1 + usize::from(bulk.delete_files));
    if let Some(scope) = need.into_iter().find(|scope| !by.can(**scope)) {
        let message = format!("The token lacks the scope {scope}");
        return Err(Error::new(403, "insufficient_scope", message));
    }

    let handle = own.handle();
    let mut object = Object::default();
    object.set("ok", &true);
    match action {
        "move" => {
            let (anchor, after) = match (&*bulk.before, &*bulk.after) {
                (before, "") if !before.is_empty() => (before, false),
                ("", after) if !after.is_empty() => (after, true),
                _ => return Err(dcd_core::Error::BadPosition.into()),
            };
            object.set("count", &ids.len());
            let near = Near { anchor, after };
            let moved = handle.arrange_near(ids, near, owner_of(by)).await?;
            set_moved(&mut object, &moved, &snapshot);
        }
        "top" | "up" | "down" | "bottom" => {
            // One after the other, so that they stay in their order
            if action != "up" {
                ids.reverse();
            }
            let place = Place::parse(action)?;
            let mut count = 0;
            for id in &ids {
                let done = handle.arrange(id, place, owner_of(by)).await;
                count += usize::from(done.is_ok());
            }
            object.set("count", &count);
        }
        _ => {
            let public = match action {
                "add_public_trackers" => own.trackers.current(),
                _ => Vec::new(),
            };
            let command = |id: &String| {
                let command = match action {
                    "pause" => Command::Pause {
                        minutes: bulk.minutes,
                        by: user(),
                    },
                    "resume" | "start" => Command::Resume { by: user() },
                    "retry" => Command::Retry,
                    "remove" => Command::Remove {
                        delete_data: bulk.delete_files,
                    },
                    _ => Command::AddTrackers {
                        manual: Vec::new(),
                        public: public.clone(),
                        guard: false,
                    },
                };
                handle.command(id, command)
            };
            let asked = Vec::from_iter(ids.iter().map(command));
            let mut count = 0;
            for answer in asked {
                let done = match answer.await {
                    Ok(Outcome::Trackers { public, .. }) => public,
                    answer => answer.is_ok(),
                };
                count += usize::from(done);
            }
            if action == "remove" {
                let mut gone = JoinSet::new();
                for id in ids.clone() {
                    let handle = handle.clone();
                    gone.spawn(async move { handle.gone(&id).await });
                }
                gone.join_all().await;
            }
            object.set("count", &count);
            if action == "add_public_trackers" {
                object.set("skipped", &(ids.len() - count));
            }
        }
    }
    Ok(object.into())
}

/// The tasks that are meant and that the caller may see.
fn chosen(bulk: &Bulk, snapshot: &Snapshot, by: &Principal) -> Vec<String> {
    let ids = bulk.ids.value();
    if ids.as_str().is_some_and(|ids| ids == "all") {
        let tasks = snapshot.queue().into_iter();
        let is_meant = |task: &&Task| {
            by.sees_owner(&task.owner) && (!bulk.completed || task.state == State::Done)
        };
        return tasks
            .filter(is_meant)
            .map(|task| task.hash.clone())
            .collect();
    }
    let ids = ids.items().into_iter().flatten();
    let ids = ids.filter_map(|id| Some(id.as_str()?.into_owned()));
    ids.filter(|id| {
        snapshot
            .task(id)
            .is_some_and(|task| by.sees_owner(&task.owner))
    })
    .collect()
}
