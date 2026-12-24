//! Collects the names that must not be shown. Everything the database knows
//! counts, of tasks in the history too.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path};

use dcd_compat::url::Url;
use dcd_core::{Proxy, diagnostic_code};
use dcd_qts::{Accounts, Folders};
use dcd_store::{AccountRow, ChannelRow, Db, LinkRow, SourceRow, TaskRow};
use dcd_torrent::{MAX_SIZE, Magnet, Torrent, is_hash};
use serde_json::{Map, Value};

use crate::names::{Names, What};

const LARGEST: u64 = MAX_SIZE as u64;

/// The rows with names in them.
pub(crate) struct Rows {
    tasks: Vec<TaskRow>,
    files: Vec<(String, String)>,
    sources: Vec<SourceRow>,
    accounts: Vec<AccountRow>,
    channels: Vec<ChannelRow>,
    chats: Vec<LinkRow>,
    /// Of those who signed in, and of the tokens and their owners.
    others: Vec<String>,
}

impl Rows {
    pub fn read(db: &Db<'_>) -> Result<Rows, dcd_store::Error> {
        let mut tasks = db.tasks()?;
        tasks.extend(db.removed_tasks(None, usize::MAX)?);
        let channels = db.channels()?;
        let mut chats = Vec::new();
        for channel in &channels {
            chats.extend(db.links(&channel.id)?);
        }
        let mut others: Vec<_> = db.users()?.into_iter().map(|user| user.name).collect();
        for token in db.tokens(None)? {
            others.extend([token.name, token.owner]);
        }
        Ok(Rows {
            tasks,
            files: db.all_files()?,
            sources: db.all_sources()?,
            accounts: db.accounts(None)?,
            channels,
            chats,
            others,
        })
    }

    /// How many tasks of the list are in each state.
    pub fn states(&self) -> BTreeMap<String, usize> {
        let mut states = BTreeMap::new();
        for task in self.tasks.iter().filter(|task| task.removed_at == 0) {
            *states.entry(task.state.clone()).or_default() += 1;
        }
        states
    }
}

/// Where else there are names.
pub(crate) struct Places<'a> {
    pub folders: &'a Folders,
    pub accounts: &'a Accounts,
    pub proxy: &'a Proxy,
    /// With `<hash>.torrent` for each task.
    pub torrents: &'a Path,
    pub key: &'a [u8],
}

pub(crate) fn collect(rows: Rows, places: &Places<'_>) -> Names {
    let mut names = Names::default();
    let mut tasks = HashMap::new();
    for row in &rows.tasks {
        let task = names.task(diagnostic_code(places.key, &row.hash));
        tasks.insert(row.hash.as_str(), task);
        of_task(&mut names, task, row, places);
    }
    for (hash, path) in &rows.files {
        if let Some(task) = tasks.get(hash.as_str()) {
            add_path(&mut names, path, *task);
        }
    }
    for row in &rows.sources {
        if let Some(task) = tasks.get(row.task_hash.as_str()) {
            names.add(&row.source_hash, What::Task(*task));
            names.add(&row.name, What::Name(*task));
            add_link(&mut names, &row.source, *task);
        }
    }
    for row in &rows.accounts {
        names.add(&row.host, What::Host);
        names.account(&row.owner);
        names.account(&row.username);
    }
    for channel in &rows.channels {
        names.account(&channel.owner);
        names.account(&channel.name);
        of_channel(&mut names, &channel.config);
    }
    for chat in &rows.chats {
        names.account(&chat.chat_user);
        names.account(&chat.qts_user);
    }
    for name in &rows.others {
        names.account(name);
    }
    for profile in &places.proxy.profiles {
        names.add(&profile.host, What::Host);
        names.account(&profile.user);
        names.account(&profile.name);
    }
    for account in places.accounts.list() {
        names.account(&account.name);
    }
    // Of an account that is gone too
    let homes = places.folders.homes.iter().flat_map(fs::read_dir).flatten();
    for home in homes.flatten() {
        names.account(&home.file_name().to_string_lossy());
    }
    names
}

fn of_task(names: &mut Names, task: u32, row: &TaskRow, places: &Places<'_>) {
    names.add(&row.hash, What::Task(task));
    names.add(&row.engine_ref, What::Task(task));
    names.account(&row.owner);
    add_link(names, &row.source, task);
    names.add(&row.name, What::Name(task));
    names.add(&row.comment, What::Name(task));
    names.account(&row.account);
    names.account(row.caller.strip_prefix("API:").unwrap_or_default());
    for folder in [&row.temp_dir, &row.move_dir, &row.work_dir, &row.data_path] {
        let folder = Path::new(folder);
        let below = places.folders.share_of(folder);
        let below = below.and_then(|share| folder.strip_prefix(share.path).ok());
        for part in below.into_iter().flat_map(Path::components) {
            if let Component::Normal(name) = part {
                names.add(&name.to_string_lossy(), What::Name(task));
            }
        }
    }
    // The name of a file is made of it
    if !is_hash(&row.hash, 40) {
        return;
    }
    let file = places.torrents.join(format!("{}.torrent", row.hash));
    let is_small =
        |file: &Path| fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= LARGEST);
    let torrent = is_small(&file).then(|| fs::read(&file).ok()).flatten();
    if let Some(torrent) = torrent.and_then(|data| Torrent::parse(data).ok()) {
        names.add(torrent.info_hash_v2().unwrap_or_default(), What::Task(task));
        names.add(torrent.name(), What::Name(task));
        names.add(torrent.comment(), What::Name(task));
        for link in torrent.trackers().chain(torrent.web_seeds()) {
            add_link(names, &link, task);
        }
        for file in torrent.files() {
            add_path(names, &file.path(), task);
        }
    }
}

/// A channel says where its messages go, and with which key.
fn of_channel(names: &mut Names, config: &str) {
    let config: Map<String, Value> = serde_json::from_str(config).unwrap_or_default();
    for (field, value) in &config {
        let value = value.as_str().unwrap_or_default();
        if value.contains("://") {
            if let Ok(url) = Url::parse(value) {
                names.add(&url.hostname(), What::Host);
            }
        } else if field != "lang" {
            names.account(value);
        }
    }
}

fn add_path(names: &mut Names, path: &str, task: u32) {
    for part in path.split('/') {
        names.add(part, What::Name(task));
    }
}

fn add_link(names: &mut Names, link: &str, task: u32) {
    names.add(link, What::Link(task));
    let mut add_host = |link: &str| {
        names.add(link, What::Link(task));
        if let Ok(url) = Url::parse(link) {
            names.add(&url.hostname(), What::Host);
        }
    };
    add_host(link);
    let Ok(url) = Url::parse(link) else {
        return;
    };
    if url.scheme != "magnet" {
        return;
    }
    let query = url.query();
    for (field, value) in query.iter() {
        if [&b"tr"[..], b"ws", b"xs", b"as"].contains(&field) {
            add_host(&String::from_utf8_lossy(value));
        }
    }
    let name = query.get("dn").unwrap_or_default();
    names.add(&String::from_utf8_lossy(name), What::Name(task));
    if let Ok(magnet) = Magnet::parse(link) {
        // As a file is called
        names.add(magnet.name(), What::Name(task));
        for hash in [magnet.v1(), magnet.v2()].into_iter().flatten() {
            names.add(hash, What::Task(task));
        }
    }
}
