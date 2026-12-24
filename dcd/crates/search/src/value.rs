//! Numbers, dates and titles as the sites write them.

/// The longest title, in characters.
pub(crate) const MAX_TITLE: usize = 300;

/// A count or a size, `None` when it is none or negative.
pub(crate) fn number(text: &str) -> Option<i64> {
    let text = text.trim();
    if let Ok(number) = text.parse::<i64>() {
        return (number >= 0).then_some(number);
    }
    // Beyond this the sizes of torrents cannot be added up any more
    const LIMIT: f64 = (1u64 << 62) as f64;
    let number = float(text)?;
    (0.0..LIMIT).contains(&number).then_some(number as i64)
}

/// A number with a fraction or an exponent; underscores can stand between its
/// digits.
pub(crate) fn float(text: &str) -> Option<f64> {
    if !text.contains('_') {
        return text.parse().ok();
    }
    let bytes = text.as_bytes();
    let digit = |at: Option<usize>| {
        at.and_then(|at| bytes.get(at))
            .is_some_and(u8::is_ascii_digit)
    };
    let between_digits = |(at, _)| digit(usize::checked_sub(at, 1)) && digit(Some(at + 1));
    if !text.match_indices('_').all(between_digits) {
        return None;
    }
    text.replace('_', "").parse().ok()
}

/// Cleans a title: no control characters, none that turn the direction of the
/// text around, one space between words, and not longer than a line or two.
pub(crate) fn title(text: &str) -> String {
    let shown = |c: &char| {
        !matches!(
            c,
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{feff}'
        ) && (c.is_whitespace() || !c.is_control())
    };
    let mut out = String::new();
    let mut length = 0;
    let mut space = false;
    for c in text.chars().filter(shown) {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            length += 1;
            space = false;
        }
        if length >= MAX_TITLE {
            break;
        }
        out.push(c);
        length += 1;
    }
    out.truncate(out.trim_end().len());
    out
}

/// A point in time in Unix seconds: seconds or milliseconds as a number, a date
/// with or without a time, or what feeds use; 0 when it is none of these or
/// before 1970. Without a zone it is UTC, and so is a zone given by name.
pub(crate) fn date(text: &str) -> i64 {
    let text = text.trim();
    if let Some(number) = number(text) {
        // No date in seconds is that far away
        return if number > 100_000_000_000 {
            number / 1000
        } else {
            number
        };
    }
    let text = text.as_bytes();
    iso(text).or_else(|| mail(text)).unwrap_or_default().max(0)
}

/// `2026-11-01`, alone or with a time.
fn iso(text: &[u8]) -> Option<i64> {
    let mut rest = Rest(text);
    let year = rest.digits(4, 4)?;
    rest.skip(b"-")?;
    let month = rest.digits(2, 2)?;
    rest.skip(b"-")?;
    let day = days(year, month, rest.digits(2, 2)?)?;
    let zone_allowed = match rest.0 {
        [] => return Some(day * 86_400),
        [b'T', ..] => {
            rest.skip(b"T")?;
            true
        }
        _ => {
            rest.spaces()?;
            false
        }
    };
    let time = rest.time(true)?;
    let zone = match rest.0 {
        [] => 0,
        b"Z" if zone_allowed => 0,
        [sign, ..] if zone_allowed => {
            rest.skip(&[*sign])?;
            let hours = rest.digits(2, 2)?;
            rest.skip(b":")?;
            zone(*sign, hours, rest.digits(2, 2)?, rest)?
        }
        _ => return None,
    };
    Some(day * 86_400 + time - zone)
}

/// `Mon, 2 Jan 2006 15:04:05 -0700` and what is seen in its place.
fn mail(text: &[u8]) -> Option<i64> {
    const DAYS: &[u8] = b"sunmontuewedthufrisat";
    const MONTHS: &[u8] = b"janfebmaraprmayjunjulaugsepoctnovdec";
    let mut rest = Rest(text);
    let weekday = rest.0.first().is_some_and(u8::is_ascii_alphabetic);
    if weekday {
        rest.name(DAYS)?;
        rest.skip(b",")?;
        rest.spaces()?;
    }
    let day = rest.digits(1, 2)?;
    rest.spaces()?;
    let month = rest.name(MONTHS)?;
    rest.spaces()?;
    let day = days(rest.digits(4, 4)?, month, day)?;
    rest.spaces()?;
    let start = rest;
    let (time, seconds) = match rest.time(true) {
        Some(time) => (time, true),
        // The short form is only known with a weekday
        None if weekday => {
            rest = start;
            (rest.time(false)?, false)
        }
        None => return None,
    };
    if rest.0.is_empty() {
        return (weekday && seconds).then_some(day * 86_400 + time);
    }
    rest.spaces()?;
    let zone = match rest.0 {
        [sign @ (b'+' | b'-'), digits @ ..] if digits.len() == 4 => {
            rest.skip(&[*sign])?;
            zone(*sign, rest.digits(2, 2)?, rest.digits(2, 2)?, rest)?
        }
        // What the letters mean is not known: "CST" is six hours behind or
        // eight ahead
        name if weekday && seconds && is_zone_name(name) => 0,
        _ => return None,
    };
    Some(day * 86_400 + time - zone)
}

