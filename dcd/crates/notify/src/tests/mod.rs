#![allow(clippy::unwrap_used)]

#[path = "../../../qts/tests/nas/mod.rs"]
mod nas;
#[path = "../../../trackers/src/tests/server.rs"]
mod server;
#[path = "../../../compat/tests/vectors/mod.rs"]
mod vectors;

mod channels;
mod chats;
mod commands;
mod queue;
mod real;
mod requests;
mod texts;

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_auth::{Auth, Kind, Principal, ProxySecret};
use dcd_compat::json::{Any, decode, string};
use dcd_core::{
    Added, Asking, Clock, Command, Error, EventRecord, Events, Files, Journal, LinkOutcome,
    Refused, Settings, State, Task, Time,
};
use dcd_store::{Batch, ChannelRow, DeliveryRow, NewEvent, Store};
use dcd_torrent::Torrent;
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use crate::channel::Channel;
use crate::outgoing::Failure;
use crate::tasks::Tasks;
use crate::{Adding, Downloads, Inner, Notifications, Places, Setup};
use nas::{Nas, TestClock};
use server::{Answer, Asked, Server, net};

/// A NAS where carol is an administrator, alice may use Download Center and joe
/// may not, with one server that stands for all services.
struct World {
    /// Only missing while the rest is made.
    notifications: Option<Notifications>,
    tasks: Arc<List>,
    downloads: Arc<Adder>,
    server: Server,
    counted: Arc<Mutex<Vec<String>>>,
    time: Arc<Hand>,
    store: Store,
    auth: Auth,
    nas: Nas,
}

/// A clock that is moved by hand.
struct Hand {
    clock: Arc<TestClock>,
    moved: watch::Sender<()>,
}

impl Hand {
    fn advance(&self, seconds: u64) {
        self.clock.advance(Duration::from_secs(seconds));
        self.moved.send_replace(());
    }
}

impl Time for Hand {
    fn now(&self) -> Clock {
        let clock = &*self.clock;
        Clock {
            unix: dcd_qts::Clock::unix(clock),
            steady: dcd_qts::Clock::elapsed(clock).as_secs() as i64,
        }
    }

    fn reach(&self, steady: i64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let (clock, mut moved) = (self.clock.clone(), self.moved.subscribe());
        Box::pin(async move {
            while (dcd_qts::Clock::elapsed(&*clock).as_secs() as i64) < steady {
                let _ = moved.changed().await;
            }
        })
    }
}

/// Tasks that do what they are told, without an engine.
struct List {
    tasks: Mutex<Vec<Arc<Task>>>,
    settings: Mutex<Settings>,
    /// What there is to be said against a command.
    refuses: Mutex<Option<Error>>,
    emitted: Mutex<Vec<Emitted>>,
    journal: Journal,
}

/// Kind, owner and details.
type Emitted = (String, String, Map<String, Value>);

impl List {
    fn change(&self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings.lock().unwrap());
    }

    fn task(&self, id: &str) -> Option<Arc<Task>> {
        let tasks = self.tasks.lock().unwrap();
        tasks.iter().find(|task| task.hash == id).cloned()
    }

    fn put(&self, task: Task) {
        self.tasks.lock().unwrap().push(Arc::new(task));
    }

    fn obey(&self, id: &str, command: &Command) {
        let mut tasks = self.tasks.lock().unwrap();
        let at = tasks.iter().position(|task| task.hash == id).unwrap();
        let task = Arc::make_mut(&mut tasks[at]);
        match command {
            Command::Pause { minutes: 0, by } if by == "chat" => {
                task.user_paused = true;
                task.state = State::Paused;
            }
            Command::Resume { by } if by == "chat" => {
                task.user_paused = false;
                task.state = State::Queued;
            }
            Command::Retry => task.state = State::Queued,
            Command::Remove { delete_data: false } => {
                tasks.remove(at);
            }
            other => panic!("nobody asked for {other:?}"),
        }
    }
}

impl Tasks for List {
    fn list(&self) -> Vec<Arc<Task>> {
        self.tasks.lock().unwrap().clone()
    }

    fn settings(&self) -> Arc<Settings> {
        Arc::new(self.settings.lock().unwrap().clone())
    }

