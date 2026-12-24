//! Events: the list for whoever asks now and then, and the stream for whoever
//! wants to hear at once.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use dcd_api::{Answer, Api, Call, Error, Object, routes};
use dcd_auth::{Address, Auth, Principal, Scope, random_id};
use dcd_core::{EventRecord, Events, Journal, Viewer};
use dcd_qts::Clock;
use http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONNECTION, CONTENT_TYPE, HeaderName, USER_AGENT,
};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use super::{looking, number};

/// A browser cannot send a token with the request for a stream, so a program
/// gets a ticket for one with its token first.
const TICKET_SECONDS: u64 = 30;
/// The most tickets at a time; one more and the oldest is not good any more.
const TICKETS: usize = 1000;
/// The most streams of one caller; one more ends the oldest.
const STREAMS: usize = 8;
/// How often a silent stream says that it is still there.
const ALIVE: Duration = Duration::from_secs(25);
/// How often an open stream looks whether its caller may still listen.
const LOOK: Duration = Duration::from_secs(120);

pub struct Listening {
    auth: Auth,
    clock: Arc<dyn Clock>,
    journal: Journal,
    tickets: Mutex<VecDeque<Ticket>>,
    /// By the token or the session they were opened with, the oldest first.
    /// Dropping one ends the stream.
    streams: Mutex<HashMap<String, VecDeque<oneshot::Sender<()>>>>,
}

struct Ticket {
    id: String,
    caller: Principal,
    until: Instant,
}

impl Listening {
    pub fn new(auth: Auth, clock: Arc<dyn Clock>, journal: Journal) -> Listening {
        Listening {
            auth,
            clock,
            journal,
            tickets: Mutex::default(),
            streams: Mutex::default(),
        }
    }

    /// Whom a ticket was for. It is good once.
    fn redeem(&self, id: &str) -> Option<Principal> {
        let mut tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        let at = tickets.iter().position(|ticket| ticket.id == id)?;
        let ticket = tickets.remove(at)?;
        (Instant::now() <= ticket.until).then_some(ticket.caller)
    }

    /// Makes room for another stream of the caller. What comes back resolves
    /// when it has to make room itself.
    fn begin(&self, caller: &Principal) -> oneshot::Receiver<()> {
        let of = match (caller.token(), caller.session_id()) {
            (Some(token), _) => format!("token {}", token.id),
            (None, Some(session)) => format!("session {}", session.as_str()),
            (None, None) => format!("account {}", caller.user()),
        };
        let mut streams = self.streams.lock().unwrap_or_else(PoisonError::into_inner);
        streams.retain(|_, open| {
            open.retain(|stream| !stream.is_closed());
            !open.is_empty()
        });
        let open = streams.entry(of).or_default();
        while open.len() >= STREAMS {
            open.pop_front();
        }
        let (stream, over) = oneshot::channel();
        open.push_back(stream);
        over
    }
}

pub fn serve(api: &mut Api, listening: &Arc<Listening>) {
    api.serve(routes::EVENTS, listening, list);
    api.serve(routes::EVENT_TICKET, listening, ticket);
    api.serve(routes::EVENT_STREAM, listening, stream);
}

fn viewer(caller: &Principal) -> Viewer<'_> {
    Viewer {
        user: caller.user(),
        admin: caller.is_admin(),
        all_tasks: caller.sees_all(),
    }
}

async fn list(own: &Listening, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let after = call.query("after");
    let after = (!after.is_empty()).then(|| number(&after));
    let limit = number(&call.query("limit"));
    let page = own.journal.page(after, limit, viewer(by)).await?;
    let mut object = Object::default();
    object.set("events", &page.events);
    object.set("last_id", &page.last_id);
    let wishes = call.wishes();
    looking(move || wishes.shape(object)).await
}

async fn ticket(own: &Listening, by: &Principal, _: &mut Call) -> Result<Answer, Error> {
    let id = random_id("tk_", 32).map_err(|_| Error::internal())?;
    let now = Instant::now();
    let mut tickets = own.tickets.lock().unwrap_or_else(PoisonError::into_inner);
    // They are in the order in which they end
    while tickets.len() >= TICKETS || tickets.front().is_some_and(|ticket| ticket.until < now) {
        tickets.pop_front();
    }
    tickets.push_back(Ticket {
        id: id.clone(),
        caller: by.clone(),
        until: now + Duration::from_secs(TICKET_SECONDS),
    });
    let mut object = Object::default();
    object.set("ticket", &id);
    object.set("expires_in", &TICKET_SECONDS);
    Ok(object.into())
}

