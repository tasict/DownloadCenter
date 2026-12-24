//! The sources on the disk: `plugins/<id>.json` for a plugin file, `code/<id>/`
//! for a program, and `state.json` for what the administrator decided about
//! them, keys and passwords included. Only root can read them.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use dcd_compat::json;
use dcd_compat::json_fields;
use dcd_compat::text::lower;
use dcd_logs::log;
use dcd_phpbox::Package;
use serde::Serialize;

use crate::builtin;
use crate::error::{Error, Invalid};
use crate::messages;
use crate::plugin::{Kind, Plugin, Values};
use crate::program::{Consent, Program, id_of, slug};
use crate::random::random_hex;
use crate::source::{Audience, Source};

/// All sources, the built-in ones included.
pub(crate) const MAX_SOURCES: usize = 50;

pub(crate) struct Store {
    folder: PathBuf,
    /// Searches look here while something is being written.
    known: RwLock<Arc<Known>>,
    writing: Mutex<()>,
}

/// What is known about the sources at one time.
#[derive(Clone, Default)]
struct Known {
    /// All but the built-in ones.
    plugins: BTreeMap<String, Arc<Plugin>>,
    states: BTreeMap<String, State>,
    /// In the order they are shown: the built-in ones, then the others by name.
    sources: Vec<Arc<Source>>,
}

/// What is stored about a source.
#[derive(Clone, Debug, Default, Serialize)]
struct State {
    /// `None` until somebody switches it; a built-in one then does as it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Values::is_empty")]
    settings: Values,
    /// Empty until somebody changes it.
    #[serde(skip_serializing_if = "String::is_empty")]
    audience: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<Program>,
}

json_fields!(State {
    enabled,
    settings,
    audience,
    code
});

#[derive(Default)]
struct StateFile {
    sources: BTreeMap<String, State>,
}

json_fields!(StateFile { sources });

/// What an administrator changes about a source; `None` leaves it as it is.
#[derive(Default)]
pub(crate) struct Edit {
    pub enabled: Option<bool>,
    /// An empty value keeps a secret and clears everything else.
    pub values: Values,
    /// Only for a Torznab server.
    pub name: Option<String>,
    pub audience: Option<Audience>,
}

impl Store {
    /// Reads what is there. What cannot be used is left out and stays where it
    /// is; a broken state file is put aside, for the keys in it.
    pub(crate) fn open(folder: PathBuf) -> io::Result<Store> {
        for folder in [&folder, &folder.join("plugins")] {
            make_folder(folder)?;
        }
        clean_up(&folder);
        let mut known = Known {
            states: read_states(&folder.join("state.json")),
            ..Known::default()
        };
        let store = Store {
            folder,
            known: RwLock::default(),
            writing: Mutex::default(),
        };
        known.plugins = store.read_plugins()?;
        for (id, state) in &known.states {
            let Some(program) = &state.code else {
                continue;
            };
            if !store.program_folder(id).is_dir() {
                log!("search: the files of plugin {id} are missing, skipped");
            } else if builtin::find(id).is_some() || known.plugins.contains_key(id) {
                log!("search: plugin {id} has an id taken by another source, skipped");
            } else {
                let plugin = Plugin::of_program(id, Arc::new(program.clone()));
                known.plugins.insert(id.clone(), Arc::new(plugin));
            }
        }
        store.put(known);
        Ok(store)
    }

    fn read_plugins(&self) -> io::Result<BTreeMap<String, Arc<Plugin>>> {
        let mut plugins = BTreeMap::new();
        let mut files = Vec::from_iter(fs::read_dir(self.folder.join("plugins"))?.flatten());
        files.sort_by_key(fs::DirEntry::file_name);
        for file in files {
            let name = file.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            let Ok(text) = fs::read(file.path()) else {
                continue;
            };
            match Plugin::read(&text) {
                // The rule and not what the file says
                Err(problem) => log!("search: plugin {id} cannot be used: {}", problem.rule()),
                Ok(plugin) if plugin.id() != id => {
                    log!(
                        "search: plugin file {name} holds the id {}, skipped",
                        plugin.id()
                    );
                }
                // A later version has made it a built-in one. The file stays
                Ok(_) if builtin::find(id).is_some() => {
                    log!("search: plugin {id} has the id of a built-in source, skipped");
                }
                Ok(plugin) => {
                    plugins.insert(id.to_owned(), Arc::new(plugin));
                }
            }
        }
        Ok(plugins)
    }

