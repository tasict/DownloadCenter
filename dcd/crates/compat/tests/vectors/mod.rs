//! Reads the files in `tests/vectors` at the root of the repository (its
//! README describes them). Other crates include this file for their tests.

#![allow(dead_code)]

use std::path::Path;

use serde_json::{Map, Value};

pub struct Case {
    /// The name of the case or its place, for messages.
    pub name: String,
    pub input: Value,
    pub output: Result<Value, String>,
}

pub fn cases(topic: &str) -> Vec<Case> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/vectors")
        .join(format!("{topic}.json"));
    let text = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let list: Vec<Map<String, Value>> = serde_json::from_slice(&text).unwrap();
    let cases: Vec<Case> = list
        .into_iter()
        .enumerate()
        .map(|(i, mut case)| Case {
            name: match case.get("name") {
                Some(name) => format!("{topic} {i} ({})", name.as_str().unwrap()),
                None => format!("{topic} {i}"),
            },
            input: case.remove("input").unwrap(),
            output: match case.remove("error") {
                Some(error) => Err(error.as_str().unwrap().to_owned()),
                None => Ok(case.remove("output").unwrap()),
            },
        })
        .collect();
    assert!(!cases.is_empty());
    cases
}

/// A string of a case, which need not be UTF-8.
pub fn bytes(value: &Value) -> Vec<u8> {
    match value {
        Value::String(text) => text.clone().into_bytes(),
        Value::Object(object) if object.len() == 1 => unhex(object["hex"].as_str().unwrap()),
        _ => panic!("no string: {value}"),
    }
}

/// The key of an object, which need not be UTF-8 either.
pub fn key(key: &str) -> Vec<u8> {
    match key.strip_prefix("hex:") {
        Some(digits) => unhex(digits),
        None => key.as_bytes().to_vec(),
    }
}

/// How a case writes these bytes.
pub fn value(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => serde_json::json!({ "hex": hex(bytes) }),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(digits: &str) -> Vec<u8> {
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap())
        .collect()
}

/// Input that is described by its parts.
pub fn assemble(parts: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts.as_array().unwrap() {
        if let Some(files) = part.get("files") {
            for i in 0..files.as_u64().unwrap() {
                let name = format!("f{i}");
                out.extend(format!("d6:lengthi{i}e4:pathl{}:{name}ee", name.len()).bytes());
            }
            continue;
        }
        let repeat = part.get("repeat").map_or(1, |n| n.as_u64().unwrap());
        out.extend(bytes(&part["text"]).repeat(repeat as usize));
    }
    out
}

/// Random numbers that are the same in every run.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Random {
        Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    /// A number below `limit`.
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % limit.max(1) as u64) as usize
    }

    /// The text with a few bytes changed, cut out, repeated, or taken from
    /// `other`.
    pub fn damage(&mut self, text: &[u8], other: &[u8]) -> Vec<u8> {
        let mut out = text.to_vec();
        for _ in 0..=self.below(3) {
            let from = self.below(out.len() + 1);
            let to = from + self.below((out.len() - from + 1).min(40));
            match self.below(6) {
                0 if from < out.len() => out[from] ^= 1 << self.below(8),
                1 if from < out.len() => out[from] = self.below(256) as u8,
                2 => out.truncate(from),
                3 => drop(out.drain(from..to)),
                4 => {
                    let part = out[from..to].repeat(1 + self.below(4));
                    out.splice(from..from, part);
                }
                _ => {
                    let start = self.below(other.len() + 1);
                    let end = start + self.below((other.len() - start + 1).min(40));
                    out.splice(from..to, other[start..end].iter().copied());
                }
            }
        }
        out
    }
}

/// Calls `run` with damaged versions of the texts.
pub fn damaged(texts: &[Vec<u8>], rounds: usize, mut run: impl FnMut(&[u8])) {
    let mut random = Random::new(rounds as u64);
    for round in 0..rounds {
        let text = &texts[round % texts.len()];
        let other = &texts[random.below(texts.len())];
        let text = random.damage(text, other);
        run(&text);
    }
}
