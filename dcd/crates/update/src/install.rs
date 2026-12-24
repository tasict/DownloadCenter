use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dcd_logs::log;
use dcd_release::{
    FeedAsset, FeedRelease, INFO_NAME, Info, PublicKey, SUMS_NAME, hash, package_name, parse_sums,
};
use dcd_store::Store;
use tokio::task::spawn_blocking;

use crate::backups::Backups;
use crate::fetch::{Fetcher, Progress};
use crate::files::{make_folder, write_file};
use crate::script::{Script, State};
use crate::service::{FILES, Refused};
use crate::view::Phase;

/// The largest of the small files of a release.
const SMALL: u64 = 1 << 20;

/// An update that failed: the code of the step, and what happened.
pub(crate) struct Failed(pub(crate) &'static str, pub(crate) String);

/// Gives an error the code of its step.
trait At<T> {
    fn at(self, step: &'static str) -> Result<T, Failed>;
}

impl<T, E: ToString> At<T> for Result<T, E> {
    fn at(self, step: &'static str) -> Result<T, Failed> {
        self.map_err(|error| Failed(step, error.to_string()))
    }
}

/// One update, from the signed list to the script.
pub(crate) struct Installation {
    pub(crate) fetcher: Fetcher,
    pub(crate) key: PublicKey,
    pub(crate) store: Store,
    pub(crate) root: PathBuf,
    pub(crate) data: PathBuf,
    pub(crate) version: String,
    pub(crate) arch: String,
    /// The layout this version writes.
    pub(crate) schema: i64,
    pub(crate) release: FeedRelease,
    pub(crate) asset: FeedAsset,
    /// The administrator agreed that a backup takes the place of the database.
    pub(crate) restore: bool,
    pub(crate) progress: Arc<Progress>,
    pub(crate) now: i64,
}

impl Installation {
    /// Does everything up to the script, which is given back. Nothing that
    /// fails here has changed the installation, and nothing is left of it.
    pub(crate) async fn prepare(&self, mut phase: impl FnMut(Phase)) -> Result<PathBuf, Failed> {
        let folder = self.data.join("updates");
        make_folder(&folder).at("download")?;
        clear(&folder);
        let done = self.steps(&folder, &mut phase).await;
        if done.is_err() {
            clear(&folder);
        }
        done
    }

    async fn steps(&self, folder: &Path, phase: &mut impl FnMut(Phase)) -> Result<PathBuf, Failed> {
        let name = package_name(&self.release.version, &self.arch);
        let (expected, schema) = self.signed(&name).await?;
        // What the feed says about the layout is a hint; this is signed
        let going_back = schema < self.schema;
        if going_back && !self.restore {
            return Err(Refused::RestoreRequired).at("backup");
        }
        let backups = Backups::new(&self.data);
        let needed = going_back.then(|| backups.newest_for(schema).ok_or(Refused::NoBackup));
        let needed = needed.transpose().at("backup")?;
        let needed = needed.map(|backup| backup.path);
        let (part, package) = (folder.join(format!("{name}.part")), folder.join(&name));
        let (url, progress) = (&self.asset.url, &self.progress);
        self.fetcher
            .package(url, &part, progress)
            .await
            .at("download")?;
        phase(Phase::Verify);
        // What is on the disk now, not what came in
        let file = part.clone();
        let found = spawn_blocking(move || File::open(&file).and_then(hash)).await;
        let (found, _) = found.at("download")?.at("download")?;
        if found != expected {
            let text = format!("{name}: SHA-256 {found}, {SUMS_NAME} says {expected}");
            return Err(text).at("hash");
        }
        fs::rename(&part, &package).at("download")?;

        phase(Phase::Backup);
        let made = backups.make(&self.store, &self.version, self.schema, self.now);
        made.await.at("backup")?;
        backups.prune(self.now, needed.as_deref());

        let script = Script {
            root: &self.root,
            data: &self.data,
            package: &package,
            from: self.version.as_bytes(),
            to: self.release.version.as_bytes(),
            restore: needed.as_deref(),
            started: self.now,
            process: std::process::id(),
        };
        let path = folder.join("run.sh");
        write_file(&path, &script.text(), 0o700).at("install")?;
        let restore = needed.map(|path| path.to_string_lossy().into_owned());
        let state = State {
            from: self.version.clone(),
            to: self.release.version.clone(),
            restore: restore.unwrap_or_default(),
            started: self.now,
        };
        let state = serde_json::to_vec(&state).at("install")?;
        // Last: the next dcd takes this for an update that was tried
        write_file(&State::path(&self.data), &state, 0o600).at("install")?;
        phase(Phase::Install);
        Ok(path)
    }

    /// What the signed list says: the hash of the package `name`, and the
    /// layout of the release's database.
    async fn signed(&self, name: &str) -> Result<(String, i64), Failed> {
        let release = &self.release;
        let (sums_url, signature_url) = (&release.sums_url, &release.sig_url);
        let ours = |url: &str| self.fetcher.custom || url.starts_with(FILES);
        if !ours(sums_url) || !ours(signature_url) {
            return Err("release files outside the project's releases").at("download");
        }
        let sums = self.fetcher.small(sums_url, SMALL).await.at("download")?;
        let signature = self.fetcher.small(signature_url, SMALL).await;
        let signature = signature.at("download")?;
        self.key.verify(&sums, &signature).at("signature")?;
        let list = parse_sums(&sums).at("signature")?;

        let info = match list.get(INFO_NAME) {
            None => Err(format!("{INFO_NAME} is not in {SUMS_NAME}")),
            Some(expected) => {
                let folder = sums_url.strip_suffix(SUMS_NAME).unwrap_or(sums_url);
                let url = format!("{folder}{INFO_NAME}");
                let text = self.fetcher.small(&url, SMALL).await.at("download")?;
                let (found, _) = hash(&*text).at("hash")?;
                if found != *expected {
                    return Err(format!("{INFO_NAME} does not match {SUMS_NAME}")).at("hash");
                }
                Info::parse(&text).map_err(|error| error.to_string())
            }
        };
        // Releases before 2.0.0 can do without it: they have the oldest layout
        let old = Info::default();
        let info = match info {
            Err(_) if old.check(&release.version).is_ok() => old,
            info => info.at("hash")?,
        };
        info.check(&release.version).at("hash")?;
        match list.get(name) {
            Some(hash) if self.asset.name == name => Ok((hash.clone(), info.schema())),
            _ => {
                let name = &self.asset.name;
                Err(format!("{name} is not in {SUMS_NAME}")).at("hash")
            }
        }
    }
}

/// Removes the packages and the state of updates that came to nothing.
fn clear(folder: &Path) {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    for file in files {
        let name = file.file_name();
        let name = name.to_string_lossy();
        if name.contains(".qpkg") || name == "state.json" {
            let _ = fs::remove_file(file.path());
        }
    }
}

/// Removes what [`Installation::prepare`] left when the script could not be
/// started.
pub(crate) fn undo(data: &Path) {
    log!("update: the installer was not started");
    clear(&data.join("updates"));
}