    pub(crate) fn all(&self) -> Vec<Arc<Source>> {
        self.known().sources.clone()
    }

    pub(crate) fn get(&self, id: &str) -> Option<Arc<Source>> {
        let known = self.known();
        known
            .sources
            .iter()
            .find(|source| source.id() == id)
            .cloned()
    }

    /// Where the files of a program are.
    pub(crate) fn program_folder(&self, id: &str) -> PathBuf {
        self.folder.join("code").join(id)
    }

    /// An id for a new source with this name.
    pub(crate) fn new_id(&self, name: &str) -> String {
        let slug = slug(name, 32);
        let slug = if slug.len() < 2 { "torznab" } else { &slug };
        let known = self.known();
        let taken = |id: &String| builtin::find(id).is_some() || known.plugins.contains_key(id);
        let numbered = (2..).map(|number| format!("{slug}-{number}"));
        let mut ids = [slug.to_owned()].into_iter().chain(numbered);
        ids.find(|id| !taken(id)).unwrap_or_default()
    }

    /// Adds a plugin, or puts it in the place of the one with its id. What was
    /// decided about that one, and its keys, stay only when the new one sends
    /// them to the same place in the same way; otherwise everything starts anew
    /// and switched off.
    pub(crate) fn install(
        &self,
        plugin: Plugin,
        enabled: bool,
        replace: bool,
        values: &Values,
    ) -> Result<Arc<Source>, Error> {
        let id = plugin.id().to_owned();
        if builtin::find(&id).is_some() {
            return Err(Error::Taken);
        }
        plugin.check_values(values)?;
        self.change(|known, next| {
            let old = known.plugins.get(&id);
            if let Some(old) = old {
                let torznab = |plugin: &Plugin| plugin.kind() == Kind::Torznab;
                if !replace || old.program().is_some() || torznab(old) != torznab(&plugin) {
                    return Err(Error::Taken);
                }
            }
            known.has_room_for(&id)?;
            let kept = old.filter(|old| old.same_shape(&plugin));
            let kept = kept.and_then(|_| known.states.get(&id));
            let mut state = kept.cloned().unwrap_or_else(|| State {
                enabled: Some(enabled && old.is_none()),
                ..State::default()
            });
            let settings = plugin.settings();
            state
                .settings
                .retain(|id, _| settings.iter().any(|setting| setting.id == *id));
            for (id, value) in values {
                if !value.trim().is_empty() {
                    state.settings.insert(id.clone(), value.trim().to_owned());
                }
            }
            let file = plugin.to_file().map_err(Error::internal)?;
            next.states.insert(id.clone(), state);
            next.plugins.insert(id.clone(), Arc::new(plugin));
            // The new file must not be found with the old keys, whenever the
            // power goes off
            self.save_with(known, next, || write_file(&self.plugin_file(&id), &file))
        })?;
        self.get(&id).ok_or(Error::NoSource)
    }

