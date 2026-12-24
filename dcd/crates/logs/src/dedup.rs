use std::fmt::Write;
use std::time::{Duration, SystemTime};

const WINDOW: Duration = Duration::from_secs(60);

/// How a line starts: the local time of this moment.
pub type Stamp = fn(SystemTime) -> String;

/// Turns messages into lines. The same message again within a minute is only
/// counted, and the count is written before the next different message, or once
/// the minute is over, so that one error that keeps happening cannot push
/// everything else out of the file.
pub struct Dedup {
    stamp: Stamp,
    /// The last message that was written, and when.
    last: Option<(String, SystemTime)>,
    /// How often it came again.
    more: u64,
}

impl Dedup {
    pub fn new(stamp: Stamp) -> Dedup {
        Dedup {
            stamp,
            last: None,
            more: 0,
        }
    }

    pub fn add(&mut self, out: &mut String, at: SystemTime, message: String) {
        if let Some((last, first_at)) = &self.last
            && *last == message
            && within(*first_at, at)
        {
            self.more += 1;
            return;
        }
        self.count(out, at);
        self.line(out, at, &message);
        self.last = Some((message, at));
    }

    /// How long a count that waits can still wait: until the minute after the
    /// first message is over, however the clock is set meanwhile.
    pub fn due(&self, now: SystemTime) -> Option<Duration> {
        let (_, first) = self.last.as_ref().filter(|_| self.more > 0)?;
        Some(WINDOW - now.duration_since(*first).unwrap_or_default().min(WINDOW))
    }

    /// Writes a count that waits, whatever the time: it is due, or it is the
    /// last chance. The next message is written in full.
    pub fn flush(&mut self, out: &mut String, at: SystemTime) {
        if self.more > 0 {
            self.count(out, at);
            self.last = None;
        }
    }

    fn count(&mut self, out: &mut String, at: SystemTime) {
        if self.more > 0 {
            let text = format!(
                "(the previous message was repeated {} more times)",
                self.more
            );
            self.line(out, at, &text);
            self.more = 0;
        }
    }

    pub fn line(&self, out: &mut String, at: SystemTime, text: &str) {
        let _ = writeln!(out, "{} {text}", (self.stamp)(at));
    }
}

/// Whether `now` is less than a minute after `first`. A clock that was set back
/// counts as over: nobody knows how long it has been.
fn within(first: SystemTime, now: SystemTime) -> bool {
    now.duration_since(first).is_ok_and(|d| d < WINDOW)
}

/// A message as it goes into the file. Names of files and answers of servers
/// end up in messages: the lines after the first are indented, so that none
/// passes for an entry of its own, and characters that would command a terminal
/// are replaced.
pub fn clean(message: &str) -> String {
    let message = message.trim_end_matches('\n');
    if !message.contains(|c: char| c.is_control()) {
        return message.to_owned();
    }
    let mut out = String::with_capacity(message.len() + 8);
    for c in message.chars() {
        match c {
            '\n' => out.push_str("\n\t"),
            '\t' => out.push(c),
            c if c.is_control() => out.push(char::REPLACEMENT_CHARACTER),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn stamp(t: SystemTime) -> String {
        format!("T{}", t.duration_since(UNIX_EPOCH).unwrap().as_secs())
    }

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn repeated_messages_are_counted() {
        let mut d = Dedup::new(stamp);
        let mut out = String::new();
        for t in 0..5 {
            d.add(&mut out, at(t), "core: engine down".into());
        }
        d.add(&mut out, at(5), "core: engine restarted".into());
        assert_eq!(
            out,
            "T0 core: engine down\nT5 (the previous message was repeated 4 more times)\nT5 core: engine restarted\n"
        );
        // A count with nothing after it
        out.clear();
        assert_eq!(d.due(at(10)), None);
        d.add(&mut out, at(10), "core: engine restarted".into());
        assert_eq!(out, "");
        assert_eq!(d.due(at(10)), Some(Duration::from_secs(55)));
        assert_eq!(d.due(at(70)), Some(Duration::ZERO));
        assert_eq!(d.due(at(1)), Some(WINDOW));
        d.flush(&mut out, at(65));
        assert_eq!(
            out,
            "T65 (the previous message was repeated 1 more times)\n"
        );
        // Written in full after that
        out.clear();
        d.add(&mut out, at(66), "core: engine restarted".into());
        assert_eq!(out, "T66 core: engine restarted\n");
        d.flush(&mut out, at(67));
        assert_eq!(out, "T66 core: engine restarted\n");
    }

    #[test]
    fn a_minute_after_the_first() {
        let mut d = Dedup::new(stamp);
        let mut out = String::new();
        for t in [0, 30, 59, 60, 61] {
            d.add(&mut out, at(t), "x".into());
        }
        assert_eq!(
            out,
            "T0 x\nT60 (the previous message was repeated 2 more times)\nT60 x\n"
        );
        // The clock is set back
        d.add(&mut out, at(5), "x".into());
        assert!(out.ends_with("T5 (the previous message was repeated 1 more times)\nT5 x\n"));
    }

    #[test]
    fn messages_stay_one_entry() {
        assert_eq!(clean("plain\n\n"), "plain");
        assert_eq!(
            clean("a\n2026/12/23 10:00:00 forged\tx"),
            "a\n\t2026/12/23 10:00:00 forged\tx"
        );
        assert_eq!(
            clean("\x1b[2J\r\0\u{85}ü"),
            "\u{fffd}[2J\u{fffd}\u{fffd}\u{fffd}ü"
        );
    }
}
