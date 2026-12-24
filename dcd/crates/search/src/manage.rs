//! What an administrator does with the sources at the web interface.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dcd_compat::encoding::{base64, hex};
use dcd_compat::json_fields;
use dcd_compat::url::Url;
use dcd_net::Purpose;
use dcd_phpbox::{Format, Package, PackageError, Unavailable};
use ring::digest::{SHA256, digest};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::builtin;
use crate::code;
use crate::definition::MAX_SIZE;
use crate::error::{Error, Invalid, NotFetched};
use crate::failure::{Failure, Reason};
use crate::fetch::{Ask, Got};
use crate::messages;
use crate::plugin::{Plugin, Values};
use crate::program::{Consent, Program, id_of};
use crate::service::{Search, failed};
use crate::source::{Audience, Source};
use crate::store::{Edit, MAX_SOURCES};
use crate::views::{
    FileInspection, Inspection, PluginView, Plugins, ProgramInspection, RuntimeView, Tested,
    Verified,
};

/// For a test or the check of an account: a program can take half a minute, and
/// may have to wait for its turn before.
const TEST_TIME: Duration = Duration::from_secs(45);

/// A plugin that somebody hands in, in one of four ways: the text of its file, the
/// https address of it, the data of a Torznab server, or a package of another NAS.
#[derive(Default)]
pub struct Offer {
    pub json: String,
    pub url: String,
    pub torznab: Option<Server>,
    /// Whether it may take the place of a source with the same id.
    pub replace: bool,
    /// Values for its settings.
    pub settings: Option<Values>,
    /// The package in Base64, and the name of its file.
    pub file: String,
    pub filename: String,
    /// Whoever installs a package agrees to run the program in it.
    pub accept_risk: bool,
    /// The hash that the inspection told, for a package or an address: only what
    /// was looked at can be installed.
    pub sha256: String,
}

json_fields!(Offer {
    json,
    url,
    torznab,
    replace,
    settings,
    file,
    filename,
    accept_risk,
    sha256
});

/// A Torznab server.
#[derive(Default)]
pub struct Server {
    pub name: String,
    pub url: String,
    pub apikey: String,
}

json_fields!(Server { name, url, apikey });

/// What is to be changed about a source; what is absent stays.
#[derive(Default)]
pub struct Change {
    pub enabled: Option<bool>,
    pub settings: Values,
    pub name: Option<String>,
    pub audience: Option<String>,
}

json_fields!(Change {
    enabled,
    settings,
    name,
    audience
});

/// The plugin file of a source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub json: Vec<u8>,
}

/// A plugin file that was handed in.
struct Given {
    plugin: Plugin,
    values: Option<Values>,
    /// The hash of the file that came from an address.
    sha256: String,
}

impl Search {
    /// `GET /search/plugins`
    pub fn plugins(&self) -> Plugins {
        let sources = self.0.asker.store.all();
        Plugins {
            limit: MAX_SOURCES,
            runtime: RuntimeView::of(self.runtime()),
            sources: sources.iter().map(|source| self.show(source)).collect(),
        }
    }

    /// `POST /search/plugins/inspect`: says what a plugin is, and keeps and runs
    /// nothing.
    pub async fn inspect(&self, offer: Offer) -> Result<Inspection, Error> {
        if offer.torznab.is_some() {
            return Err(Invalid::new(messages::NOTHING_GIVEN).into());
        }
        if !offer.file.is_empty() {
            return self.inspect_package(offer).await;
        }
        let Given { plugin, sha256, .. } = self.read(offer).await?;
        let old = self.0.asker.store.get(plugin.id());
        if old
            .as_ref()
            .is_some_and(|old| old.plugin.program().is_some())
        {
            return Err(Error::Taken);
        }
        let keeps = old
            .as_ref()
            .is_some_and(|old| old.plugin.same_shape(&plugin));
        let inspection = FileInspection::new(&plugin, old.is_some(), keeps, sha256);
        Ok(Inspection::File(inspection))
    }

    async fn inspect_package(&self, offer: Offer) -> Result<Inspection, Error> {
        let package = package(offer).await?;
        let runtime = self.check_now().await;
        let id = id_of(&package);
        let old = self.0.asker.store.get(&id);
        let old = match &old {
            None => None,
            Some(old) => Some(old.plugin.program().ok_or(Error::Taken)?),
        };
        let other_key = old.is_some_and(|old| {
            old.format() == Format::Addon && old.key_fingerprint != package.key_fingerprint
        });
        let program = Program::new(&package, Consent::default());
        let runtime = RuntimeView::of(runtime);
        let inspection = ProgramInspection::new(id, &program, old.is_some(), other_key, runtime);
        Ok(Inspection::Program(inspection))
    }

