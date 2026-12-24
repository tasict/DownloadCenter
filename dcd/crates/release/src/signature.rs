use std::fmt;
use std::io;

use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, Ed25519KeyPair, KeyPair};

use crate::fields::fields;
use crate::sums::hex;
use crate::{SIGNATURE_NAME, SUMS_NAME};

const PUBLIC: &str = "dcrelease-ed25519";
const PRIVATE: &str = "dcrelease-ed25519-private";

/// Reads what the installed versions read.
static BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical)
        .with_decode_allow_trailing_bits(true),
);

/// Why a key file cannot be used. It names the kind of key that was expected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// It is something else.
    Other(&'static str),
    /// The key in it is not one.
    Damaged(&'static str),
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyError::Other(kind) => write!(f, "not a {kind} key"),
            KeyError::Damaged(kind) => write!(f, "damaged {kind} key"),
        }
    }
}

impl std::error::Error for KeyError {}

fn parse_key<const N: usize>(file: &[u8], kind: &'static str) -> Result<[u8; N], KeyError> {
    let (parts, _) = fields(file);
    let [found, key] = parts[..] else {
        return Err(KeyError::Other(kind));
    };
    if found != kind.as_bytes() {
        return Err(KeyError::Other(kind));
    }
    let key = BASE64.decode(key).ok();
    let key = key.and_then(|key| key.try_into().ok());
    key.ok_or(KeyError::Damaged(kind))
}

/// The key that signatures of releases are checked with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicKey([u8; 32]);

impl PublicKey {
    /// Reads a key file: `dcrelease-ed25519 <base64>`.
    pub fn parse(file: &[u8]) -> Result<PublicKey, KeyError> {
        parse_key(file, PUBLIC).map(PublicKey)
    }

    /// The key itself.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The name of the key, the start of its SHA-256. Signatures have it, so
    /// that one made with another key is reported as such.
    pub fn id(&self) -> String {
        hex(&digest::digest(&digest::SHA256, &self.0).as_ref()[..8])
    }

    /// Checks a signature file against the exact bytes of a list.
    pub fn verify(&self, sums: &[u8], signature: &[u8]) -> Result<(), SignatureError> {
        let (parts, _) = fields(signature);
        let [b"ed25519", key, signature] = parts[..] else {
            return Err(SignatureError::Other);
        };
        if key != self.id().as_bytes() {
            return Err(SignatureError::Key {
                found: String::from_utf8_lossy(key).into_owned(),
                expected: self.id(),
            });
        }
        let signature = BASE64.decode(signature).ok();
        let signature = signature.filter(|signature| signature.len() == 64);
        let signature = signature.ok_or(SignatureError::Damaged)?;
        let key = signature::UnparsedPublicKey::new(&signature::ED25519, &self.0);
        let result = key.verify(sums, &signature);
        result.map_err(|_| SignatureError::List)
    }
}

/// Why a list is not signed as it has to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignatureError {
    /// The file is no signature.
    Other,
    /// It was made with another key.
    Key {
        /// The name of that key.
        found: String,
        /// The name of the right one.
        expected: String,
    },
    /// The signature in it is not one.
    Damaged,
    /// It is not one of this list.
    List,
}

impl fmt::Display for SignatureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(SIGNATURE_NAME)?;
        match self {
            SignatureError::Other => f.write_str(" is not a dcrelease signature"),
            SignatureError::Key { found, expected } => {
                write!(f, " was made with key {found}, expected {expected}")
            }
            SignatureError::Damaged => f.write_str(" is damaged"),
            SignatureError::List => write!(f, " does not match {SUMS_NAME}"),
        }
    }
}

impl std::error::Error for SignatureError {}

/// The key that releases are signed with. Only the release tool has one.
pub struct SigningKey(Ed25519KeyPair);

impl SigningKey {
    /// Reads a key file: `dcrelease-ed25519-private <base64>`, the seed and
    /// the public key.
    pub fn parse(file: &[u8]) -> Result<SigningKey, KeyError> {
        let key: [u8; 64] = parse_key(file, PRIVATE)?;
        let (seed, public) = key.split_at(32);
        let pair = Ed25519KeyPair::from_seed_and_public_key(seed, public);
        pair.map(SigningKey).map_err(|_| KeyError::Damaged(PRIVATE))
    }

    /// The key that checks what this one signs.
    pub fn public(&self) -> PublicKey {
        let mut key = [0; 32];
        key.copy_from_slice(self.0.public_key().as_ref());
        PublicKey(key)
    }

    /// The signature file for the exact bytes of a list:
    /// `ed25519 <key id> <base64>`.
    pub fn sign(&self, sums: &[u8]) -> String {
        let signature = BASE64.encode(self.0.sign(sums));
        format!("ed25519 {} {signature}\n", self.public().id())
    }
}

/// The two files of a new key.
pub struct KeyFiles {
    /// What [`PublicKey::parse`] reads.
    pub public: String,
    /// What [`SigningKey::parse`] reads. Whoever has it can sign releases.
    pub private: String,
}

impl KeyFiles {
    /// Makes a key that nobody has had before.
    pub fn generate() -> io::Result<KeyFiles> {
        let mut seed = [0; 32];
        let filled = SystemRandom::new().fill(&mut seed);
        filled.map_err(|_| io::Error::other("the system gives no random numbers"))?;
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed);
        let pair = pair.map_err(|_| io::Error::other("the system gives no usable seed"))?;
        let public = pair.public_key().as_ref();
        Ok(KeyFiles {
            public: format!("{PUBLIC} {}\n", BASE64.encode(public)),
            private: format!("{PRIVATE} {}\n", BASE64.encode([&seed, public].concat())),
        })
    }
}
