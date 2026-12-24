use std::collections::BTreeMap;

use quick_xml::events::{BytesRef, Event};
use quick_xml::reader::Reader;

/// An answer of `authLogin.cgi`: the innermost elements with their text.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Answer {
    pub fields: BTreeMap<String, String>,
    /// Every element that was opened was closed.
    pub complete: bool,
}

impl Answer {
    /// Reads what can be read, up to the first thing that is no XML. The
    /// decision hangs on it, so it takes exactly what 1.x took.
    pub fn parse(body: &[u8]) -> Answer {
        let text = match std::str::from_utf8(body) {
            Ok(text) => text,
            Err(error) => str::from_utf8(&body[..error.valid_up_to()]).unwrap_or_default(),
        };
        let mut reader = Reader::from_str(text);
        let config = reader.config_mut();
        config.allow_dangling_amp = true;
        config.allow_unmatched_ends = true;
        config.check_end_names = false;

        let mut answer = Answer::default();
        let mut open: Vec<String> = Vec::new();
        let mut text = String::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(start)) => {
                    let Some(name) = name(start.local_name().as_ref(), start.name().as_ref())
                    else {
                        break;
                    };
                    open.push(name);
                    text.clear();
                }
                Ok(Event::Empty(empty)) => {
                    let Some(name) = name(empty.local_name().as_ref(), empty.name().as_ref())
                    else {
                        break;
                    };
                    answer.keep(name, "");
                    text.clear();
                }
                Ok(Event::End(end)) => {
                    // What was opened inside and not closed ends here too
                    let ends = end.local_name();
                    loop {
                        let Some(name) = open.pop() else {
                            return answer;
                        };
                        let last = name == ends.as_ref();
                        answer.keep(name, text.trim());
                        text.clear();
                        if last {
                            break;
                        }
                    }
                }
                Ok(Event::Text(part)) => text.push_str(&part.xml10_content()),
                Ok(Event::CData(part)) => text.push_str(&part.xml10_content()),
                Ok(Event::GeneralRef(entity)) => refer(&mut text, &entity),
                Ok(Event::Decl(decl)) => {
                    let encoding = decl.encoding().and_then(Result::ok);
                    if encoding.is_some_and(|name| !name.eq_ignore_ascii_case("utf-8")) {
                        break;
                    }
                }
                Ok(Event::Comment(_) | Event::PI(_) | Event::DocType(_)) => {}
                Ok(Event::Eof) => {
                    answer.complete = open.is_empty();
                    break;
                }
                Err(_) => break,
            }
            if text.chars().any(forbidden) {
                break;
            }
        }
        answer
    }

    /// A value replaces another one of the same name unless it is empty.
    fn keep(&mut self, name: String, value: &str) {
        let known = self.fields.entry(name).or_default();
        if !value.is_empty() {
            value.clone_into(known);
        }
    }

    pub fn get(&self, name: &str) -> &str {
        self.fields.get(name).map_or("", String::as_str)
    }

    pub fn passed(&self) -> bool {
        self.get("authPassed") == "1"
    }

    pub fn user(&self) -> &str {
        match self.get("username") {
            "" => self.get("user"),
            name => name,
        }
    }

    pub fn is_admin(&self) -> bool {
        self.get("isAdmin") == "1"
    }

    /// Only an explicit no means that a session is over, and a yes needs a
    /// name. The page of a server that is busy says neither.
    pub fn usable(&self) -> bool {
        self.get("authPassed") == "0" || (self.passed() && !self.user().is_empty())
    }
}

/// The name of an element without its prefix; `None` when it cannot be one.
fn name(local: &str, full: &str) -> Option<String> {
    let first = full.chars().next()?;
    let fine = (first.is_alphabetic() || matches!(first, '_' | ':'))
        && full
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.') || !c.is_ascii());
    fine.then(|| local.to_owned())
}

/// Adds the character an entity stands for, or the entity as it is when it is
/// not one of XML's.
fn refer(text: &mut String, entity: &BytesRef<'_>) {
    if let Ok(Some(c)) = entity.resolve_char_ref() {
        text.push(c);
        return;
    }
    match &**entity {
        "amp" => text.push('&'),
        "lt" => text.push('<'),
        "gt" => text.push('>'),
        "apos" => text.push('\''),
        "quot" => text.push('"'),
        other => {
            text.push('&');
            text.push_str(other);
            text.push(';');
        }
    }
}

fn forbidden(c: char) -> bool {
    matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}')
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn answers_are_read_as_by_1_5_1() {
        for case in crate::vectors::cases("qts-answer") {
            let answer = Answer::parse(&crate::vectors::bytes(&case.input));
            let read = json!({
                "administrator": answer.is_admin(),
                "fields": answer.fields,
                "passed": answer.passed(),
                "usable": answer.usable(),
                "user": answer.user(),
            });
            assert_eq!(read, case.output.unwrap(), "{}", case.name);
        }
    }

    #[test]
    fn an_answer_that_was_cut_off_is_not_complete() {
        let whole = b"<QDocRoot><authPassed>1</authPassed><username>a</username></QDocRoot>";
        assert!(Answer::parse(whole).complete);
        for end in 1..whole.len() {
            assert!(!Answer::parse(&whole[..end]).complete, "{end}");
        }
    }
}