    fn command(&self, hash: &str, command: Command) -> Asking<()> {
        let result = match self.refuses.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => {
                self.obey(hash, &command);
                Ok(())
            }
        };
        Box::pin(std::future::ready(result))
    }

    fn save_settings(&self, settings: Settings) -> Asking<()> {
        *self.settings.lock().unwrap() = settings;
        Box::pin(std::future::ready(Ok(())))
    }

    fn emit(&self, kind: &str, owner: &str, data: Map<String, Value>) {
        let event = (kind.to_owned(), owner.to_owned(), data);
        self.emitted.lock().unwrap().push(event);
    }

    fn events(&self) -> Events {
        self.journal.after(0)
    }
}

type Outcomes = Option<Vec<LinkOutcome>>;

/// Says what the test wants it to say, and notes what it was asked.
#[derive(Default)]
struct Adder {
    says: Mutex<Outcomes>,
    links: Mutex<Vec<(String, Vec<String>)>>,
    torrents: Mutex<Vec<(String, Torrent)>>,
    says_of_torrents: Mutex<Option<Result<Added, Refused>>>,
}

impl Downloads for Adder {
    fn add(&self, by: &Principal, links: Vec<String>) -> Adding<Outcomes> {
        let asked = (by.user().to_owned(), links);
        self.links.lock().unwrap().push(asked);
        Box::pin(std::future::ready(self.says.lock().unwrap().clone()))
    }

    fn add_torrent(&self, by: &Principal, torrent: Torrent) -> Adding<Result<Added, Refused>> {
        let asked = (by.user().to_owned(), torrent);
        self.torrents.lock().unwrap().push(asked);
        let says = self.says_of_torrents.lock().unwrap().clone();
        Box::pin(std::future::ready(says.unwrap()))
    }
}

