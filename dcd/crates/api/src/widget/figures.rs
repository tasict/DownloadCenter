//! Sizes, speeds and times as the page writes them (`fsize`, `fspeed` and
//! `feta` in `dom.js`).

use dcd_i18n::{Language, text};

use super::{DAY, local};

const KIB: i64 = 1 << 10;
const MIB: i64 = 1 << 20;
const GIB: i64 = 1 << 30;
const TIB: i64 = 1 << 40;

pub(super) fn size(bytes: i64) -> String {
    let of = |unit: i64| bytes as f64 / unit as f64;
    match bytes {
        TIB.. => format!("{:.2} TB", of(TIB)),
        _ if bytes >= 10 * GIB => format!("{:.1} GB", of(GIB)),
        GIB.. => format!("{:.2} GB", of(GIB)),
        _ if bytes >= 100 * MIB => format!("{:.0} MB", of(MIB)),
        MIB.. => format!("{:.1} MB", of(MIB)),
        KIB.. => format!("{} KB", of(KIB).round()),
        _ => format!("{} B", bytes.max(0)),
    }
}

pub(super) fn speed(bytes: i64) -> String {
    match bytes {
        ..=0 => "0 KB/s".to_owned(),
        _ => format!("{}/s", size(bytes)),
    }
}

pub(super) fn time_left(language: Language, seconds: i64) -> String {
    let say = |key, numbers: &[i64]| {
        let numbers = Vec::from_iter(numbers.iter().map(i64::to_string));
        text(
            language,
            key,
            &Vec::from_iter(numbers.iter().map(String::as_str)),
        )
    };
    let (minutes, hours, days) = (seconds / 60, seconds / 3600, seconds / DAY);
    if seconds < 60 {
        say("{0} s left", &[seconds])
    } else if hours < 1 {
        say("{0} min left", &[minutes])
    } else if days < 2 {
        say("{0} h {1} min left", &[hours, minutes % 60])
    } else if seconds > 30 * DAY {
        say("More than 30 days left", &[])
    } else {
        say("{0} days left", &[days])
    }
}

/// A time of the day, with the date when it is not within a day.
pub(super) fn clock(time: i64, now: i64) -> String {
    let at = local(time);
    let clock = format!("{:02}:{:02}", at.hour, at.minute);
    if time - now <= DAY {
        clock
    } else {
        format!("{:02}-{:02} {clock}", at.month, at.day)
    }
}

/// At most so many characters, with "…" where the rest was.
pub(super) fn cut(text: &str, longest: usize) -> String {
    if text.chars().count() <= longest {
        return text.to_owned();
    }
    let kept = text.chars().take(longest - 1);
    kept.chain(['…']).collect()
}