    /// Adds a program that somebody agreed to run, or puts it in the place of an
    /// older version. It is off, for administrators, and has no account: nothing
    /// that was given to one program goes to another.
    pub(crate) fn install_program(
        &self,
        package: &Package,
        consent: Consent,
        replace: bool,
    ) -> Result<Arc<Source>, Error> {
        let id = id_of(package);
        if builtin::find(&id).is_some() {
            return Err(Error::Taken);
        }
        self.change(|known, next| {
            let old = known.plugins.get(&id);
            if old.is_some_and(|old| old.program().is_none() || !replace) {
                return Err(Error::Taken);
            }
            known.has_room_for(&id)?;

            let code = self.folder.join("code");
            make_folder(&code).map_err(Error::internal)?;
            let mark = random_hex(6).map_err(Error::internal)?;
            let (new, gone) = (
                code.join(format!(".new-{mark}")),
                code.join(format!(".old-{mark}")),
            );
            let folder = self.program_folder(&id);
            let program = Program::new(package, consent);
            let plugin = Plugin::of_program(&id, Arc::new(program.clone()));
            let state = State {
                enabled: Some(false),
                code: Some(program),
                ..State::default()
            };
            next.states.insert(id.clone(), state);
            next.plugins.insert(id.clone(), Arc::new(plugin));
            let done = package
                .extract(&new)
                .map_err(Error::internal)
                .and_then(|()| {
                    self.save_with(known, next, || {
                        let had = fs::rename(&folder, &gone).is_ok();
                        fs::rename(&new, &folder).inspect_err(|_| {
                            if had {
                                let _ = fs::rename(&gone, &folder);
                            }
                        })
                    })
                });
            for folder in [&new, &gone] {
                let _ = fs::remove_dir_all(folder);
            }
            done
        })?;
        self.get(&id).ok_or(Error::NoSource)
    }

    pub(crate) fn edit(&self, id: &str, edit: Edit) -> Result<Arc<Source>, Error> {
        self.change(|known, next| {
            let source = known.source(id).ok_or(Error::NoSource)?;
            let plugin = &source.plugin;
            plugin.check_values(&edit.values)?;
            let name = edit.name.filter(|name| name != plugin.name());
            let renamed = name.map(|name| {
                if plugin.kind() != Kind::Torznab || source.builtin {
                    return Err(Invalid::with(messages::NOT_VALID, &["name"]));
                }
                plugin.renamed(name.trim())
            });
            let state = next.states.entry(id.to_owned()).or_default();
            state.enabled = edit.enabled.or(state.enabled);
            for setting in plugin.settings() {
                match edit.values.get(&setting.id).map(|value| value.trim()) {
                    Some("") if !setting.secret => {
                        state.settings.remove(&setting.id);
                    }
                    None | Some("") => {}
                    Some(value) => {
                        state.settings.insert(setting.id, value.to_owned());
                    }
                }
            }
            if let Some(audience) = edit.audience {
                audience.name().clone_into(&mut state.audience);
            }
            let Some(renamed) = renamed.transpose()? else {
                return self.save(next).map_err(Error::internal);
            };
            let file = renamed.to_file().map_err(Error::internal)?;
            next.plugins.insert(id.to_owned(), Arc::new(renamed));
            self.save_with(known, next, || write_file(&self.plugin_file(id), &file))
        })?;
        self.get(id).ok_or(Error::NoSource)
    }

    /// Removes a source with everything that was stored for it.
    pub(crate) fn remove(&self, id: &str) -> Result<(), Error> {
        if builtin::find(id).is_some() {
            return Err(Error::Builtin);
        }
        self.change(|known, next| {
            let plugin = known.plugins.get(id).ok_or(Error::NoSource)?;
            let gone = match plugin.program() {
                Some(_) => fs::remove_dir_all(self.program_folder(id)),
                None => fs::remove_file(self.plugin_file(id)),
            };
            match gone {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(Error::internal(error));
                }
                _ => {}
            }
            next.plugins.remove(id);
            next.states.remove(id);
            self.save(next).map_err(Error::internal)
        })
    }

    /// One change at a time. What is known changes when it is on the disk.
    fn change(
        &self,
        change: impl FnOnce(&Known, &mut Known) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let known = self.known();
        let mut next = Known::clone(&known);
        change(&known, &mut next)?;
        self.put(next);
        Ok(())
    }

    fn known(&self) -> Arc<Known> {
        let known = self.known.read().unwrap_or_else(PoisonError::into_inner);
        known.clone()
    }

    fn put(&self, mut known: Known) {
        known.list();
        *self.known.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(known);
    }

    /// Stores the states and then does something that belongs to them. When that
    /// fails, the states are as before.
    fn save_with(
        &self,
        known: &Known,
        next: &Known,
        then: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), Error> {
        self.save(next).map_err(Error::internal)?;
        then().map_err(|error| {
            if let Err(error) = self.save(known) {
                log!("search: {error}");
            }
            Error::internal(error)
        })
    }

    fn save(&self, known: &Known) -> io::Result<()> {
        write_file(&self.folder.join("state.json"), known.to_file()?.as_bytes())
    }

    fn plugin_file(&self, id: &str) -> PathBuf {
        self.folder.join("plugins").join(format!("{id}.json"))
    }
}

