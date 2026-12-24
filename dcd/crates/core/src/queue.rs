//! Changing the order of the queue. Positions run from 1; the tasks are given
//! in their order ([`in_order`](crate::in_order)).

use std::collections::{BTreeMap, HashSet};

use dcd_compat::json::Any;

use crate::error::Error;
use crate::plan::{Rules, Slot, slots};
use crate::state::{Clock, State};
use crate::task::Task;
use crate::timetable::Mode;

/// Where to put a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Top,
    Bottom,
    /// Past the next one the user sees.
    Up,
    Down,
    /// The position; the last one when there are fewer tasks.
    Number(usize),
}

impl Place {
    /// From a request: a word, or a number from 1.
    pub fn parse(text: &str) -> Result<Place, Error> {
        match text {
            "top" => Ok(Place::Top),
            "bottom" => Ok(Place::Bottom),
            "up" => Ok(Place::Up),
            "down" => Ok(Place::Down),
            text => leading_number(text)
                .filter(|number| *number > 0)
                .map(Place::Number)
                .ok_or(Error::BadPosition),
        }
    }
}

/// What a text begins with, as 1.x read it: white space before the number and
/// anything after it do not matter.
fn leading_number(text: &str) -> Option<usize> {
    let text = text.trim_start();
    let text = text.strip_prefix('+').unwrap_or(text);
    let digits = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    text[..digits].parse().ok()
}

/// The new positions of the tasks that get another one, by their id.
pub type Positions = BTreeMap<String, i64>;

/// Moves a task. `sees` says which tasks the user sees.
pub fn rearrange(
    order: &[&Task],
    hash: &str,
    place: Place,
    sees: impl Fn(&Task) -> bool,
) -> Result<Positions, Error> {
    let at = order
        .iter()
        .position(|task| task.hash == hash)
        .ok_or(Error::NotFound)?;
    let mut list = order.to_vec();
    let to = match place {
        Place::Top => 0,
        Place::Bottom => list.len() - 1,
        Place::Number(number) => number.clamp(1, list.len()) - 1,
        Place::Up | Place::Down => {
            let seen = |other: &usize| sees(list[*other]);
            let other = match place {
                Place::Up => (0..at).rev().find(seen),
                _ => (at + 1..list.len()).find(seen),
            };
            if let Some(other) = other {
                // They change places, and those between them stay
                list.swap(at, other);
            }
            return Ok(positions(&list));
        }
    };
    let task = list.remove(at);
    list.insert(to, task);
    Ok(positions(&list))
}

/// What moving tasks does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub positions: Positions,
    /// The tasks that get a slot for downloading by it, and those that lose
    /// theirs, by their id.
    pub started: Vec<String>,
    pub stopped: Vec<String>,
}

/// Where a block of tasks goes.
#[derive(Clone, Copy, Debug)]
pub struct Near<'a> {
    pub anchor: &'a str,
    pub after: bool,
}

/// The task a request names in `before` or `after`, and whether it is `after`.
/// One of them, and not both.
pub fn anchor(body: &Any) -> Option<(String, bool)> {
    let named = |wanted: &str| {
        let members = body.value().members().into_iter().flatten();
        let last = members.filter(|(name, _)| name == wanted).last();
        last.and_then(|(_, id)| id.as_str())
    };
    let (id, after) = match (named("before"), named("after")) {
        (Some(id), None) => (id, false),
        (None, Some(id)) => (id, true),
        _ => return None,
    };
    (!id.is_empty()).then(|| (id.into_owned(), after))
}

/// Puts tasks right before or after another one, as a block in their own order.
/// Tasks the user does not see are left out, of the answer too.
pub fn move_near(
    order: &[&Task],
    hashes: &[String],
    near: Near<'_>,
    sees: impl Fn(&Task) -> bool,
    (mode, rules, clock): (Mode, &Rules, Clock),
) -> Result<Moved, Error> {
    let is_anchor = |task: &&Task| task.hash == near.anchor && sees(task);
    let anchor = order.iter().position(is_anchor).ok_or(Error::NotFound)?;
    let wanted: HashSet<&str> = hashes.iter().map(String::as_str).collect();
    let moves = |task: &Task| wanted.contains(task.hash.as_str()) && sees(task);
    if !order.iter().any(|task| moves(task)) {
        return Err(Error::NotFound);
    }
    if moves(order[anchor]) {
        return Err(Error::BadPosition);
    }
    let (block, rest): (Vec<&Task>, Vec<&Task>) = order.iter().partition(|task| moves(task));
    let split = order[..anchor].iter().filter(|task| !moves(task)).count();
    let split = split + usize::from(near.after);
    let list = [&rest[..split], &block, &rest[split..]].concat();

    let holds = |list: &[&Task]| -> HashSet<String> {
        let slots = slots(list, mode, rules, clock);
        let held = list
            .iter()
            .zip(slots)
            .filter(|(_, slot)| *slot == Slot::Holds);
        held.map(|(task, _)| task.hash.clone()).collect()
    };
    let (before, now) = (holds(order), holds(&list));
    let gained = |by: &HashSet<String>, over: &HashSet<String>| {
        let hashes = list
            .iter()
            .filter(|task| sees(task))
            .map(|task| task.hash.clone());
        hashes
            .filter(|hash| by.contains(hash) && !over.contains(hash))
            .collect()
    };
    Ok(Moved {
        positions: positions(&list),
        started: gained(&now, &before),
        stopped: gained(&before, &now),
    })
}

fn positions(list: &[&Task]) -> Positions {
    let places = list.iter().zip(1..);
    places
        .filter(|(task, position)| task.position != *position)
        .map(|(task, position)| (task.hash.clone(), position))
        .collect()
}

/// The place of each task that waits for a slot among those of its kind, from
/// 1, whoever they belong to.
pub fn ranks(order: &[&Task]) -> BTreeMap<String, i64> {
    let mut counts = [0; 3];
    let waiting = order
        .iter()
        .filter(|task| task.state == State::Queued && !task.user_paused);
    waiting
        .map(|task| {
            let count = &mut counts[task.kind as usize];
            *count += 1;
            (task.hash.clone(), *count)
        })
        .collect()
}