/// An answer that satisfies every service.
fn fine(_: &Asked) -> Answer {
    Answer::ok(r#"{"ok":true,"result":[]}"#)
}

impl World {
    async fn new() -> World {
        World::with(fine).await
    }

    async fn with(answer: impl Fn(&Asked) -> Answer + Send + Sync + 'static) -> World {
        World::at(Server::start(answer).await)
    }

    fn at(server: Server) -> World {
        let nas = Nas::default();
        nas.register("DownloadCenter");
        nas.allow(&["alice"]);
        nas.write("data/proxy_auth", &"0123456789abcdef".repeat(2));
        let log = "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"${0%/*}/../state/log\"\n";
        nas.program("sbin/log_tool", log);
        let store = Store::open(&nas.path("dc.db")).unwrap();
        let secret = ProxySecret::load(&nas.path("data")).unwrap();
        let auth = Auth::new(store.clone(), nas.qts(), secret, None);
        let tasks = Arc::new(List {
            tasks: Mutex::default(),
            settings: Mutex::default(),
            refuses: Mutex::default(),
            emitted: Mutex::default(),
            journal: Journal::new(store.clone()),
        });
        let time = Arc::new(Hand {
            clock: nas.clock.clone(),
            moved: watch::Sender::default(),
        });
        let (counted, downloads) = (
            Arc::<Mutex<Vec<String>>>::default(),
            Arc::<Adder>::default(),
        );
        let mut world = World {
            notifications: None,
            tasks,
            downloads,
            server,
            counted,
            time,
            store,
            auth,
            nas,
        };
        let tasks = world.tasks.clone();
        world.notifications = Some(world.for_tasks(tasks));
        world
    }

    /// Another service with the same database, for the tasks of somebody else.
    fn for_tasks(&self, tasks: Arc<impl Tasks>) -> Notifications {
        let names: [(&str, &[&str]); 2] = [
            ("inside.test", &["127.0.0.1"]),
            ("outside.test", &["203.0.113.5"]),
        ];
        let (qts, count) = (self.nas.qts(), self.counted.clone());
        let setup = Setup {
            store: self.store.clone(),
            auth: self.auth.clone(),
            qts: qts.clone(),
            net: net(&names),
            // Asked again, the name leads out. Nothing is sent there
            resolver: net(&[("inside.test", &["93.184.216.34"])]),
            files: Files::new(qts),
            downloads: self.downloads.clone(),
            time: self.time.clone(),
            count: Arc::new(move |name| count.lock().unwrap().push(name.to_owned())),
        };
        let places = Places {
            telegram: self.server.url(""),
            line: self.server.url(""),
            event_log: self.nas.path("sbin/log_tool"),
        };
        Notifications::with(setup, tasks, places)
    }

    fn inner(&self) -> &Inner {
        &self.notifications().0
    }

    fn notifications(&self) -> &Notifications {
        self.notifications.as_ref().unwrap()
    }

    fn now(&self) -> i64 {
        self.time.now().unix
    }

    async fn write(&self, fill: impl FnOnce(&mut Batch)) {
        let mut batch = Batch::new();
        fill(&mut batch);
        self.store.write(batch).await.unwrap();
    }

    /// A channel that is told everything, with these secrets.
    async fn channel(
        &self,
        owner: &str,
        service: &str,
        config: Value,
        secrets: Value,
        change: impl FnOnce(&mut Channel),
    ) -> String {
        static NUMBER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let id = format!("ch_{number:010}");
        let mut channel = Channel::new(id.clone(), owner, service.to_owned(), self.now());
        channel.name = service.to_owned();
        channel.scope = "own".to_owned();
        channel.events = vec!["*".to_owned()];
        channel.config = serde_json::from_value(config).unwrap();
        change(&mut channel);
        let row = channel.into_row().unwrap();
        self.write(|batch| {
            batch.put_channel(row);
            for (field, secret) in secrets.as_object().unwrap() {
                let key = crate::send::secret_key(&id, field);
                batch.set_secret(key, secret.as_str().unwrap());
            }
        })
        .await;
        id
    }

    /// A webhook of carol's at the server.
    async fn webhook(&self, change: impl FnOnce(&mut Channel)) -> String {
        let config = json!({ "url": self.server.url("/hook") });
        let secret = json!({ "secret": "s3cret" });
        self.channel("carol", "webhook", config, secret, change)
            .await
    }

    async fn row(&self, id: &str) -> ChannelRow {
        let id = id.to_owned();
        let row = self.store.read(move |db| db.channel(&id)).await;
        row.unwrap().unwrap()
    }

    /// Newest first.
    async fn deliveries(&self, channel: &str) -> Vec<DeliveryRow> {
        let id = channel.to_owned();
        let rows = self.store.read(move |db| db.deliveries(&id, 1000)).await;
        rows.unwrap()
    }

    /// Something happens to a task.
    async fn emit(&self, kind: &str, owner: &str) -> EventRecord {
        let task = json!({
            "id": "c9e1aa",
            "name": "debian \"13\".iso",
            "kind": "url",
            "size": 663_748_608,
            "folder": "Download",
            "duration": 212,
        });
        self.emit_data(kind, owner, json!({ "task": task })).await
    }

    async fn emit_data(&self, kind: &str, owner: &str, data: Value) -> EventRecord {
        let event = self.happen(kind, owner, data).await;
        let events = [event.clone()];
        self.notifications().hand_out(&events).await.unwrap();
        event
    }

    /// Only stores the event.
    async fn happen(&self, kind: &str, owner: &str, data: Value) -> EventRecord {
        let mut batch = Batch::new();
        let event = batch.add_event(NewEvent {
            kind: kind.to_owned(),
            time: self.now(),
            owner: owner.to_owned(),
            task: String::new(),
            data: data.to_string(),
        });
        let id = self.store.write(batch).await.unwrap().id(event);
        let row = self.store.read(move |db| db.event(id)).await.unwrap();
        self.tasks.journal.announce();
        EventRecord::from(row.unwrap())
    }

    /// Sends everything that is due now.
    async fn send(&self) {
        loop {
            let _ = self.notifications().start_sending().await.unwrap();
            let mut busy = self.inner().busy.subscribe();
            if busy.borrow().is_empty() {
                return;
            }
            busy.wait_for(|busy| busy.is_empty()).await.unwrap();
        }
    }

    /// The bodies the server got.
    fn bodies(&self) -> Vec<Value> {
        let asked = self.server.asked().into_iter();
        asked.map(|asked| body(&asked)).collect()
    }
}

fn body(asked: &Asked) -> Value {
    serde_json::from_str(&asked.body).unwrap_or(Value::Null)
}

impl World {
    /// Somebody has the web interface in this language.
    async fn speaks(&self, name: &str, language: &str) {
        let (by, now) = (person(name), self.now());
        self.write(|batch| {
            batch.sign_in(name, by.role(), by.is_admin(), now);
        })
        .await;
        let prefs = BTreeMap::from([("lang".to_owned(), any(&json!(language)))]);
        let session = by.session().unwrap();
        self.auth.set_prefs(session, &prefs).await.unwrap();
    }
}

fn person(name: &str) -> Principal {
    Principal::pretend(name, name == "carol", Kind::Person)
}

fn any(value: &Value) -> Any {
    let mut any = Any::default();
    decode(value.to_string().as_bytes(), &mut any).unwrap();
    any
}

fn view(value: &impl serde::Serialize) -> Value {
    serde_json::from_str(&string(value).unwrap()).unwrap()
}