impl Known {
    fn has_room_for(&self, id: &str) -> Result<(), Error> {
        let full = builtin::all().len() + self.plugins.len() >= MAX_SOURCES;
        if full && !self.plugins.contains_key(id) {
            return Err(Error::TooMany);
        }
        Ok(())
    }

    fn source(&self, id: &str) -> Option<&Source> {
        let source = self.sources.iter().find(|source| source.id() == id);
        source.map(Arc::as_ref)
    }

    fn list(&mut self) {
        let builtin = builtin::all().iter().map(|plugin| (plugin, true));
        let mut own = Vec::from_iter(self.plugins.values());
        own.sort_by_cached_key(|plugin| (lower(plugin.name()), plugin.id().to_owned()));
        let plugins = builtin.chain(own.into_iter().map(|plugin| (plugin, false)));
        let sources = plugins.map(|(plugin, builtin)| {
            let state = self.states.get(plugin.id()).cloned().unwrap_or_default();
            let by_itself = builtin && plugin.enabled_by_default();
            Arc::new(Source {
                plugin: plugin.clone(),
                builtin,
                enabled: state.enabled.unwrap_or(by_itself),
                audience: Audience::parse(&state.audience).unwrap_or_else(|| Audience::of(plugin)),
                values: state.settings,
            })
        });
        self.sources = sources.collect();
    }

    /// As the versions before wrote it, down to the escapes: a file must not
    /// look changed when nothing was.
    fn to_file(&self) -> io::Result<String> {
        #[derive(Serialize)]
        struct File<'a> {
            sources: &'a BTreeMap<String, State>,
        }
        let sources = &self.states;
        let mut text = serde_json::to_string_pretty(&File { sources })?;
        // They can only be inside of a text
        for c in ['<', '>', '&', '\u{2028}', '\u{2029}'] {
            if text.contains(c) {
                text = text.replace(c, &format!("\\u{:04x}", u32::from(c)));
            }
        }
        Ok(text)
    }
}

fn read_states(path: &Path) -> BTreeMap<String, State> {
    let mut file = StateFile::default();
    let text = fs::read(path);
    if text
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        || text.is_ok_and(|text| json::decode(&text, &mut file).is_ok())
    {
        return file.sources;
    }
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    let time = time.map_or(0, |time| time.as_secs());
    let aside = format!("state.json.bad-{time}");
    let _ = fs::rename(path, path.with_file_name(&aside));
    log!("search: state.json cannot be read, moved to {aside}");
    BTreeMap::new()
}

/// Removes what was left when a change was cut off: a copy of the state file,
/// with the keys in it, or the files of a program.
fn clean_up(folder: &Path) {
    let folders = [folder, &folder.join("plugins"), &folder.join("code")];
    let entries = folders.into_iter().flat_map(fs::read_dir).flatten();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is = |start: &str| name.as_encoded_bytes().starts_with(start.as_bytes());
        let removed = if is(".tmp-") {
            fs::remove_file(entry.path())
        } else if is(".new-") || is(".old-") {
            fs::remove_dir_all(entry.path())
        } else {
            continue;
        };
        if let Err(error) = removed {
            log!("search: something is left of a change: {error}");
        }
    }
}

/// A folder only root can look into, whatever it was before.
fn make_folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o700))
}

/// Writes a file as a whole or not at all, also when the power goes off.
fn write_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let new = path.with_file_name(format!(".tmp-{}", random_hex(6)?));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)
        .and_then(|mut file| {
            file.write_all(content)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&new, path));
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

#[cfg(test)]
#[path = "tests/store.rs"]
mod tests;
