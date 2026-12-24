//! What a list said about each task the last time. A page asks for its list
//! every other second, and most tasks are as they were.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dcd_api::Error;
use dcd_compat::json;
use dcd_core::{Task, TaskAnswer};

use super::tasks::View;

/// For so many callers at a time, those who asked last.
const CALLERS: usize = 3;
/// The most text for one of them; what is beyond that is written anew each
/// time. A task takes less than 1 KiB.
const ROOM: usize = 2 << 20;
/// Nobody looks any more after that time. A text is no older either: whether a
/// folder is the top of a volume can change without the task or the shares.
const KEPT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Lists(Mutex<Vec<List>>);

/// The texts for one caller. Only the one request that has it uses it.
pub struct List {
    pub view: View,
    used: Instant,
    begun: Instant,
    texts: HashMap<String, Text>,
    size: usize,
}

struct Text {
    /// As long as it is here, no other task can have its place in memory: the
    /// same place is the same task, unchanged.
    task: Arc<Task>,
    rank: i64,
    json: Vec<u8>,
}

impl Lists {
    /// The texts for a caller who sees tasks like this.
    pub fn take(&self, view: View) -> List {
        let mut lists = self.lists();
        let known = lists.iter().position(|list| list.view.is_like(&view));
        let known = known.map(|at| lists.swap_remove(at));
        known
            .filter(|list| list.begun.elapsed() < KEPT)
            .unwrap_or_else(|| List {
                view,
                used: Instant::now(),
                begun: Instant::now(),
                texts: HashMap::new(),
                size: 0,
            })
    }

    /// Keeps them for the next time.
    pub fn keep(&self, mut list: List) {
        list.used = Instant::now();
        let mut lists = self.lists();
        // Two requests of one caller may have been under way
        lists.retain(|other| !other.view.is_like(&list.view));
        while lists.len() >= CALLERS {
            let oldest = (0..lists.len()).min_by_key(|at| lists[*at].used);
            lists.swap_remove(oldest.unwrap_or(0));
        }
        lists.push(list);
    }

    /// Drops what nobody asked for in a while.
    pub fn forget(&self) {
        self.lists().retain(|list| list.used.elapsed() < KEPT);
    }

    fn lists(&self) -> std::sync::MutexGuard<'_, Vec<List>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl List {
    /// Appends what the list says about a task: its answer with this rank.
    pub fn write(&mut self, out: &mut Vec<u8>, task: &Arc<Task>, rank: i64) -> Result<(), Error> {
        if let Some(text) = self.texts.get(&task.hash)
            && Arc::ptr_eq(&text.task, task)
            && text.rank == rank
        {
            out.extend_from_slice(&text.json);
            return Ok(());
        }
        let answer = TaskAnswer {
            queue_rank: rank,
            ..self.view.task(task)
        };
        let begin = out.len();
        json::append(out, &answer).map_err(|_| Error::internal())?;
        let json = out[begin..].to_vec();
        if self.size + json.len() > ROOM {
            return Ok(());
        }
        self.size += json.len();
        let text = Text {
            task: task.clone(),
            rank,
            json,
        };
        if let Some(former) = self.texts.insert(task.hash.clone(), text) {
            self.size -= former.json.len();
        }
        Ok(())
    }

    /// Drops the texts of tasks that are gone or not as they were.
    pub fn tidy<'a>(&mut self, now: impl Fn(&str) -> Option<&'a Arc<Task>>) {
        let size = &mut self.size;
        self.texts.retain(|hash, text| {
            let stays = now(hash).is_some_and(|task| Arc::ptr_eq(task, &text.task));
            if !stays {
                *size -= text.json.len();
            }
            stays
        });
    }
}

#[cfg(test)]
mod tests {
    use dcd_core::Files;
    use dcd_i18n::Language;
    use dcd_qts::Qts;

    use super::*;

    fn view(user: &str) -> View {
        let files = Files::new(Qts::default());
        View::of(files, user, Language::ENGLISH)
    }

    fn task(name: &str) -> Arc<Task> {
        let mut task = Task::default();
        task.hash = "a".repeat(40);
        task.name = name.to_owned();
        Arc::new(task)
    }

    fn text(list: &mut List, task: &Arc<Task>, rank: i64) -> String {
        let mut out = Vec::new();
        list.write(&mut out, task, rank).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_task_that_changed_is_written_anew() {
        let mut list = Lists::default().take(view("admin"));
        let mut one = task("one");
        let first = text(&mut list, &one, 1);
        assert!(first.contains(r#""name":"one""#), "{first}");
        assert_eq!(text(&mut list, &one, 1), first);
        assert!(text(&mut list, &one, 2).contains(r#""queue_rank":2"#));
        // As the coordinator changes a task others are looking at
        Arc::make_mut(&mut one).name = "two".to_owned();
        assert!(text(&mut list, &one, 2).contains(r#""name":"two""#));
        assert_eq!(list.texts.len(), 1);
        let last = text(&mut list, &one, 2);
        assert_eq!(list.size, last.len());

        list.tidy(|_| Some(&one));
        assert_eq!(list.texts.len(), 1);
        list.tidy(|_| None);
        assert_eq!((list.texts.len(), list.size), (0, 0));
    }

    #[test]
    fn no_text_gets_old() {
        let lists = Lists::default();
        let mut list = lists.take(view("admin"));
        text(&mut list, &task("one"), 0);
        list.begun -= KEPT;
        lists.keep(list);
        assert_eq!(lists.take(view("admin")).texts.len(), 0);
    }

    #[test]
    fn no_more_than_there_is_room_for() {
        let mut list = Lists::default().take(view("admin"));
        let long = "x".repeat(ROOM);
        assert!(text(&mut list, &task(&long), 0).len() > ROOM);
        assert_eq!(list.size, 0);
    }

    #[test]
    fn for_those_who_asked_last() {
        let lists = Lists::default();
        for user in ["alice", "bob", "alice", "carol", "dave"] {
            let mut list = lists.take(view(user));
            text(&mut list, &task("one"), 0);
            lists.keep(list);
        }
        let known = |user| lists.take(view(user)).texts.len();
        assert_eq!(
            ["alice", "bob", "carol", "dave", "dave"].map(known),
            [1, 0, 1, 1, 0]
        );
    }
}
