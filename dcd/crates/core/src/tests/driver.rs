//! One task and what is around it, driven by hand.

use std::sync::Arc;

use dcd_engine::{self as engine, Added, Caps, Command as Asked, Status};
use dcd_net::Proxies;
use dcd_store::FileRow;

use super::{at, some_task};
use crate::error::Error;
use crate::event::Notice;
use crate::health::Limits;
use crate::plan::Decision;
use crate::state::{Grant, Hold, Kind, Ticket};
use crate::step::{
    Action, Answer, Command, Context, Event, HandedOver, Job, Joined, Outcome, Save, step,
};
use crate::task::Task;

pub const HASH: &str = "1111111111111111111111111111111111111111";
pub const WORK: &str = "/share/@DownloadCenterTemp/1111111111111111111111111111111111111111";
pub const DOWNLOAD: &str = "/share/Download";

/// The engine is to drop the task, for good or to get it again.
pub const GONE: Asked = Asked::Remove { comes_back: false };
pub const BACK: Asked = Asked::Remove { comes_back: true };

pub fn caps() -> Caps {
    Caps {
        move_while_seeding: true,
        peer_refresh: true,
        adopt_data: true,
        sequential: true,
        ..Caps::default()
    }
}

/// A download that runs.
pub fn active(total: i64, completed: i64) -> Status {
    Status {
        state: engine::State::Active,
        total,
        completed,
        availability: -1.0,
        ..Status::default()
    }
}

/// A magnet link without its file list.
pub fn metadata() -> Status {
    Status {
        is_metadata: true,
        ..active(0, 0)
    }
}

/// A complete torrent.
pub fn seeding() -> Status {
    Status {
        seeding: true,
        written: true,
        name: "movie".to_owned(),
        ..active(100, 100)
    }
}

pub fn failed(code: &str, message: &str) -> Status {
    Status {
        state: engine::State::Error,
        error_code: code.to_owned(),
        error_message: message.to_owned(),
        ..active(100, 10)
    }
}

pub fn pause() -> Command {
    Command::Pause {
        minutes: 0,
        by: "alice".to_owned(),
    }
}

pub fn resume() -> Command {
    Command::Resume {
        by: "alice".to_owned(),
    }
}

pub struct One {
    pub task: Task,
    /// Since the start of the test.
    pub seconds: i64,
    pub next: Ticket,
    pub engine: Option<Caps>,
    pub admin: bool,
    pub proxies: Proxies,
    pub health: Limits,
    /// The trackers in its `.torrent` file.
    pub trackers: Vec<String>,
    pub private: bool,
    /// What was asked for and is not answered.
    pub open: Vec<Action>,
    pub log: Vec<String>,
    pub sent: Vec<Notice>,
    /// Of the last step.
    pub save: Save,
    /// How often the list of files was stored.
    pub lists: usize,
    /// The list that was stored last.
    pub files: Arc<[FileRow]>,
}

impl One {
    pub fn new(kind: Kind) -> One {
        let mut task = some_task(HASH, kind);
        task.temp_dir = DOWNLOAD.to_owned();
        task.name = "movie".to_owned();
        One {
            task,
            seconds: 0,
            next: Ticket(1),
            engine: Some(caps()),
            admin: true,
            proxies: Proxies::default(),
            health: Limits::new(6, 3),
            trackers: Vec::new(),
            private: false,
            open: Vec::new(),
            log: Vec::new(),
            sent: Vec::new(),
            save: Save::Later,
            lists: 0,
            files: Arc::new([]),
        }
    }

    pub fn magnet() -> One {
        let mut one = One::new(Kind::Bt);
        one.task.source = format!("magnet:?xt=urn:btih:{HASH}");
        one.task.state = crate::state::State::Metadata;
        one.task.name = String::new();
        one
    }

    /// A task that came to this state the way tasks do, with nothing left to
    /// answer but what the state itself waits for.
    pub fn at(state: &str, kind: Kind) -> One {
        let mut one = if state == "metadata" {
            One::magnet()
        } else {
            One::new(kind)
        };
        one.enter();
        if state == "queued" {
            one.hold(Hold::Slot);
        } else {
            one.run();
            one.confirm();
            one.report(match state {
                "metadata" => metadata(),
                "checking" => Status {
                    verifying: true,
                    ..active(100, 0)
                },
                _ => active(100, 10),
            });
        }
        match (state, kind) {
            ("queued" | "metadata" | "checking" | "downloading", _) => {}
            ("paused", _) => {
                one.command(pause()).unwrap();
                one.confirm();
            }
            ("error", _) => one.report(failed("3", "")),
            (_, Kind::Bt) => {
                one.report(seeding());
                if state != "moving" {
                    let (ticket, job) = one.job();
                    assert_eq!(job, Job::HandOver { was_begun: false });
                    one.done(ticket, Outcome::HandedOver(Ok(handed("movie"))));
                    one.confirm();
                    one.report(seeding());
                }
                if state == "done" {
                    one.report(Status {
                        state: engine::State::Complete,
                        ..seeding()
                    });
                    one.confirm();
                }
            }
            _ => {
                one.report(Status {
                    state: engine::State::Complete,
                    ..active(100, 100)
                });
                one.confirm();
                if state == "done" {
                    let (ticket, job) = one.job();
                    assert_eq!(job, Job::MoveFiles);
                    let path = format!("{DOWNLOAD}/movie");
                    one.done(ticket, Outcome::FilesMoved(Ok(path)));
                }
            }
        }
        one.open.retain(|action| !matches!(action, Action::Tidy(_)));
        one.log.clear();
        one.sent.clear();
        assert_eq!(one.state(), state);
        one
    }