async fn stream(own: &Listening, _: (), call: &mut Call) -> Result<Answer, Error> {
    let ticket = call.query("ticket");
    let caller = if !ticket.is_empty() {
        let invalid = || Error::new(401, "ticket_invalid", "The ticket is invalid or expired");
        let caller = own.redeem(&ticket).ok_or_else(invalid)?;
        // From where it is used now, and as long as it was not revoked since
        let agent = call.header(&USER_AGENT).into_owned();
        own.auth.refresh(&caller, call.address(), &agent).await?
    } else if !call.header(&AUTHORIZATION).is_empty() {
        let message = "Use POST /events/ticket and pass ?ticket=";
        return Err(Error::new(400, "use_ticket", message));
    } else {
        let caller = own.auth.authenticate(call.headers(), call.peer()).await;
        caller.map_err(|denied| denied.refusal)?
    };
    if !caller.can(Scope::EventsRead) {
        let message = "The token lacks the scope events:read";
        return Err(Error::new(403, "insufficient_scope", message));
    }

    let newest = own.journal.last_id().await?;
    let last = call.header(&HeaderName::from_static("last-event-id"));
    let from = match last.parse() {
        Ok(last @ 1..) => newest.min(last),
        _ => newest,
    };
    let (out, answer) = mpsc::channel(4);
    let over = own.begin(&caller);
    let listener = Listener {
        auth: own.auth.clone(),
        clock: own.clock.clone(),
        caller,
        address: call.address().clone(),
        agent: call.header(&USER_AGENT).into_owned(),
        out,
    };
    // It ends with the connection, with the right to listen, or with dcd
    tokio::spawn(listener.tell(own.journal.after(from), newest, over));
    Ok(Answer::stream(answer)
        .with_header(CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .with_header(CACHE_CONTROL, "no-cache, no-transform")
        .with_header(HeaderName::from_static("x-accel-buffering"), "no")
        .with_header(CONNECTION, "keep-alive"))
}

/// Who listens to a stream.
struct Listener {
    auth: Auth,
    clock: Arc<dyn Clock>,
    caller: Principal,
    address: Address,
    agent: String,
    out: mpsc::Sender<Bytes>,
}

impl Listener {
    async fn tell(self, events: Events, newest: i64, over: oneshot::Receiver<()>) {
        tokio::select! {
            _ = self.tell_all(events, newest) => {}
            // Something is only ever dropped there
            _ = over => {}
            () = self.out.closed() => {}
        }
    }

    /// `None` when there is nobody to tell any more.
    async fn tell_all(&self, mut events: Events, newest: i64) -> Option<()> {
        // What the caller missed comes before the greeting
        while events.position() < newest {
            let missed = events.next().await?;
            self.send(missed).await?;
        }
        self.say("retry: 5000\n: connected\n\n".to_owned()).await?;
        let regularly = |every| {
            let mut ticks = interval_at(Instant::now() + every, every);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            ticks
        };
        let (mut alive, mut look) = (regularly(ALIVE), regularly(LOOK));
        loop {
            tokio::select! {
                news = events.next() => self.send(news?).await?,
                _ = alive.tick() => {
                    self.say(format!(": ping {}\n\n", self.clock.unix())).await?;
                }
                _ = look.tick() => {
                    let caller = self.auth.refresh(&self.caller, &self.address, &self.agent);
                    let caller = caller.await.ok()?;
                    if !caller.sees_like(&self.caller) || !caller.can(Scope::EventsRead) {
                        return None;
                    }
                }
            }
        }
    }

    async fn send(&self, events: Vec<EventRecord>) -> Option<()> {
        let mut text = String::new();
        for event in events {
            if let Some(event) = event.seen_by(viewer(&self.caller)) {
                let data = dcd_compat::json::string(&event).ok()?;
                let line = format!("id: {}\nevent: {}\ndata: {data}\n\n", event.id, event.kind);
                text.push_str(&line);
            }
        }
        if text.is_empty() {
            return Some(());
        }
        self.say(text).await
    }

    async fn say(&self, text: String) -> Option<()> {
        self.out.send(text.into()).await.ok()
    }
}