    /// `POST /search/plugins`: a Torznab server is searched at once, everything
    /// else when the administrator has switched it on. `user` is who agrees to
    /// run a program.
    pub async fn install(&self, user: &str, offer: Offer) -> Result<PluginView, Error> {
        if !offer.file.is_empty() {
            return self.install_package(user, offer).await;
        }
        let server = offer.torznab.is_some();
        let by_address = !server && offer.json.is_empty() && !offer.url.is_empty();
        let checked = offer.sha256.trim().to_owned();
        if by_address && checked.is_empty() {
            return Err(Error::CheckFirst);
        }
        let replace = offer.replace && !server;
        let given = self.read(offer).await?;
        if by_address && !given.sha256.eq_ignore_ascii_case(&checked) {
            return Err(Error::Changed);
        }
        let values = given.values.unwrap_or_default();
        self.change(move |search| {
            let store = &search.0.asker.store;
            store.install(given.plugin, server, replace, &values)
        })
        .await
    }

    async fn install_package(&self, user: &str, offer: Offer) -> Result<PluginView, Error> {
        let (agreed, replace) = (offer.accept_risk, offer.replace);
        let checked = offer.sha256.trim().to_owned();
        let package = package(offer).await?;
        if !agreed || !package.sha256.eq_ignore_ascii_case(&checked) {
            return Err(Error::Consent);
        }
        self.check_now().await.map_err(Error::CannotRun)?;
        let time = SystemTime::now().duration_since(UNIX_EPOCH);
        let consent = Consent {
            user: user.to_owned(),
            time: time.map_or(0, |time| time.as_secs().cast_signed()),
        };
        self.change(move |search| {
            let store = &search.0.asker.store;
            store.install_program(&package, consent, replace)
        })
        .await
    }

    /// `POST /search/plugins/test`: asks a source that is not installed.
    pub async fn try_out(&self, offer: Offer) -> Result<Tested, Error> {
        let server = offer.torznab.is_some();
        let given = self.read_any(offer).await?;
        // A new version is tried with what the installed one has, when it would
        // keep that
        let old = self.0.asker.store.get(given.plugin.id());
        let old = old.filter(|old| !server && old.plugin.same_shape(&given.plugin));
        let values = given.values.or_else(|| Some(old?.values.clone()));
        let source = Source {
            audience: Audience::of(&given.plugin),
            plugin: Arc::new(given.plugin),
            builtin: false,
            enabled: true,
            values: values.unwrap_or_default(),
        };
        Ok(self.ask_once(Arc::new(source)).await)
    }

    /// `POST /search/plugins/{id}/test`
    pub async fn test(&self, id: &str) -> Result<Tested, Error> {
        let source = self.0.asker.store.get(id).ok_or(Error::NoSource)?;
        Ok(self.ask_once(source).await)
    }

    async fn ask_once(&self, source: Arc<Source>) -> Tested {
        let start = Instant::now();
        let count = timeout(TEST_TIME, self.0.asker.test(&source)).await;
        let count = count.unwrap_or_else(|_| Err(Failure::new(Reason::NotConnected)));
        let _ = count
            .as_ref()
            .inspect_err(|failure| failed(&source, failure));
        Tested::new(count, start.elapsed())
    }

    /// `POST /search/plugins/{id}/verify`: asks a program whether its site takes the
    /// account it has here.
    pub async fn verify(&self, id: &str) -> Result<Verified, Error> {
        let asker = &self.0.asker;
        let source = asker.store.get(id).ok_or(Error::NoSource)?;
        let verified = code::verify(asker.runner.as_deref(), &asker.store, &source);
        let verified = timeout(TEST_TIME, verified).await;
        let verified = verified.unwrap_or_else(|_| Some(Err(Failure::new(Reason::NotConnected))));
        verified.map(Verified::new).ok_or(Error::NoAccount)
    }

