use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use dcd_logs::log;
use dcd_net::Net;
use dcd_store::{AccountRow, Batch, Store};
use serde::Serialize;

use crate::Info;
use crate::accounts::{info_text, read_info, secret_key};
use crate::ask::{Ask, Bases, Link};
use crate::cookies;
use crate::error::Failure;
use crate::link::{DriveLink, Service, file_name, host_of, hoster};
use crate::services::rapidgator::Sessions;
use crate::services::{Found, all_debrid, drive, one_fichier, rapidgator, real_debrid};

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;

pub struct Setup {
    pub net: Net,
    pub store: Store,
    /// Hears of accounts that end soon, ended or have no traffic left, each at
    /// most once a day: the event `account.expiring`.
    pub announce: Box<dyn Fn(Warning) + Send + Sync>,
}

/// The data of the event `account.expiring`, and whom it is for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Warning {
    #[serde(skip)]
    pub owner: String,
    /// The id of the account.
    pub account: String,
    /// `expiring`, `expired` or `traffic`.
    pub reason: &'static str,
    pub service: String,
    pub username: String,
}

/// Turns share links into downloads, and keeps the accounts for it.
#[derive(Clone)]
pub struct Hosters(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    net: Net,
    pub store: Store,
    announce: Box<dyn Fn(Warning) + Send + Sync>,
    bases: Bases,
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
    /// Held while an account is read, changed and written.
    pub changes: tokio::sync::Mutex<()>,
    sessions: Sessions,
    /// The sites the two services download from.
    real_debrid: tokio::sync::Mutex<Sites>,
    all_debrid: tokio::sync::Mutex<Sites>,
    /// The day of the last warning about an account.
    warned: Mutex<HashMap<String, i64>>,
}

#[derive(Default)]
struct Sites {
    names: HashSet<String>,
    /// They are asked for again then.
    until: i64,
}

fn system_time() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |time| time.as_secs().cast_signed())
}

impl Hosters {
    pub fn new(setup: Setup) -> Hosters {
        Hosters::with(setup, Bases::default(), Box::new(system_time))
    }

    /// With other addresses of the services, and another clock.
    pub(crate) fn with(
        setup: Setup,
        bases: Bases,
        clock: Box<dyn Fn() -> i64 + Send + Sync>,
    ) -> Hosters {
        Hosters(Arc::new(Inner {
            net: setup.net,
            store: setup.store,
            announce: setup.announce,
            bases,
            clock,
            changes: Default::default(),
            sessions: Default::default(),
            real_debrid: Default::default(),
            all_debrid: Default::default(),
            warned: Default::default(),
        }))
    }

    /// The service each link belongs to: that of a known hoster, or one that some
    /// user has an account of which covers the site. `None` is for a plain
    /// download. [`resolve`](Self::resolve) says whether the owner has one.
    pub async fn services_of(&self, links: &[String]) -> Result<Vec<Option<Service>>, Failure> {
        let mut services = Vec::with_capacity(links.len());
        let mut accounts = None;
        // What the accounts cover is a matter of the site alone
        let mut sites = HashMap::new();
        for link in links {
            let Some(host) = host_of(link) else {
                services.push(None);
                continue;
            };
            let known = match DriveLink::of(link) {
                Some(_) => Some(Service::GoogleDrive),
                None => hoster(&host),
            };
            if known.is_some() {
                services.push(known);
                continue;
            }
            let service = match sites.entry(host) {
                Entry::Occupied(site) => *site.get(),
                Entry::Vacant(site) => {
                    if accounts.is_none() {
                        let mut rows = self.0.store.read(|db| db.accounts(None)).await?;
                        rows.retain(|row| row.enabled);
                        accounts = Some(rows);
                    }
                    let accounts = accounts.as_deref().unwrap_or_default();
                    let service = self.0.covered(accounts, site.key()).await?;
                    *site.insert(service)
                }
            };
            services.push(service);
        }
        Ok(services)
    }

    /// Where a link leads at present, with an account of the owner. Asked again
    /// when the address has ended. A link that no account of the owner covers is
    /// its own download ([`Found::is_plain`]) when only somebody else's account
    /// made it one of a service. `None` only without an account, for a link that
    /// needs one.
    pub async fn resolve(&self, link: &Link<'_>) -> Result<Option<Found>, Failure> {
        let inner = &*self.0;
        let host = host_of(link.url).ok_or(Failure::NoLink)?;
        if let Some(file) = DriveLink::of(link.url) {
            return inner.resolve_drive(link, &file, &host).await.map(Some);
        }
        let Some(chosen) = link.account else {
            return Ok(None);
        };
        let service = hoster(&host);
        if service == Some(Service::Mega) {
            return Err(Failure::Mega);
        }
        let fitting = inner.fitting(link.owner, chosen, service, &host).await?;
        if fitting.is_empty() {
            return match service {
                Some(_) => Err(Failure::NoAccount),
                None => Ok(Some(Found {
                    url: link.url.to_owned(),
                    ..Found::default()
                })),
            };
        }
        let mut first = None;
        for row in fitting {
            let failure = match inner.resolve_with(link, &row).await {
                Ok(found) => {
                    let account = row.id;
                    return Ok(Some(Found { account, ..found }));
                }
                Err(failure) => failure,
            };
            inner.note(&row, &failure).await;
            // A file that is not there will not appear with another account
            let is_last = failure == Failure::Missing;
            first.get_or_insert(failure);
            if is_last {
                break;
            }
        }
        Err(first.unwrap_or(Failure::NoAccount))
    }
}

