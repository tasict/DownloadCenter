//! Sizes, times and numbers as people read them.

use dcd_i18n::{Language, text};

/// At most so many characters, with `…` in the place of the rest.
pub fn truncate(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

pub fn size(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut number = bytes as f64 / 1024.0;
    let mut unit = 0;
    while number >= 1024.0 && unit < UNITS.len() - 1 {
        number /= 1024.0;
        unit += 1;
    }
    let decimals = usize::from(number < 100.0);
    format!("{number:.decimals$} {}", UNITS[unit])
}

pub fn speed(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 KB/s".to_owned();
    }
    size(bytes) + "/s"
}

pub fn duration(language: Language, seconds: i64) -> String {
    let say = |key, numbers: &[i64]| {
        let numbers: Vec<String> = numbers.iter().map(i64::to_string).collect();
        let numbers: Vec<&str> = numbers.iter().map(String::as_str).collect();
        text(language, key, &numbers)
    };
    match seconds {
        ..60 => say("{0} sec", &[seconds]),
        60..3600 => say("{0} min {1} sec", &[seconds / 60, seconds % 60]),
        3600..86400 => say("{0} hr {1} min", &[seconds / 3600, seconds % 3600 / 60]),
        _ => say(
            "{0} days {1} hr",
            &[seconds / 86400, seconds % 86400 / 3600],
        ),
    }
}

/// `2M`, `500K`, `1.5MB/s` or `off` in KiB per second, with 0 for off.
pub fn parse_rate(text: &str) -> Option<i64> {
    let text = text.trim().to_uppercase();
    if matches!(text.as_str(), "OFF" | "0" | "NONE" | "關") {
        return Some(0);
    }
    let text = text.strip_suffix("/S").unwrap_or(&text);
    let text = text.strip_suffix('B').unwrap_or(text);
    let units = [('G', 1_048_576.0), ('M', 1024.0), ('K', 1.0)];
    let mut units = units.iter();
    let with_unit = units.find_map(|(unit, factor)| Some((text.strip_suffix(*unit)?, *factor)));
    let (number, factor) = with_unit.unwrap_or((text, 1.0));
    let number = parse_number(number.trim()).filter(|number| *number > 0.0)?;
    let rate = number * factor + 0.5;
    (rate < i64::MAX as f64).then_some(rate as i64)
}

/// A decimal number, which can have a `_` between two digits.
fn parse_number(text: &str) -> Option<f64> {
    let digit = |at: usize| text.as_bytes().get(at).is_some_and(u8::is_ascii_digit);
    let mut separators = text.match_indices('_');
    let fine = separators.all(|(at, _)| at > 0 && digit(at - 1) && digit(at + 1));
    fine.then(|| text.replace('_', "").parse().ok())?
}

/// A number out of the details of an event, as templates write it: a large or
/// a small one with an exponent of two digits or more.
pub fn number(value: f64) -> String {
    let scientific = format!("{value:e}");
    let parts = scientific.split_once('e');
    match parts.and_then(|(digits, exponent)| Some((digits, exponent.parse::<i32>().ok()?))) {
        Some((digits, exponent)) if !(-4..6).contains(&exponent) => {
            format!("{digits}e{exponent:+03}")
        }
        _ => value.to_string(),
    }
}
