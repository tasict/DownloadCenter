//! The settings, the timetable, and trying a proxy or the port for peers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dcd_api::{Answer, Api, Call, Daemon, EngineKind, Error, Object, routes};
use dcd_auth::{Admin, Principal};
use dcd_compat::json;
use dcd_compat::json_fields;
use dcd_core::{Days, Files, Settings, Snapshot};
use dcd_net::{Caller, Proxy, ProxyKind, Purpose, Request};
use serde::Serialize;
use serde_json::Value;

use super::{Backend, looking, may_use, not_allowed};

/// The ports the official package has unless it was told otherwise.
const OFFICIAL_PORTS: std::ops::RangeInclusive<i64> = 6881..=6889;
const OFFICIAL_PACKAGE: &str = "DownloadStation";

const LARGEST: usize = 1 << 20;

pub fn serve(api: &mut Api, backend: &Arc<Backend>) {
    api.serve(routes::SETTINGS, backend, get);
    api.serve(routes::CHANGE_SETTINGS, backend, change);
    api.serve(routes::SCHEDULE, backend, schedule);
    api.serve(routes::CHANGE_SCHEDULE, backend, change_schedule);
    api.serve(routes::TEST_PROXY, backend, test_proxy);
    api.serve(routes::TEST_PORT, backend, test_port);
}

fn bad_request(message: impl Into<std::borrow::Cow<'static, str>>) -> Error {
    Error::new(400, "bad_request", message)
}

impl Backend {
    /// `{"builtin":"up"}`
    pub fn engine_states(&self) -> BTreeMap<&'static str, &'static str> {
        let engines = self.snapshot().engines.clone().into_iter();
        let state = |up| if up { "up" } else { "down" };
        engines.map(|e| (e.name, state(e.up))).collect()
    }

    fn engine_versions(&self) -> BTreeMap<&'static str, String> {
        let engines = self.downloads.engines().into_iter();
        let version = |kind| match kind {
            EngineKind::Urls => self.downloads.urls.version(),
            EngineKind::Torrents => {
                let session = self.downloads.session();
                session.map(|session| session.about().libtorrent.clone())
            }
        };
        engines
            .map(|engine| (engine.name, version(engine.kind).unwrap_or_default()))
            .collect()
    }
}

impl Backend {
    /// Makes these the settings, with what cannot be put right first.
    /// `passwords`: those that were given for proxies.
    async fn save(
        &self,
        mut settings: Settings,
        passwords: BTreeMap<String, String>,
    ) -> Result<(), Error> {
        settings.normalize(&self.downloads.defaults);
        let passwords = settings.passwords(&self.snapshot().settings, passwords);
        Ok(self.handle().save_settings(settings, passwords).await?)
    }
}

/// The settings as an administrator sees them. It may look at the disks.
fn view(files: &Files, user: &str, snapshot: &Snapshot) -> Value {
    let mut settings = Settings::clone(&snapshot.settings);
    show_folders(files, user, &mut settings);
    let mut view = serde_json::to_value(&settings).unwrap_or_default();
    // It was a switch up to 1.4.5
    view["v4_takeover"] = false.into();
    let torrents = snapshot.engines.iter().find(|engine| engine.torrents);
    view["torrent"]["engine"] = torrents.map_or("", |engine| engine.name).into();
    let profiles = view["proxy"]["profiles"].as_array_mut();
    for profile in profiles.into_iter().flatten() {
        let id = profile["id"].as_str().unwrap_or_default();
        let has_password = !password_of(snapshot, id).is_empty();
        profile["has_password"] = has_password.into();
    }
    view
}

fn password_of<'a>(snapshot: &'a Snapshot, id: &str) -> &'a str {
    let mut profiles = snapshot.proxies.profiles.iter();
    let known = profiles.find(|profile| profile.id == id);
    known.map_or("", |profile| &profile.password)
}

fn show_folders(files: &Files, user: &str, settings: &mut Settings) {
    for folder in [&mut settings.temp_dir, &mut settings.move_dir] {
        *folder = files.shown_folder(user, &PathBuf::from(&*folder));
    }
}

