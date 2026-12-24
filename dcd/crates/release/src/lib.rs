//! The rules of a release, in one place for the updater and the release tool:
//! asset names, `SHA256SUMS` and its ed25519 signature, version ordering, the
//! signed `release.json`, the notes taken from the changelog and the feed.
//!
//! Versions that are already installed verify new releases with their own copy
//! of these rules, so they can be extended but not changed.
//!
//! Nothing here uses the network or keeps files: whoever has the content of
//! an asset passes it in.

#![forbid(unsafe_code)]

mod feed;
mod fields;
mod info;
mod notes;
mod signature;
mod sums;
mod version;

pub use feed::{
    Asset, Feed, FeedAsset, FeedError, FeedRelease, Open, Release, ReleaseError, build_feed,
    check_info, check_release, manifest,
};
pub use info::{Channel, Info, InfoError};
pub use notes::{NotesError, notes};
pub use signature::{KeyError, KeyFiles, PublicKey, SignatureError, SigningKey};
pub use sums::{CheckError, Sums, SumsError, check_set, format_sums, hash, parse_sums};
pub use version::{compare, is_prerelease, is_version, package_name};

/// The package architectures every release has.
pub const ARCHITECTURES: [&str; 4] = ["x86_64", "arm_64", "arm-x41", "arm-x31"];

/// The list of the files of a release with their SHA-256.
pub const SUMS_NAME: &str = "SHA256SUMS";

/// The signature of that list.
pub const SIGNATURE_NAME: &str = "SHA256SUMS.sig";

/// What clients need to know before they install a release. It is in the
/// list, so it is signed too.
pub const INFO_NAME: &str = "release.json";
