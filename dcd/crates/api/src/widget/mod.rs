//! The widget "Downloads" of Deskpane (`shared/deskpane/widgets.json`). While
//! it is on the screen, Deskpane asks for its [`document`] with the session of
//! the user, and draws it with templates of its own.

mod document;
mod figures;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dcd_auth::{Principal, Session};
use dcd_core::Settings;
use dcd_i18n::{Language, code_of_tag};
use dcd_sys::LocalTime;
use http::header::ACCEPT_LANGUAGE;
use tokio::task::spawn_blocking;

use crate::answer::{Answer, Error};
use crate::app::Api;
use crate::call::Call;
use crate::hooks::Daemon;
use crate::routes;
use document::{Desk, Size, document};

const DAY: i64 = 86_400;

pub(crate) fn serve(api: &mut Api) {
    let widget = Arc::new(Widget {
        daemon: api.daemon.clone(),
        free: Arc::default(),
        counted: Mutex::default(),
    });
    api.serve(routes::WIDGET_QUEUE, &widget, queue);
}

struct Widget {
    daemon: Arc<dyn Daemon>,
    free: Arc<Free>,
    /// The day an account was last counted under a name.
    counted: Mutex<HashMap<(String, &'static str), i64>>,
}

/// The free space of folders, and when it was asked for: the widget of every
/// user comes four times a minute.
#[derive(Default)]
struct Free(Mutex<HashMap<PathBuf, (Instant, Option<i64>)>>);

impl Free {
    fn of(&self, folder: &Path) -> Option<i64> {
        const KEPT: Duration = Duration::from_secs(60);
        if let Some((asked, space)) = locked(&self.0).get(folder)
            && asked.elapsed() < KEPT
        {
            return *space;
        }
        // Without the lock: others do not wait for the disk of this folder
        let space = dcd_sys::free_space(folder).map(|space| space as i64);
        let mut known = locked(&self.0);
        known.retain(|_, (asked, _)| asked.elapsed() < KEPT);
        known.insert(folder.to_owned(), (Instant::now(), space));
        space
    }
}

fn locked<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Widget {
    /// Counts each name once a day for each user: how many have the widget, not
    /// how often it asks.
    fn count(&self, call: &Call, user: &str, names: [&'static str; 2], now: i64) {
        let today = (now + i64::from(local(now).offset)).div_euclid(DAY);
        for name in names {
            let first = {
                let mut counted = locked(&self.counted);
                counted.retain(|_, day| *day == today);
                counted.insert((user.to_owned(), name), today).is_none()
            };
            if first {
                call.count(name);
            }
        }
    }
}

async fn queue(own: &Widget, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let (size, sized) = match &*call.query("size") {
        "s" => (Size::Small, "wdg_queue_s"),
        "l" => (Size::Large, "wdg_queue_l"),
        _ => (Size::Medium, "wdg_queue_m"),
    };
    let shell = match &*call.query("shell") {
        "phone" => "wdg_queue_phone",
        _ => "wdg_queue_desktop",
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_secs() as i64);
    own.count(call, by.user(), [sized, shell], now);

    let chosen = String::from_utf8_lossy(dcd_auth::cookie(call.headers(), "nas_lang"));
    let language = language(&chosen, &call.header(&ACCEPT_LANGUAGE), &call.query("lang"));
    let all = call.query("show") == "all";
    let (daemon, free) = (own.daemon.clone(), own.free.clone());
    let who = Principal::clone(&by);
    // The free space may have to come from a disk that sleeps
    let answer = spawn_blocking(move || {
        let snapshot = daemon.snapshot();
        let settings = daemon.settings();
        let engines = daemon.engines();
        let space = || {
            let own = daemon.download_folder(who.user());
            let (folder, space) = low_space(&settings, &who, own, |folder| free.of(folder))?;
            Some((space, daemon.shown_folder(who.user(), &folder)))
        };
        let offset = |at| i64::from(local(at).offset);
        Answer::json(&document(&Desk {
            who: &who,
            language,
            size,
            all,
            now,
            tasks: &snapshot.queue(),
            stopped: engines.iter().find(|engine| !engine.up).map(|e| e.kind),
            low_space: &space,
            phase: settings.timetable().phase(now, offset),
            rates: snapshot.rates(now, |owner| who.sees_owner(owner)),
        }))
    });
    answer.await.map_err(|_| Error::internal())
}

/// The first folder for the downloads of this user in which less is free than
/// the settings want, and how much that is.
fn low_space(
    settings: &Settings,
    who: &Principal,
    own: PathBuf,
    free: impl Fn(&Path) -> Option<i64>,
) -> Option<(PathBuf, i64)> {
    let limit = settings.disk_low_mb.checked_mul(1 << 20)?;
    if limit <= 0 {
        return None;
    }
    let folders = if who.is_admin() {
        let set = [&settings.temp_dir, &settings.move_dir];
        set.into_iter().map(PathBuf::from).collect()
    } else {
        vec![own]
    };
    let mut folders = folders.into_iter().filter(|f| !f.as_os_str().is_empty());
    folders.find_map(|folder| {
        let space = free(&folder).filter(|space| *space < limit)?;
        Some((folder, space))
    })
}

/// The one chosen in QTS, else that of the browser, else that of Deskpane,
/// which only knows two.
fn language(chosen: &str, accepted: &str, of_deskpane: &str) -> Language {
    let chosen = chosen.trim();
    if !chosen.is_empty() && !chosen.eq_ignore_ascii_case("auto") {
        return Language::of_request(chosen);
    }
    let first = accepted.split([',', ';']).next().unwrap_or_default();
    let code = code_of_tag(first).or_else(|| code_of_tag(of_deskpane));
    code.map_or(Language::ENGLISH, Language::of_request)
}

fn local(time: i64) -> LocalTime {
    let since = Duration::from_secs(time.max(0).unsigned_abs());
    UNIX_EPOCH.checked_add(since).unwrap_or(UNIX_EPOCH).into()
}
