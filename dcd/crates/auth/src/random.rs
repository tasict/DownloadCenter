use std::fmt;

use ring::rand::{SecureRandom, SystemRandom};

/// The system has no random numbers to give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoRandom;

impl fmt::Display for NoRandom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the system gives no random numbers")
    }
}

impl std::error::Error for NoRandom {}

const SMALL: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
const MIXED: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Characters of `from`, each as likely as the others.
fn pick(length: usize, from: &[u8]) -> Result<String, NoRandom> {
    let random = SystemRandom::new();
    // Bytes above the last whole round would favour the first characters
    let whole = 256 - 256 % from.len();
    let mut text = String::with_capacity(length);
    let mut bytes = [0; 64];
    while text.len() < length {
        random.fill(&mut bytes).map_err(|_| NoRandom)?;
        let fine = bytes.iter().map(|byte| usize::from(*byte));
        let picked = fine
            .filter(|byte| *byte < whole)
            .map(|byte| char::from(from[byte % from.len()]));
        text.extend(picked.take(length - text.len()));
    }
    Ok(text)
}

/// An id nobody can guess, after a prefix.
pub fn random_id(prefix: &str, length: usize) -> Result<String, NoRandom> {
    Ok(format!("{prefix}{}", pick(length, SMALL)?))
}

/// Digits, for a code somebody types.
pub fn random_digits(length: usize) -> Result<String, NoRandom> {
    pick(length, b"0123456789")
}

/// The secret part of a token.
pub(crate) fn secret() -> Result<String, NoRandom> {
    pick(43, MIXED)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn every_character_comes_up_as_often() {
        for from in [SMALL, MIXED, b"0123456789"] {
            let text = pick(100_000, from).unwrap();
            let mut counts: HashMap<u8, u32> = HashMap::new();
            for byte in text.bytes() {
                *counts.entry(byte).or_default() += 1;
            }
            assert_eq!((text.len(), counts.len()), (100_000, from.len()));
            let expected = 100_000 / from.len() as u32;
            for (byte, count) in counts {
                assert!(from.contains(&byte));
                // More than seven standard deviations
                assert!(count.abs_diff(expected) < expected / 5, "{byte}: {count}");
            }
        }
    }

    #[test]
    fn their_form() {
        let id = random_id("tk_", 32).unwrap();
        assert!(id.starts_with("tk_") && id.len() == 35);
        assert_eq!(random_digits(6).unwrap().len(), 6);
        assert_ne!(secret().unwrap(), secret().unwrap());
    }
}
