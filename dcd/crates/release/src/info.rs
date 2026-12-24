use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::INFO_NAME;
use crate::version::is_2_or_later;

/// The content of `release.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    /// The version of the release.
    #[serde(deserialize_with = "null_is_default")]
    pub version: String,
    /// The layout of its database. Releases that do not say it have 1.
    #[serde(deserialize_with = "null_is_default")]
    pub schema: i64,
    /// What the release was made for. Versions before 2.0.0 do not say it,
    /// and do not read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
}

/// What a release was made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// To be installed by everybody.
    Release,
    /// To try the updater, or anything that is unknown here.
    #[serde(other)]
    Test,
}

/// Why `release.json` does not belong to a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InfoError {
    /// It cannot be read; what is wrong with it.
    Json(String),
    /// It is that of another version.
    Version(String),
    /// It does not say that this version is meant for everybody.
    Channel(String),
}

impl fmt::Display for InfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InfoError::Json(error) => f.write_str(error),
            InfoError::Version(version) => write!(f, "{INFO_NAME} is for {version}"),
            InfoError::Channel(version) => {
                write!(f, "{INFO_NAME} does not say that {version} is a release")
            }
        }
    }
}

impl std::error::Error for InfoError {}

impl Info {
    /// Reads the file. Unknown members are ignored, so that later versions
    /// can add some.
    pub fn parse(text: &[u8]) -> Result<Info, InfoError> {
        serde_json::from_slice(text).map_err(|error| InfoError::Json(error.to_string()))
    }

    /// Checks that the file is the one of a version, and that this is a
    /// release for everybody.
    ///
    /// The signature alone does not say that: packages made to try the
    /// updater have been signed with the same key. Since 2.0.0 a release has
    /// to say it is one, and one that says nothing is refused.
    pub fn check(&self, version: &str) -> Result<(), InfoError> {
        let strict = is_2_or_later(version);
        if self.version != version && (strict || !self.version.is_empty()) {
            return Err(InfoError::Version(self.version.clone()));
        }
        if strict && self.channel != Some(Channel::Release) {
            return Err(InfoError::Channel(version.to_owned()));
        }
        Ok(())
    }

    /// The layout of the database that the release reads.
    pub fn schema(&self) -> i64 {
        if self.schema > 0 { self.schema } else { 1 }
    }
}

/// Reads `null` like a member that is not there.
pub(crate) fn null_is_default<'de, T, D>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::deserialize(deserializer).map(Option::unwrap_or_default)
}