async fn get(own: &Backend, by: Admin<'_>, _: &mut Call) -> Result<Answer, Error> {
    let snapshot = own.snapshot();
    let engines = own.downloads.engines().into_iter();
    let engines = engines.map(|engine| (engine.name, engine.caps));
    let mut object = Object::default();
    object.set("engines", &BTreeMap::from_iter(engines));
    object.set("engine_versions", &own.engine_versions());
    object.set("health", &own.engine_states());
    object.set("memory_profile", own.logs.memory.name());
    object.set("public_tracker_list", &own.trackers.peek(false));
    if let Some(session) = own.downloads.session() {
        let identity = session.own_identity();
        let identity = [
            ("peer_id", identity.peer_id),
            ("user_agent", identity.agent),
        ];
        object.set("bt_identity", &BTreeMap::from(identity));
    }
    let (files, user) = (own.files().clone(), by.user().to_owned());
    let settings = looking(move || view(&files, &user, &snapshot)).await?;
    object.set("settings", &settings);
    Ok(object.into())
}

/// What is not said stays as it is.
async fn change(own: &Backend, by: Admin<'_>, call: &mut Call) -> Result<Answer, Error> {
    let body = call.bytes(LARGEST).await?;
    let before = own.snapshot().settings.clone();
    let (files, by_whom) = (own.files().clone(), Principal::clone(&by));
    let merge = move || -> Result<_, Error> {
        let user = by_whom.user();
        let mut settings = Settings::clone(&before);
        // A request names folders the way it sees them
        show_folders(&files, user, &mut settings);
        let shown = [settings.temp_dir.clone(), settings.move_dir.clone()];
        let passwords = settings.merge(&body);
        let passwords = passwords.map_err(|error| bad_request(error.to_string()))?;
        let is_same = [settings.temp_dir == shown[0], settings.move_dir == shown[1]];
        settings.temp_dir = find(
            &files,
            user,
            &settings.temp_dir,
            "Temporary location folder not found",
        )?;
        if !settings.move_dir.is_empty() {
            settings.move_dir = find(
                &files,
                user,
                &settings.move_dir,
                "“Move to when finished” folder not found",
            )?;
        }
        // Everybody's downloads go there. What stays as it is can be elsewhere
        for (is_same, folder, before) in [
            (is_same[0], &settings.temp_dir, &before.temp_dir),
            (is_same[1], &settings.move_dir, &before.move_dir),
        ] {
            let is_new = !is_same && !folder.is_empty() && folder != before;
            if is_new && !may_use(&files, &by_whom, Path::new(folder)) {
                return Err(not_allowed());
            }
        }
        Ok((settings, passwords))
    };
    let (settings, passwords) = looking(merge).await??;
    if OFFICIAL_PORTS.contains(&settings.torrent.port_from) {
        let official = own.qts.package(OFFICIAL_PACKAGE).await;
        if official.installed && official.enabled {
            let message = "The official Download Station is using 6881–6889. Use other ports";
            return Err(Error::new(400, "port_in_use", message));
        }
    }
    own.save(settings, passwords).await?;
    get(own, by, call).await
}

/// The folder that is meant, which has to be one for downloads.
fn find(files: &Files, user: &str, shown: &str, missing: &'static str) -> Result<String, Error> {
    let folder = files.find_folder(user, shown);
    let folder = folder.ok_or_else(|| Error::new(400, "folder_not_found", missing))?;
    // It is the value of a setting that is wrong, whatever the reason
    let usable = files.usable(&folder);
    usable.map_err(|error| Error::new(400, error.code(), error.to_string()))?;
    Ok(folder.to_string_lossy().into_owned())
}

async fn schedule(own: &Backend, _: Admin<'_>, _: &mut Call) -> Result<Answer, Error> {
    let snapshot = own.snapshot();
    let schedule = &snapshot.settings.schedule;
    let mut object = Object::default();
    object.set("enabled", &schedule.enabled);
    object.set("days", &schedule.days);
    object.set("mode", snapshot.mode.name());
    if let Some((at, mode)) = snapshot.next_mode {
        object.set("next_change", &at);
        object.set("next_mode", mode.name());
    }
    Ok(object.into())
}

#[derive(Default)]
struct NewSchedule {
    enabled: Option<bool>,
    days: Option<Vec<String>>,
}

json_fields!(NewSchedule { enabled, days });

