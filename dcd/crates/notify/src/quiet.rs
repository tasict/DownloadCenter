//! Hours in which a channel is silent, such as `22:00-07:00`.

const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;

/// The minutes of the day at which they begin and end; `None` when that is not
/// what the text says. They can go past midnight.
pub fn parse(text: &str) -> Option<(i64, i64)> {
    let (start, end) = text.split_once('-')?;
    Some((minutes(start)?, minutes(end)?))
}

/// A time of the day in minutes. `24:00` is its end.
fn minutes(text: &str) -> Option<i64> {
    let (hour, minute) = text.trim().split_once(':')?;
    let (hour, minute): (i64, i64) = (hour.parse().ok()?, minute.parse().ok()?);
    ((0..=24).contains(&hour) && (0..60).contains(&minute)).then_some(hour * 60 + minute)
}

/// When the silent hours end if it is silent at `now`. `offset` gives the
/// seconds local time is ahead of UTC at a Unix time.
///
/// The end counts from midnight on, so in a night in which summer time begins or
/// ends it is an hour off.
pub fn until(text: &str, now: i64, offset: impl Fn(i64) -> i64) -> Option<i64> {
    let (start, end) = parse(text)?;
    let local = now + offset(now);
    let day = local.div_euclid(DAY);
    let minute = local.rem_euclid(DAY) / MINUTE;
    let day_of_end = if start < end {
        (start..end).contains(&minute).then_some(day)
    } else if start > end && minute >= start {
        Some(day + 1)
    } else {
        (start > end && minute < end).then_some(day)
    };
    Some(midnight(day_of_end?, offset) + end * MINUTE)
}

/// The Unix time at which a day begins here, given as days since 1970.
fn midnight(day: i64, offset: impl Fn(i64) -> i64) -> i64 {
    let local = day * DAY;
    let guess = local - offset(local);
    local - offset(guess)
}