fn is_zone_name(name: &[u8]) -> bool {
    let offset = |text: &[u8]| match text {
        [b'+' | b'-', digits @ ..] => {
            let digits = std::str::from_utf8(digits).ok();
            digits.is_some_and(|d| {
                d.bytes().all(|c| c.is_ascii_digit()) && d.parse::<u64>().is_ok_and(|h| h <= 23)
            })
        }
        _ => false,
    };
    match name {
        b"ChST" | b"MeST" | b"WITA" | b"GMT" | b"UTC" => true,
        [b'G', b'M', b'T', rest @ ..] => offset(rest),
        [b'+' | b'-', ..] => name.len() >= 3 && offset(name),
        _ => {
            name.iter().all(u8::is_ascii_uppercase)
                && (name.len() == 3 || matches!(name.len(), 4 | 5) && name.ends_with(b"T"))
        }
    }
}

fn zone(sign: u8, hours: i64, minutes: i64, rest: Rest<'_>) -> Option<i64> {
    let seconds = hours * 3600 + minutes * 60;
    if !rest.0.is_empty() || hours > 24 || minutes > 60 {
        return None;
    }
    match sign {
        b'+' => Some(seconds),
        b'-' => Some(-seconds),
        _ => None,
    }
}

/// The days from 1970 to a day of the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> Option<i64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=last).contains(&day) {
        return None;
    }
    // Years that begin in March have the leap day at their end
    let (year, month) = match month {
        1 | 2 => (year - 1, month + 9),
        _ => (year, month - 3),
    };
    let before = year * 365 + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    Some(before + (month * 153 + 2) / 5 + day - 1 - 719_468)
}

/// What is left of a date.
#[derive(Clone, Copy)]
struct Rest<'a>(&'a [u8]);

impl Rest<'_> {
    fn digits(&mut self, least: usize, most: usize) -> Option<i64> {
        let count = self.0.iter().take_while(|c| c.is_ascii_digit()).count();
        let (digits, rest) = self.0.split_at(count.min(most));
        self.0 = rest;
        (digits.len() >= least).then(|| {
            digits
                .iter()
                .fold(0, |number, c| number * 10 + i64::from(c - b'0'))
        })
    }

    fn skip(&mut self, text: &[u8]) -> Option<()> {
        self.0 = self.0.strip_prefix(text)?;
        Some(())
    }

    fn spaces(&mut self) -> Option<()> {
        let count = self.0.iter().take_while(|c| **c == b' ').count();
        self.0 = &self.0[count..];
        (count > 0).then_some(())
    }

    /// The place, from 1, of a name in a text of names with three letters.
    fn name(&mut self, names: &[u8]) -> Option<i64> {
        let (name, rest) = self.0.split_at_checked(3)?;
        self.0 = rest;
        let place = names
            .chunks(3)
            .position(|known| known.eq_ignore_ascii_case(name))?;
        i64::try_from(place + 1).ok()
    }

    /// A time of day, in seconds; fractions are left out.
    fn time(&mut self, with_seconds: bool) -> Option<i64> {
        let hours = self.digits(1, 2)?;
        self.skip(b":")?;
        let minutes = self.digits(2, 2)?;
        let mut seconds = 0;
        if with_seconds {
            self.skip(b":")?;
            seconds = self.digits(2, 2)?;
            if let [b'.' | b',', b'0'..=b'9', ..] = self.0 {
                self.0 = &self.0[1..];
                let count = self.0.iter().take_while(|c| c.is_ascii_digit()).count();
                self.0 = &self.0[count..];
            }
        }
        (hours < 24 && minutes < 60 && seconds < 60)
            .then_some(hours * 3600 + minutes * 60 + seconds)
    }
}
