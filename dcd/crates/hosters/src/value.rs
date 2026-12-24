//! The answers of the services: numbers that are sometimes texts, and times in
//! several ways.

use std::borrow::Cow;

use dcd_compat::json::{Any, AnyRef, ReadError, decode};
use dcd_compat::number::truncate;
use dcd_compat::text::{lower, trim};

/// Something in an answer, or nothing where it was looked for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Value<'a>(Option<AnyRef<'a>>);

impl<'a> From<&'a Any> for Value<'a> {
    fn from(any: &'a Any) -> Value<'a> {
        Value(Some(any.value()))
    }
}

/// Reads an answer that has to be an object, or empty.
pub(crate) fn object(text: &[u8]) -> Option<Any> {
    let mut any = Any::default();
    if trim(text).is_empty() {
        return Some(any);
    }
    match decode(text, &mut any) {
        Ok(()) => {
            let value = any.value();
            (value.is_null() || value.members().is_some()).then_some(any)
        }
        Err(ReadError::Syntax(_) | ReadError::Type(_)) => None,
    }
}

impl<'a> Value<'a> {
    /// A member of an object.
    pub fn get(self, name: &str) -> Value<'a> {
        let members = self.0.and_then(AnyRef::members).into_iter().flatten();
        Value(
            members
                .filter(|(known, _)| known == name)
                .map(|(_, value)| value)
                .last(),
        )
    }

    /// Whether it is there, be it as `null`.
    pub fn is_there(self) -> bool {
        self.0.is_some()
    }

    pub fn is_null(self) -> bool {
        self.0.is_none_or(AnyRef::is_null)
    }

    pub fn is_object(self) -> bool {
        self.0.is_some_and(|value| value.members().is_some())
    }

    pub fn is_list(self) -> bool {
        self.0.is_some_and(|value| value.items().is_some())
    }

    pub fn items(self) -> impl Iterator<Item = Value<'a>> {
        let items = self.0.and_then(AnyRef::items).into_iter().flatten();
        items.map(|item| Value(Some(item)))
    }

    fn string(self) -> Option<Cow<'a, str>> {
        self.0?.as_str()
    }

    fn number(self) -> Option<f64> {
        self.0?.as_f64()
    }

    /// A text; a number is written out as a whole one.
    pub fn text(self) -> String {
        match (self.string(), self.number()) {
            (Some(text), _) => text.into_owned(),
            (None, Some(number)) => truncate(number).to_string(),
            (None, None) => String::new(),
        }
    }

    /// A whole number, also from a text.
    pub fn whole(self) -> i64 {
        if let Some(text) = self.string() {
            return whole(&text);
        }
        match self.number() {
            Some(number) => truncate(number),
            None => i64::from(self.0.and_then(AnyRef::as_bool) == Some(true)),
        }
    }

    pub fn decimal(self) -> f64 {
        match self.string() {
            Some(text) => text.parse().unwrap_or_default(),
            None => self.number().unwrap_or_default(),
        }
    }

    pub fn is_true(self) -> bool {
        if let Some(text) = self.string() {
            return matches!(lower(&text).as_str(), "1" | "true" | "yes" | "premium");
        }
        self.0.and_then(AnyRef::as_bool).unwrap_or_default()
            || self.number().is_some_and(|number| number != 0.0)
    }

    /// Seconds since 1970, from such a number or a written time; 0 when it is
    /// neither.
    pub fn time(self) -> i64 {
        match self.whole() {
            seconds if seconds > 100_000_000 => seconds,
            _ => written_time(&self.text()).unwrap_or_default(),
        }
    }
}

/// A whole number, or the nearest one there is; 0 when it is none.
pub(crate) fn whole(text: &str) -> i64 {
    use std::num::IntErrorKind::{NegOverflow, PosOverflow};
    let number = text.trim().parse::<i64>();
    number.unwrap_or_else(|e| match e.kind() {
        PosOverflow => i64::MAX,
        NegOverflow => i64::MIN,
        _ => 0,
    })
}

/// `2026-12-31`, then maybe `T23:59:59` or ` 23:59:59`, then after a `T` the
/// time zone.
fn written_time(text: &str) -> Option<i64> {
    let digits = |text: &str| {
        let all = text.bytes().all(|c| c.is_ascii_digit());
        all.then(|| text.parse::<i64>().ok()).flatten()
    };
    let three = |text: &str, by: char| {
        let mut parts = text.split(by);
        let parts = (parts.next()?, parts.next()?, parts.next()?, parts.next());
        let (first, second, third, None) = parts else {
            return None;
        };
        let right = second.len() == 2 && third.len() == 2;
        right.then_some((digits(first)?, digits(second)?, digits(third)?))
    };
    let day = text.get(..10)?;
    let (year, month, day) = three(day, '-')?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let length = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=length).contains(&day) {
        return None;
    }
    // Years that begin in March have the odd day at their end
    let (year, month) = (year - i64::from(month < 3), (month + 9) % 12);
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + day;
    let midnight = (days - 719_469) * 86_400;
    let rest = &text[10..];
    if rest.is_empty() {
        return Some(midnight);
    }
    let clock = rest.get(1..9)?;
    let (hour, minute, second) = three(clock, ':')?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let time = midnight + hour * 3600 + minute * 60 + second;
    let zone = &rest[9..];
    let zone = match zone.strip_prefix(['.', ',']) {
        Some(fraction) => {
            let end = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
            (end.len() < fraction.len()).then_some(end)?
        }
        None => zone,
    };
    match (rest.as_bytes()[0], zone) {
        (b' ', "") | (b'T', "Z") => Some(time),
        (b'T', zone) => {
            let ahead = zone.strip_prefix('+');
            let (sign, zone) = match ahead {
                Some(zone) => (1, zone),
                None => (-1, zone.strip_prefix('-')?),
            };
            let (hours, minutes) = zone.split_once(':')?;
            let right = hours.len() == 2 && minutes.len() == 2;
            let (hours, minutes) = right.then_some((digits(hours)?, digits(minutes)?))?;
            (hours < 24 && minutes < 60).then_some(time - sign * (hours * 3600 + minutes * 60))
        }
        _ => None,
    }
}
