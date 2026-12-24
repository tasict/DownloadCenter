//! The 7×24 timetable.

/// What the timetable allows in an hour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Full,
    /// With the lower speed limits.
    Limited,
    /// Nothing runs.
    Off,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Full => "full",
            Mode::Limited => "limited",
            Mode::Off => "off",
        }
    }
}

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
const WEEK_HOURS: i64 = 7 * 24;

/// A mode for each hour of the week.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timetable {
    enabled: bool,
    /// From Monday, 0:00.
    hours: [Mode; WEEK_HOURS as usize],
}

/// The mode at a time, and what comes after it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Phase {
    pub mode: Mode,
    /// When it changes, in Unix time, and to what. `None` when it never does.
    pub next: Option<(i64, Mode)>,
}

impl Timetable {
    /// From the stored form: a text per day from Monday, with a digit per hour:
    /// 0 for off, 2 for limited, anything else for full speed.
    pub fn new(enabled: bool, days: &[String; 7]) -> Timetable {
        let mut hours = [Mode::Full; WEEK_HOURS as usize];
        for (day, hours) in days.iter().zip(hours.chunks_mut(24)) {
            for (digit, hour) in day.bytes().zip(hours) {
                *hour = match digit {
                    b'0' => Mode::Off,
                    b'2' => Mode::Limited,
                    _ => Mode::Full,
                };
            }
        }
        Timetable { enabled, hours }
    }

    /// The mode at a Unix time; `offset` gives the seconds local time is ahead
    /// of UTC at a Unix time. The answer holds until the next change, which is
    /// to the second, so there is no need to ask again before.
    pub fn phase(&self, now: i64, offset: impl Fn(i64) -> i64) -> Phase {
        let mode = self.mode(now, &offset);
        if !self.enabled || self.hours.iter().all(|hour| *hour == mode) {
            return Phase { mode, next: None };
        }
        // The only hour of its kind can be the one that summer time skips
        let end = now + 2 * WEEK_HOURS * HOUR + DAY;
        let mut at = now;
        while at < end {
            at = next_hour(at, &offset);
            let next = self.mode(at, &offset);
            if next != mode {
                return Phase {
                    mode,
                    next: Some((at, next)),
                };
            }
        }
        Phase { mode, next: None }
    }

    fn mode(&self, now: i64, offset: impl Fn(i64) -> i64) -> Mode {
        if !self.enabled {
            return Mode::Full;
        }
        let local = now + offset(now);
        // 1970 began on a Thursday
        let day = (local.div_euclid(DAY) + 3).rem_euclid(7);
        let hour = local.rem_euclid(DAY) / HOUR;
        self.hours[(day * 24 + hour) as usize]
    }
}

/// When the clock on the wall shows another hour than at `now`, or jumps
/// before that.
fn next_hour(now: i64, offset: impl Fn(i64) -> i64) -> i64 {
    let ahead = offset(now);
    let (mut same, mut next) = (now, now + HOUR - (now + ahead).rem_euclid(HOUR));
    if offset(next) == ahead {
        return next;
    }
    // Summer time begins or ends in between. Not everywhere at a full hour
    while next - same > 1 {
        let middle = same + (next - same) / 2;
        if offset(middle) == ahead {
            same = middle;
        } else {
            next = middle;
        }
    }
    next
}
