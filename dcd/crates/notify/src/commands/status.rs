//! How fast it goes, how much room there is, and what limits the speed.

use std::path::Path;

use dcd_core::{FileWork, Settings, State, Timetable};
use tokio::task::spawn_blocking;

use super::{Reply, Talk};
use crate::format::{parse_rate, size, speed};
use crate::message::mode_name;
use crate::{local, offset};

impl Talk<'_> {
    pub fn speed(&self) -> Reply {
        let tasks = self.tasks();
        let down = tasks.iter().map(|task| task.live.down_rate).sum();
        let up = tasks.iter().map(|task| task.live.up_rate).sum();
        let is_downloading = |state: &State| *state == State::Downloading;
        let running = tasks.iter().filter(|task| is_downloading(&task.state));
        let running = running.count().to_string();
        let rates = self.fill(
            "↓ {0}  ↑ {1}, {2} downloading",
            &[&speed(down), &speed(up), &running],
        );
        Reply::yes(format!("{rates}\n{}", self.timetable()))
    }

    /// The speed of now by the timetable, and when it changes.
    fn timetable(&self) -> String {
        let schedule = &self.notifications.0.tasks.settings().schedule;
        let timetable = Timetable::new(schedule.enabled, &schedule.days.0);
        let phase = timetable.phase(self.notifications.now(), offset);
        let mode = mode_name(self.language, phase.mode.name());
        let Some((from, next)) = phase.next else {
            return self.fill("Schedule: {0}", &[&mode]);
        };
        let next = mode_name(self.language, next.name());
        let from = local(from);
        let from = format!(
            "{:02}/{:02} {:02}:{:02}",
            from.month, from.day, from.hour, from.minute
        );
        self.fill("Schedule: {0}, {1} from {2}", &[&mode, &next, &from])
    }

    pub async fn disk(&self) -> Reply {
        let settings = self.notifications.0.tasks.settings();
        let files = self.notifications.0.files.clone();
        let user = self.by.user().to_owned();
        let folders = if self.by.is_admin() {
            let mut folders = vec![settings.temp_dir.clone(), settings.move_dir.clone()];
            folders.dedup();
            folders.retain(|folder| !folder.is_empty());
            Some(folders)
        } else {
            None
        };
        // The disks may have to start
        let look = move || {
            let own = || vec![files.download_folder(&user).to_string_lossy().into_owned()];
            let folders = folders.unwrap_or_else(own).into_iter();
            let free = folders.filter_map(|folder| {
                let free = files.free_space(&folder)?;
                Some((files.shown_folder(&user, Path::new(&folder)), size(free)))
            });
            Vec::from_iter(free)
        };
        let free = spawn_blocking(look).await.unwrap_or_default();
        if free.is_empty() {
            return Reply::no(self.say("Could not get the free space."));
        }
        let lines = free
            .iter()
            .map(|(folder, free)| self.fill("{0}: {1} free", &[folder, free]));
        Reply::yes(Vec::from_iter(lines).join("\n"))
    }

    pub async fn limit(&self, rate: &str) -> Reply {
        let Some(rate) = parse_rate(rate) else {
            return Reply::no(self.say("Invalid speed; for example 2M, 500K or off"));
        };
        let set = |settings: &mut Settings| {
            for kind in [&mut settings.http, &mut settings.ftp, &mut settings.bt] {
                kind.max_down = rate;
            }
        };
        if let Err(reply) = self.change(set).await {
            return reply;
        }
        const LIMITED: &str = "Download speed limit (for URLs, FTP and torrents each): {0}";
        Reply::yes(match rate {
            0 => self.say("Download speed limit removed"),
            rate => self.fill(LIMITED, &[&speed(rate.saturating_mul(1024))]),
        })
    }

    pub async fn schedule(&self, switch: &str) -> Reply {
        let on = match switch.to_lowercase().as_str() {
            "on" | "開" => true,
            "off" | "關" => false,
            _ => {
                let schedule = &self.notifications.0.tasks.settings().schedule;
                return Reply::yes(self.say(if schedule.enabled {
                    "The schedule is on. Usage: /sched on|off"
                } else {
                    "The schedule is off. Usage: /sched on|off"
                }));
            }
        };
        if let Err(reply) = self.change(|settings| settings.schedule.enabled = on).await {
            return reply;
        }
        Reply::yes(self.say(if on {
            "Schedule turned on"
        } else {
            "Schedule turned off; always full speed"
        }))
    }

    /// Changes the settings. An error is the answer to give then.
    async fn change(&self, change: impl FnOnce(&mut Settings)) -> Result<(), Reply> {
        let tasks = &self.notifications.0.tasks;
        let mut settings = Settings::clone(&tasks.settings());
        change(&mut settings);
        let saved = tasks.save_settings(settings).await;
        saved.map_err(|error| self.failed(&error))
    }
}