impl Inner {
    pub fn now(&self) -> i64 {
        (self.clock)()
    }

    fn ask<'a>(&'a self, link: Option<&'a Link<'a>>) -> Ask<'a> {
        Ask {
            net: &self.net,
            bases: &self.bases,
            link,
            now: self.now(),
        }
    }

    pub async fn secret(&self, id: &str) -> Result<String, dcd_store::Error> {
        let key = secret_key(id);
        let secret = self.store.read(move |db| db.secret(&key)).await?;
        Ok(secret.unwrap_or_default())
    }

    /// The accounts of the owner to try, in this order: the chosen one alone
    /// when it fits; else those of the hoster itself, those of services for many
    /// hosters, and cookies.
    async fn fitting(
        &self,
        owner: &str,
        chosen: &str,
        service: Option<Service>,
        host: &str,
    ) -> Result<Vec<AccountRow>, Failure> {
        let by = owner.to_owned();
        let mut rows = self.store.read(move |db| db.accounts(Some(&by))).await?;
        rows.retain(|row| row.enabled);
        if let Some(row) = rows
            .iter()
            .find(|row| !chosen.is_empty() && row.id == chosen)
            && self.covers(row, service, host).await?
        {
            return Ok(vec![row.clone()]);
        }
        let order = [
            service,
            Some(Service::RealDebrid),
            Some(Service::AllDebrid),
            Some(Service::Cookies),
        ];
        let mut fitting = Vec::new();
        for service_id in order.into_iter().flatten().map(Service::id) {
            for row in rows.iter().filter(|row| row.kind == service_id) {
                if self.covers(row, service, host).await? {
                    fitting.push(row.clone());
                }
            }
        }
        Ok(fitting)
    }

    /// The service one of these accounts covers a site with.
    async fn covered(&self, rows: &[AccountRow], host: &str) -> Result<Option<Service>, Failure> {
        for service in [Service::Cookies, Service::RealDebrid, Service::AllDebrid] {
            for row in rows.iter().filter(|row| row.kind == service.id()) {
                if self.covers(row, None, host).await? {
                    return Ok(Some(service));
                }
            }
        }
        Ok(None)
    }

    /// Whether an account can lead to a download from a host, which belongs to
    /// this hoster if to any.
    async fn covers(
        &self,
        row: &AccountRow,
        hoster: Option<Service>,
        host: &str,
    ) -> Result<bool, Failure> {
        match Service::of_kind(&row.kind) {
            Some(service @ (Service::OneFichier | Service::Rapidgator)) => {
                Ok(hoster == Some(service))
            }
            Some(Service::RealDebrid) => Ok(self.has_site(&self.real_debrid, true, host).await),
            Some(Service::AllDebrid) => Ok(self.has_site(&self.all_debrid, false, host).await),
            Some(Service::Cookies) if cookies::site_allows(&row.host, host) => {
                let jar = self.secret(&row.id).await?;
                Ok(cookies::covers(&jar, host, self.now()))
            }
            _ => Ok(false),
        }
    }

    /// Whether a service downloads from a host. Its list is kept for a day; when
    /// it cannot be had, the old one for an hour.
    async fn has_site(
        &self,
        sites: &tokio::sync::Mutex<Sites>,
        is_real_debrid: bool,
        host: &str,
    ) -> bool {
        let mut sites = sites.lock().await;
        let now = self.now();
        if !(1..=DAY).contains(&(sites.until - now)) {
            let ask = self.ask(None);
            let (service, names) = match is_real_debrid {
                true => ("Real-Debrid", real_debrid::sites(&ask).await),
                false => ("AllDebrid", all_debrid::sites(&ask).await),
            };
            match names {
                Ok(names) => {
                    sites.names = names.into_iter().collect();
                    sites.until = now + DAY;
                }
                Err(failure) => {
                    log!("hosters: the sites of {service} are not known: {failure}");
                    sites.until = now + HOUR;
                }
            }
        }
        let mut name = host;
        loop {
            if sites.names.contains(name) {
                return true;
            }
            match name.split_once('.') {
                Some((_, above)) => name = above,
                None => return false,
            }
        }
    }

    pub async fn resolve_with(&self, link: &Link<'_>, row: &AccountRow) -> Result<Found, Failure> {
        let secret = self.secret(&row.id).await?;
        if secret.is_empty() {
            return Err(Failure::BadLogin);
        }
        let ask = self.ask(Some(link));
        let found = match Service::of_kind(&row.kind) {
            Some(Service::OneFichier) => one_fichier::resolve(&ask, &secret, link.url).await,
            Some(Service::Rapidgator) => {
                rapidgator::resolve(&ask, &self.sessions, row, &secret, link.url).await
            }
            Some(Service::RealDebrid) => real_debrid::resolve(&ask, &secret, link.url).await,
            Some(Service::AllDebrid) => all_debrid::resolve(&ask, &secret, link.url).await,
            Some(Service::Cookies) => match cookies::header(&secret, link.url, ask.now) {
                header if header.is_empty() => Err(Failure::NoCookies),
                header => Ok(Found {
                    url: link.url.to_owned(),
                    name: file_name(link.url),
                    headers: vec![format!("Cookie: {header}")],
                    ..Found::default()
                }),
            },
            _ => Err(Failure::NoAccount),
        };
        found.map_err(|failure| failure.without(&[&secret, link.url]))
    }

    /// A file at Google Drive: with the owner's cookies when an account has some
    /// for its download address, else like anybody. The chosen account counts
    /// when it has.
    async fn resolve_drive(
        &self,
        link: &Link<'_>,
        file: &DriveLink,
        host: &str,
    ) -> Result<Found, Failure> {
        let mut rows = Vec::new();
        if let Some(chosen) = link.account {
            let owner = link.owner.to_owned();
            rows = self.store.read(move |db| db.accounts(Some(&owner))).await?;
            rows.retain(|row| row.kind == Service::Cookies.id() && row.enabled);
            rows.sort_by_key(|row| row.id != chosen);
        }
        let mut with = (String::new(), String::new());
        for row in rows {
            if self.covers(&row, None, host).await? {
                let jar = self.secret(&row.id).await?;
                let cookie = cookies::header(&jar, drive::DOWNLOAD, self.now());
                if !cookie.is_empty() {
                    with = (row.id, cookie);
                    break;
                }
            }
        }
        let (account, cookie) = with;
        let mut found = drive::resolve(&self.ask(Some(link)), file, &cookie).await?;
        if !found.headers.is_empty() {
            found.account = account;
        }
        Ok(found)
    }

    /// Asks the service about an account. `None` for the login of a site.
    pub async fn verify(&self, row: &AccountRow, secret: &str) -> Option<Result<Info, Failure>> {
        let ask = self.ask(None);
        let info = match Service::of_kind(&row.kind)? {
            Service::OneFichier => one_fichier::verify(&ask, secret).await,
            Service::Rapidgator => rapidgator::verify(&ask, &self.sessions, row, secret).await,
            Service::RealDebrid => real_debrid::verify(&ask, secret).await,
            Service::AllDebrid => all_debrid::verify(&ask, secret).await,
            Service::Cookies => cookies::verify(secret, ask.now),
            Service::Mega | Service::GoogleDrive => return None,
        };
        Some(match info {
            Ok(mut info) => {
                info.insert("verified_at".into(), ask.now.into());
                let number = |name| info.get(name).and_then(serde_json::Value::as_i64);
                let ends = number("expires_at").unwrap_or_default();
                if ends > 0 && ends - ask.now < 7 * DAY {
                    self.warn(row, "expiring");
                } else if number("traffic_left") == Some(0) {
                    self.warn(row, "traffic");
                }
                Ok(info)
            }
            Err(failure) => Err(failure.without(&[secret])),
        })
    }

    /// Notes at an account that it ended or has no traffic left.
    async fn note(&self, row: &AccountRow, failure: &Failure) {
        let (reason, name, value) = match failure {
            Failure::Expired => ("expired", "premium", serde_json::Value::from(false)),
            Failure::NoTraffic => ("traffic", "traffic_left", 0.into()),
            _ => return,
        };
        let mut info = read_info(&row.info);
        info.insert("error".into(), failure.to_string().into());
        info.insert("verified_at".into(), self.now().into());
        info.insert(name.into(), value);
        if let Err(error) = self.set_info(&row.id, &info).await {
            log!("hosters: the state of an account is not stored: {error}");
        }
        self.warn(row, reason);
    }

    pub async fn set_info(&self, id: &str, info: &Info) -> Result<(), dcd_store::Error> {
        let _changes = self.changes.lock().await;
        let mut batch = Batch::new();
        batch.set_account_info(id, info_text(info));
        self.store.write(batch).await?;
        Ok(())
    }

    fn warn(&self, row: &AccountRow, reason: &'static str) {
        let today = self.now().div_euclid(DAY);
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        if warned.insert(row.id.clone(), today) == Some(today) {
            return;
        }
        drop(warned);
        (self.announce)(Warning {
            owner: row.owner.clone(),
            account: row.id.clone(),
            reason,
            service: row.kind.clone(),
            username: row.username.clone(),
        });
    }

    /// What is only in memory about an account that is gone.
    pub fn forget(&self, id: &str) {
        self.sessions.forget(id);
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        warned.remove(id);
    }
}