    /// `PUT /search/plugins/{id}`
    pub async fn edit(&self, id: &str, change: Change) -> Result<PluginView, Error> {
        if change
            .name
            .as_ref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return Err(Invalid::new(messages::SERVER_NAME_MISSING).into());
        }
        let audience = change.audience.map(|name| {
            let audience = Audience::parse(&name);
            audience.ok_or(Error::Audience(name))
        });
        let edit = Edit {
            enabled: change.enabled,
            values: change.settings,
            name: change.name,
            audience: audience.transpose()?,
        };
        let id = id.to_owned();
        self.change(move |search| search.0.asker.store.edit(&id, edit))
            .await
    }

    /// `DELETE /search/plugins/{id}`
    pub async fn remove(&self, id: &str) -> Result<(), Error> {
        let (search, source) = (self.clone(), id.to_owned());
        let removed = spawn_blocking(move || search.0.asker.store.remove(&source)).await;
        self.0.asker.catalogues.forget(id);
        removed.map_err(Error::internal)?
    }

    /// `GET /search/plugins/{id}`
    pub fn export(&self, id: &str) -> Result<Export, Error> {
        let source = self.0.asker.store.get(id).ok_or(Error::NoSource)?;
        if source.plugin.program().is_some() {
            return Err(Error::NoFile);
        }
        Ok(Export {
            name: format!("{id}.json"),
            json: source.plugin.to_file().map_err(Error::internal)?,
        })
    }

    fn show(&self, source: &Source) -> PluginView {
        let program = source.plugin.program().is_some();
        let runtime = program.then(|| self.runtime()).filter(Result::is_err);
        PluginView::new(source, runtime.map(RuntimeView::of))
    }

    /// Changes a source on the disk. Its catalogue may not be its catalogue any
    /// more then.
    async fn change(
        &self,
        change: impl FnOnce(&Search) -> Result<Arc<Source>, Error> + Send + 'static,
    ) -> Result<PluginView, Error> {
        let search = self.clone();
        let changed = spawn_blocking(move || {
            let source = change(&search)?;
            search.0.asker.catalogues.forget(source.id());
            Ok::<_, Error>(source)
        });
        let source = changed.await.map_err(Error::internal)??;
        Ok(self.show(&source))
    }

    async fn check_now(&self) -> Result<(), Unavailable> {
        match self.check() {
            Some(check) => check.await,
            None => Err(Unavailable::NoIsolation),
        }
    }

    /// Reads a plugin file for the list. It cannot have the id of a built-in one.
    async fn read(&self, offer: Offer) -> Result<Given, Error> {
        let given = self.read_any(offer).await?;
        Ok(Given {
            plugin: builtin::not_one(given.plugin)?,
            ..given
        })
    }

    async fn read_any(&self, offer: Offer) -> Result<Given, Error> {
        let missing = |text| Err(Invalid::new(text).into());
        if let Some(server) = offer.torznab {
            let (name, url) = (server.name.trim(), server.url.trim());
            if name.is_empty() {
                return missing(messages::SERVER_NAME_MISSING);
            }
            if url.is_empty() {
                return missing(messages::SERVER_ADDRESS_MISSING);
            }
            let plugin = Plugin::torznab(&self.0.asker.store.new_id(name), name)?;
            let key = server.apikey.trim();
            let values = [("url", url), ("apikey", key)];
            let values = Values::from(values.map(|(id, value)| (id.to_owned(), value.to_owned())));
            plugin.check_values(&values)?;
            return Ok(Given {
                plugin,
                values: Some(values),
                sha256: String::new(),
            });
        }
        let mut sha256 = String::new();
        let text = if !offer.json.is_empty() {
            offer.json.into_bytes()
        } else if !offer.url.is_empty() {
            let file = self.fetch(offer.url.trim()).await?;
            sha256 = hex(digest(&SHA256, &file).as_ref());
            file
        } else {
            return missing(messages::NOTHING_GIVEN);
        };
        if text.len() > MAX_SIZE {
            return missing(messages::PLUGIN_TOO_LARGE);
        }
        Ok(Given {
            plugin: Plugin::read(&text)?,
            values: offer.settings,
            sha256,
        })
    }

    async fn fetch(&self, url: &str) -> Result<Vec<u8>, Error> {
        let good =
            Url::parse(url).is_ok_and(|url| url.scheme == "https" && !url.hostname().is_empty());
        if !good {
            return Err(Invalid::new(messages::PLUGIN_ADDRESS).into());
        }
        let ask = Ask {
            url,
            headers: &[],
            accept: "application/json",
            limit: MAX_SIZE as u64,
            known: None,
            purpose: Purpose::Search,
        };
        let failure = match self.0.asker.fetcher.get(ask).await {
            Ok(Got::Answer(answer)) if (200..300).contains(&answer.status) => {
                return Ok(answer.body);
            }
            Ok(Got::Answer(answer)) => Failure::of_status(answer.status, false),
            Ok(Got::Magnet(_)) => Failure::new(Reason::Unreadable),
            Err(failure) if failure.reason == Reason::TooLarge => {
                return Err(Invalid::new(messages::PLUGIN_TOO_LARGE).into());
            }
            Err(failure) => failure,
        };
        Err(Error::NotFetched(NotFetched(failure)))
    }
}

/// Reads an uploaded package.
async fn package(offer: Offer) -> Result<Package, Error> {
    let read = spawn_blocking(move || {
        let text = offer.file.trim();
        if offer.file.len() > (dcd_phpbox::MAX_SIZE / 3 + 1) * 4 + 8 {
            return Err(PackageError::TooLarge);
        }
        // Only the standard alphabet, and always padded
        let digits = text.bytes().filter(|c| !matches!(c, b'\r' | b'\n')).count();
        let standard = digits % 4 == 0 && !text.contains(['-', '_']);
        let data = standard.then(|| base64(text)).flatten();
        Package::read(&offer.filename, &data.ok_or(PackageError::NotPlugin)?)
    });
    Ok(read.await.map_err(Error::internal)??)
}