    pub fn state(&self) -> &'static str {
        self.task.state.name()
    }

    pub fn event(&mut self, event: Event) -> Result<Answer, Error> {
        let context = Context {
            clock: at(self.seconds),
            ticket: self.next,
            engine: self.engine,
            admin: self.admin,
            proxies: &self.proxies,
            health: self.health,
            seeding: (1.5, 0),
            trackers: &self.trackers,
            private: self.private,
        };
        let done = step(self.task.clone(), event, &context);
        self.task = done.task;
        self.next = done.ticket;
        self.log.extend(done.effects.log);
        self.sent.extend(done.effects.notices);
        self.open.extend(done.effects.actions);
        self.save = done.effects.save;
        if let Some(files) = done.effects.files {
            self.lists += 1;
            self.files = files;
        }
        done.answer
    }

    /// An event that is no command, and so cannot be refused.
    pub fn hear(&mut self, event: Event) {
        assert_eq!(self.event(event), Ok(Answer::Done));
    }

    pub fn command(&mut self, command: Command) -> Result<Answer, Error> {
        self.event(Event::Command(command))
    }

    pub fn wait(&mut self, seconds: i64) {
        self.seconds += seconds;
        self.hear(Event::Due);
    }

    pub fn run(&mut self) {
        self.decide(Grant::Run { slot: true });
    }

    pub fn hold(&mut self, hold: Hold) {
        self.decide(Grant::Hold(hold));
    }

    pub fn decide(&mut self, grant: Grant) {
        self.hear(Event::Decided(Decision {
            grant,
            limits: (0, 0),
        }));
    }

    /// A status that knows of everything the engine was asked so far.
    pub fn report(&mut self, status: Status) {
        let seen = Ticket(self.next.0 - 1);
        self.hear(Event::Report {
            seen,
            status: Box::new(status),
        });
    }

    /// The same status once a minute.
    pub fn report_for(&mut self, minutes: i64, status: impl Fn() -> Status) {
        for _ in 0..minutes {
            self.seconds += 60;
            self.report(status());
            self.confirm();
        }
    }

    pub fn done(&mut self, ticket: Ticket, outcome: Outcome) {
        self.hear(Event::Done { ticket, outcome });
    }

    /// The only job that is under way.
    pub fn job(&mut self) -> (Ticket, Job) {
        let is_job = |action: &Action| matches!(action, Action::Start { .. });
        assert_eq!(
            self.open.iter().filter(|a| is_job(a)).count(),
            1,
            "{:?}",
            self.open
        );
        let at = self.open.iter().position(is_job).unwrap();
        match self.open.remove(at) {
            Action::Start { ticket, job } => (ticket, job),
            other => panic!("{other:?}"),
        }
    }

    pub fn has_job(&self) -> bool {
        self.open
            .iter()
            .any(|action| matches!(action, Action::Start { .. }))
    }

    /// What the engine was asked for, with the tickets.
    pub fn requests(&mut self) -> Vec<(Ticket, Asked)> {
        let (asked, rest): (Vec<_>, Vec<_>) =
            (self.open.drain(..)).partition(|action| matches!(action, Action::Engine { .. }));
        self.open = rest;
        let request = |action| match action {
            Action::Engine {
                ticket, command, ..
            } => (ticket, command),
            other => panic!("{other:?}"),
        };
        asked.into_iter().map(request).collect()
    }

    /// Has the engine do what it was asked for, and says what that was.
    pub fn confirm(&mut self) -> Vec<Asked> {
        let mut all = Vec::new();
        loop {
            let requests = self.requests();
            if requests.is_empty() {
                return all;
            }
            for (ticket, command) in requests {
                self.done(ticket, Outcome::Engine(Ok(true)));
                all.push(command);
            }
        }
    }

    pub fn joined(&self) -> Joined {
        let proxy = self
            .proxies
            .choose(&self.task.options.proxy, b"", self.admin);
        let proxy = proxy
            .unwrap()
            .map(|profile| crate::step::proxy_url(profile).unwrap());
        Joined {
            added: Added {
                reference: "ref".to_owned(),
                uploaded: 0,
            },
            engine: "engine".to_owned(),
            proxy: proxy.unwrap_or_default(),
            guard: self.task.is_guarded(self.admin),
        }
    }

    /// Prepares its folder, up to the request to the engine.
    pub fn prepare(&mut self) -> Ticket {
        if !self.has_job() {
            self.hear(Event::Due);
        }
        let (ticket, job) = self.job();
        assert_eq!(job, Job::Prepare);
        let mut places = self.task.places();
        if places.data_path.is_empty() {
            places.work_dir = WORK.to_owned();
        }
        self.done(ticket, Outcome::Prepared(Ok(places)));
        let (ticket, job) = self.job();
        assert_eq!(job, Job::Add);
        ticket
    }

    /// Into the engine.
    pub fn enter(&mut self) {
        let ticket = self.prepare();
        let joined = self.joined();
        self.done(ticket, Outcome::Added(Ok(joined)));
    }

    /// The names of the events since the last look.
    pub fn events(&mut self) -> String {
        let names: Vec<&str> = self.sent.iter().map(Notice::name).collect();
        let names = names.join(",");
        self.sent.clear();
        names
    }

    pub fn logged(&self, prefix: &str) -> usize {
        self.log
            .iter()
            .filter(|line| line.starts_with(prefix))
            .count()
    }
}

/// The data has arrived, under that name.
pub fn handed(name: &str) -> HandedOver {
    HandedOver {
        path: format!("{DOWNLOAD}/{name}"),
        root: match name {
            "movie" => String::new(),
            name => name.to_owned(),
        },
        seed: format!("{WORK}.seed"),
    }
}
