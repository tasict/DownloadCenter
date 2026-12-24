//! Does what was asked for, one task after the other.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use dcd_auth::Admin;
use dcd_compat::encoding::hex;
use dcd_compat::json;
use dcd_compat::text::lower;
use dcd_core::{Facts as TorrentFacts, Handed, Kind, NewTask, SaveError, Snapshot, Task};
use dcd_logs::log;
use dcd_store::{AccountRow, Batch, FileRow};
use dcd_torrent::Torrent;
use ring::rand::{SecureRandom, SystemRandom};

use crate::conf::{Conf, Possible};
use crate::database::{Login, OfficialTask};
use crate::official::{Failure, Official};
use crate::plan::{Begun, Facts, Link, Skip, complete, incomplete};
use crate::temp::{TempFolders, begun_file};
use crate::{CONF, LAST, PACKAGE, Request, Setup, Summary, Volume, open_volumes};

const LARGEST_CONF: u64 = 1 << 20;

const NO_FOLDER: &str = "Official download folder not found; keeping the current settings";
const PASSWORDS: &str = "The official version's site account passwords are encrypted and cannot be read. Sites and user names were imported; re-enter the passwords under Settings › Site accounts";
const IMPORTED: &str = "Imported from the official Download Station";
/// Nobody knows whether the owners of what was left out may have it.
const NO_ANSWER: &str = "QTS did not answer";
const NO_ROOM: &str = "There can be at most 100 site accounts";

/// The kind of an account that is a login for a site.
const SITE: &str = "site";
/// What a user can have at most, as with accounts that are typed in.
const MOST_ACCOUNTS: usize = 100;
const LONGEST_HOST: usize = 1024;
const LONGEST_USERNAME: usize = 256;

/// Who may use Download Center, asked once.
pub(crate) struct Owners<'a> {
    setup: &'a Setup,
    known: HashMap<String, bool>,
    /// QTS did not say it for one of them, who then may not.
    unsure: bool,
}

impl<'a> Owners<'a> {
    pub fn new(setup: &'a Setup) -> Owners<'a> {
        Owners {
            setup,
            known: HashMap::new(),
            unsure: false,
        }
    }

    pub async fn may(&mut self, owner: &str) -> bool {
        if owner.is_empty() {
            return false;
        }
        if let Some(may) = self.known.get(owner) {
            return *may;
        }
        let is_admin = self.setup.qts.is_admin(owner);
        let answer = self.setup.auth.may_use(owner, is_admin).await;
        self.unsure |= answer.is_err();
        let may = answer == Ok(true);
        self.known.insert(owner.to_owned(), may);
        may
    }
}

/// Takes over what was asked for, and stores what became of it.
pub(crate) async fn import(setup: &Setup, by: Admin<'_>, request: Request) -> Summary {
    let mut run = Run {
        setup,
        owners: Owners::new(setup),
        summary: Summary {
            time: setup.now(),
            ..Summary::default()
        },
    };
    run.add_users(by, &request.add_users).await;
    if request.settings {
        match run.settings().await {
            Ok(()) => run.summary.settings = true,
            Err(why) => run.warn(format!("Settings not imported: {why}")),
        }
    }
    if request.unfinished || request.completed || request.accounts {
        let (volumes, warnings) = open_volumes(setup);
        run.summary.warnings.extend(warnings);
        for volume in &volumes {
            run.tasks(volume, &request).await;
            if request.accounts {
                run.logins(&volume.database.logins).await;
            }
        }
    }
    if run.owners.unsure {
        run.warn(NO_ANSWER);
    }
    run.end().await
}

struct Run<'a> {
    setup: &'a Setup,
    owners: Owners<'a>,
    summary: Summary,
}