async fn change_schedule(own: &Backend, _: Admin<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut new = NewSchedule::default();
    call.json(&mut new).await?;
    let mut settings = Settings::clone(&own.snapshot().settings);
    let schedule = &mut settings.schedule;
    if let Some(enabled) = new.enabled {
        schedule.enabled = enabled;
    }
    if let Some(days) = new.days {
        let days = <[String; 7]>::try_from(days);
        let days = days.map_err(|_| bad_request("days must have 7 entries (Monday first)"))?;
        let is_day = |day: &String| day.len() == 24 && day.bytes().all(|b| b"012".contains(&b));
        if !days.iter().all(is_day) {
            return Err(bad_request("each day has 24 characters of 0, 1 or 2"));
        }
        schedule.days = Days(days);
    }
    let mut object = Object::default();
    object.set("ok", &true);
    object.set("enabled", &schedule.enabled);
    object.set("days", &schedule.days);
    own.save(settings, BTreeMap::new()).await?;
    Ok(object.into())
}

#[derive(Default)]
struct ProxyToTest {
    /// A stored one, whose password is used.
    profile: String,
    kind: String,
    host: String,
    port: i64,
    user: String,
    password: Option<String>,
}

json_fields!(ProxyToTest { profile, kind => "type", host, port, user, password });

#[derive(Serialize)]
struct Tested {
    ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    ip: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    udp: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

async fn test_proxy(own: &Backend, _: Admin<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut test = ProxyToTest::default();
    call.json(&mut test).await?;
    let snapshot = own.snapshot();
    let mut password = String::new();
    // The stored one goes only to the server it was stored for
    if let Some(stored) = snapshot.settings.proxy.profile(&test.profile)
        && (&stored.host, stored.port, &stored.user) == (&test.host, test.port, &test.user)
    {
        password = password_of(&snapshot, &test.profile).to_owned();
    }
    if let Some(given) = test.password.filter(|given| !given.is_empty()) {
        password = given;
    }
    let port = u16::try_from(test.port).ok().filter(|port| *port > 0);
    let Some(port) = port.filter(|_| !test.host.is_empty()) else {
        return Err(bad_request("Enter the proxy server and port"));
    };
    let kind = match test.kind.as_str() {
        "http" => ProxyKind::Http,
        "socks5" => ProxyKind::Socks5,
        _ => return Err(Error::failed("unknown proxy type")),
    };
    let proxy = Proxy::new(kind, &test.host, port, &test.user, &password);
    let proxy = proxy.map_err(Error::failed)?;
    let tested = match own.net.test_proxy(&proxy).await {
        Ok(test) => Tested {
            ok: true,
            ip: test.address.map(|ip| ip.to_string()).unwrap_or_default(),
            udp: test.udp,
            error: String::new(),
        },
        Err(error) => Tested {
            ok: false,
            ip: String::new(),
            udp: None,
            error: error.to_string(),
        },
    };
    Ok(Answer::json(&tested))
}

#[derive(Default)]
struct Consent {
    consent: bool,
}

json_fields!(Consent { consent });

#[derive(Default)]
struct PortCheck {
    ip: String,
    reachable: bool,
}

json_fields!(PortCheck { ip, reachable });

/// Asks a public service whether the port for peers can be reached. It learns
/// the address of the NAS, so somebody has to agree each time.
async fn test_port(own: &Backend, _: Admin<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut given = Consent::default();
    // Whatever cannot be read is no consent
    let _ = call.json(&mut given).await;
    if !given.consent {
        let message = "Testing the incoming port requires your consent to let an external service check the NAS's public IP and ports";
        return Err(Error::new(403, "consent_required", message));
    }
    // The others of the range are only tried when this one is taken
    let port = own.snapshot().settings.torrent.port_from;
    let failed = |message: String| Error::new(502, "failed", message);
    let url = format!("https://ifconfig.co/port/{port}");
    let request = Request::get(url, Caller::System, Purpose::Project)
        .map_err(|error| failed(error.to_string()))?
        .limit(4096)
        .timeout(Duration::from_secs(20));
    let answer = own.net.send_directly(&request).await;
    let answer = answer.map_err(|error| failed(error.to_string()))?;
    let status = answer.status.as_u16();
    let text = answer.beginning().await.unwrap_or_default();
    let mut check = PortCheck::default();
    if json::decode(&text, &mut check).is_err() || check.ip.is_empty() {
        return Err(failed(format!(
            "port check: unexpected answer (HTTP {status})"
        )));
    }
    Ok(Answer::json(&serde_json::json!({
        "ip": check.ip,
        "results": [{ "port": port, "reachable": check.reachable }],
    })))
}