impl Run<'_> {
    /// Stores what was done, which also says that it was done.
    async fn end(self) -> Summary {
        let mut batch = Batch::new();
        batch.set_setting(LAST, json::string(&self.summary).unwrap_or_default());
        if let Err(why) = self.setup.store.write(batch).await {
            log!("importer: cannot store the result: {why}");
        }
        self.summary
    }

    fn warn(&mut self, warning: impl Into<String>) {
        self.summary.warnings.push(warning.into());
    }

    async fn add_users(&mut self, by: Admin<'_>, users: &[String]) {
        for user in users {
            if self.owners.may(user).await {
                continue;
            }
            match self.setup.auth.grant(by, user).await {
                Ok(()) => self.summary.users_added += 1,
                Err(why) => self.warn(format!("Cannot add user {user}: {why}")),
            }
            self.owners.known.remove(user);
        }
    }

    async fn settings(&mut self) -> Result<(), Failure> {
        let mut file = Vec::new();
        let conf = File::open(self.setup.path(CONF))?;
        conf.take(LARGEST_CONF).read_to_end(&mut file)?;
        let is_enabled = self.setup.qts.package(PACKAGE).await.enabled;
        let snapshot = self.setup.core.snapshot();
        let engine = self.setup.torrent_engine(&snapshot);
        let possible = Possible {
            socks5: engine.is_some_and(|(_, caps)| caps.socks5_peers),
            ports: !is_enabled,
        };
        let old = &snapshot.settings;
        let mut new = (**old).clone();
        let applied = Conf::parse(&file).apply(&mut new, possible);
        self.summary.warnings.extend(applied.warnings);
        if !applied.temp.is_empty() {
            match self.find("", &applied.temp) {
                Some(folder) => new.temp_dir = folder,
                None => self.warn(NO_FOLDER),
            }
        }
        if let Some(folder) = self.find("", &applied.move_to) {
            let is_same = folder == new.temp_dir;
            new.move_dir = if is_same { String::new() } else { folder };
        }
        new.normalize(&self.setup.defaults);
        let password = BTreeMap::from_iter(applied.proxy);
        let passwords = new.passwords(old, password);
        Ok(self.setup.core.save_settings(new, passwords).await?)
    }

    /// The real path of a folder, as an account names it.
    fn find(&self, account: &str, shown: &str) -> Option<String> {
        let folder = self.setup.files.find_folder(account, shown)?;
        folder.into_os_string().into_string().ok()
    }

    async fn tasks(&mut self, volume: &Volume, request: &Request) {
        let tasks = &volume.database.tasks;
        let begun = tasks.iter().filter(|task| !task.is_complete());
        let mut folders = TempFolders::new(begun.map(|task| task.hash.clone()).collect());
        for task in tasks {
            let is_wanted = if task.is_complete() {
                request.completed
            } else {
                request.unfinished
            };
            if !is_wanted {
                continue;
            }
            match self.task(&volume.official, &mut folders, task).await {
                Ok(()) if task.is_complete() => self.summary.history_added += 1,
                Ok(()) => self.summary.tasks_added += 1,
                Err(skip) => {
                    self.summary.tasks_skipped += 1;
                    if let Skip::Because(warning) = skip {
                        self.warn(warning);
                    }
                }
            }
        }
    }

    async fn task(
        &mut self,
        official: &Official,
        folders: &mut TempFolders,
        task: &OfficialTask,
    ) -> Result<(), Skip> {
        let may = self.owners.may(&task.owner).await;
        let link = Link::of(task, may)?;
        let torrent = match link.kind {
            Kind::Bt => official.torrent(&task.hash),
            Kind::Http | Kind::Ftp => None,
        };
        let id = link.id(task, torrent.is_some())?;
        if self.is_known(&id).await? {
            return Err(Skip::Silently);
        }
        let snapshot = self.setup.core.snapshot();
        let engine = self.setup.torrent_engine(&snapshot);
        link.needs_engine(engine.is_some())?;
        let (engine, _) = engine.unwrap_or_default();
        let is_admin = self.setup.qts.is_admin(&task.owner);
        let facts = self.facts(&snapshot, task, id, link, torrent.as_ref(), engine);
        if task.is_complete() {
            return self.record(complete(task, facts)).await;
        }
        let facts = Facts {
            home: (!is_admin).then(|| self.home(&task.owner)),
            begun: self.begun(official, folders, task, &facts),
            ..facts
        };
        let (mut new, files) = incomplete(task, facts);
        if new.work_dir.is_empty() {
            let start = self.setup.files.start(&new, is_admin);
            new.work_dir = start.work_dir;
            new.options.adopt_from = start.adopt_from;
        }
        self.add(new, files, torrent).await
    }

    async fn is_known(&self, id: &str) -> Result<bool, Skip> {
        if self.setup.core.whose(id).await?.is_some() {
            return Ok(true);
        }
        let id = id.to_owned();
        let row = self.setup.store.read(move |db| db.task(&id)).await;
        Ok(row.map_err(failed)?.is_some())
    }

    fn facts<'t>(
        &self,
        snapshot: &Snapshot,
        task: &OfficialTask,
        id: String,
        link: Link,
        torrent: Option<&'t Torrent>,
        engine: &'t str,
    ) -> Facts<'t> {
        let temp = self.find(&task.owner, &task.temp);
        let temp = temp.unwrap_or_else(|| snapshot.settings.temp_dir.clone());
        let move_to = self.find(&task.owner, &task.move_to);
        Facts {
            id,
            link,
            torrent,
            move_to: move_to.filter(|to| *to != temp).unwrap_or_default(),
            temp,
            home: None,
            begun: None,
            engine,
            now: self.setup.now(),
        }
    }

    fn home(&self, owner: &str) -> String {
        let home = self.setup.files.download_folder(owner);
        home.to_string_lossy().into_owned()
    }

    /// What there is of an incomplete task. One that only waited has nothing.
    fn begun(
        &self,
        official: &Official,
        folders: &mut TempFolders,
        task: &OfficialTask,
        facts: &Facts<'_>,
    ) -> Option<Begun> {
        let accounts = self.setup.qts.accounts();
        let owner = accounts.find(&task.owner).map(|account| account.uid);
        let temp = Path::new(&facts.temp);
        let share = self.setup.qts.folders().share_of(temp);
        let share = share.map_or(PathBuf::from(temp), |share| share.path);
        let folder = folders.of(&share, &task.hash, owner)?;
        let (file, resume_file) = if facts.link.kind == Kind::Bt {
            (String::new(), official.resume_file(&task.hash))
        } else {
            (begun_file(&folder, owner)?, None)
        };
        Some(Begun {
            folder: folder.into_os_string().into_string().ok()?,
            file,
            resume_file: resume_file.unwrap_or_default(),
        })
    }

    async fn record(&self, (record, files): (Task, Vec<FileRow>)) -> Result<(), Skip> {
        let mut batch = Batch::new();
        batch.expect_no_task(&record.hash);
        batch.put_task(record.row());
        batch.put_files(&record.hash, files);
        match self.setup.store.write(batch).await {
            Ok(_) => Ok(()),
            Err(dcd_store::Error::Exists) => Err(Skip::Silently),
            Err(why) => Err(failed(why)),
        }
    }

    async fn add(
        &self,
        task: Task,
        files: Vec<FileRow>,
        torrent: Option<Torrent>,
    ) -> Result<(), Skip> {
        let core = &self.setup.core;
        let torrent = match torrent {
            None => None,
            Some(torrent) => match core.torrents().save(&task.hash, torrent.data()) {
                Ok(held) => Some((held, TorrentFacts::new(&torrent))),
                Err(SaveError::Taken) => return Err(Skip::Silently),
                Err(SaveError::Failed(why)) => return Err(failed(why)),
            },
        };
        let new = NewTask {
            task,
            files,
            torrent,
            login: None,
            log: vec![IMPORTED.to_owned()],
        };
        match core.add(new).await? {
            Handed::New(_) => Ok(()),
            Handed::Taken(_) => Err(Skip::Silently),
        }
    }

    async fn logins(&mut self, logins: &[Login]) {
        let (mut lost_passwords, mut no_room) = (false, false);
        for login in logins {
            if !self.owners.may(&login.owner).await {
                continue;
            }
            match self.add_account(login).await {
                Added::Yes => {
                    self.summary.accounts_added += 1;
                    lost_passwords |= login.has_password;
                }
                Added::NoRoom => no_room = true,
                Added::No => {}
            }
        }
        if lost_passwords {
            self.warn(PASSWORDS);
        }
        if no_room {
            self.warn(NO_ROOM);
        }
    }

    async fn add_account(&self, login: &Login) -> Added {
        let host = lower(login.host.trim());
        if host.is_empty() || host.len() > LONGEST_HOST || login.username.len() > LONGEST_USERNAME {
            return Added::No;
        }
        let owner = login.owner.clone();
        let accounts = self.setup.store.read(move |db| db.accounts(Some(&owner)));
        let accounts = match accounts.await {
            Ok(accounts) => accounts,
            Err(why) => return Added::failed(why),
        };
        let is_same = |account: &AccountRow| {
            account.kind == SITE
                && lower(&account.host) == host
                && account.username == login.username
        };
        if accounts.iter().any(is_same) {
            return Added::No;
        }
        if accounts.len() >= MOST_ACCOUNTS {
            return Added::NoRoom;
        }
        let mut id = [0; 20];
        if let Err(why) = SystemRandom::new().fill(&mut id) {
            return Added::failed(why);
        }
        let mut batch = Batch::new();
        batch.put_account(AccountRow {
            id: hex(&id),
            owner: login.owner.clone(),
            kind: SITE.to_owned(),
            host,
            username: login.username.clone(),
            enabled: login.enabled,
            info: r#"{"imported":true}"#.to_owned(),
            created_at: self.setup.now(),
        });
        match self.setup.store.write(batch).await {
            Ok(_) => Added::Yes,
            Err(why) => Added::failed(why),
        }
    }
}

/// What became of an account.
enum Added {
    Yes,
    /// There is one like it, or it cannot be one.
    No,
    NoRoom,
}

impl Added {
    fn failed(why: impl Display) -> Added {
        log!("importer: cannot add an account: {why}");
        Added::No
    }
}

fn failed(why: impl Display) -> Skip {
    Skip::Because(format!("A task failed to import: {why}"))
}
