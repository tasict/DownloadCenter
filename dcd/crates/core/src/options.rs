//! What is stored about a task besides its columns, as JSON.

use dcd_compat::json::{self, Any};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::health::Health;
use crate::priority::Priorities;

/// The options of a task, with the names and in the order in which the 1.x
/// daemon writes them; what is empty is left out. A 1.x daemon can open the
/// database again: it drops a name it does not know the next time it writes the
/// task, so a new one may only hold what can be done without.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Options {
    /// The indices of the chosen files; empty for all.
    #[serde(skip_serializing_if = "is_default")]
    pub select: Vec<i64>,
    #[serde(skip_serializing_if = "is_default")]
    pub priorities: Priorities,
    /// Give the main video of a magnet link priority once its files are known.
    #[serde(skip_serializing_if = "is_default")]
    pub auto_prio: bool,
    /// Added by hand or from another link of the same torrent.
    #[serde(skip_serializing_if = "is_default")]
    pub trackers: Vec<String>,
    /// The public tracker list at the time it was added.
    #[serde(skip_serializing_if = "is_default")]
    pub public_trackers: Vec<String>,
    /// Getting the file list of a magnet link since then.
    #[serde(skip_serializing_if = "is_default")]
    pub meta_since: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
    #[serde(skip_serializing_if = "is_default")]
    pub headers: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub sequential: bool,
    /// The user's own limits, in bytes per second.
    #[serde(skip_serializing_if = "is_default")]
    pub max_down: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub max_up: i64,
    /// `auto`, `none`, `id` or `manual`.
    #[serde(skip_serializing_if = "is_default")]
    pub account_mode: String,
    #[serde(skip_serializing_if = "is_default")]
    pub account_id: String,
    /// The file-hosting service that resolves the link.
    #[serde(skip_serializing_if = "is_default")]
    pub hoster: String,
    #[serde(skip_serializing_if = "is_default")]
    pub hoster_account: String,
    /// The link that was shared; `source` is what it led to first.
    #[serde(skip_serializing_if = "is_default")]
    pub orig_url: String,
    #[serde(skip_serializing_if = "is_default")]
    pub expires_at: i64,
    /// The address the link leads to at present, with the headers it needs.
    #[serde(skip_serializing_if = "is_default")]
    pub direct: String,
    #[serde(skip_serializing_if = "is_default")]
    pub direct_headers: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub no_pages: bool,
    /// How often in a row the link was resolved again after a failure.
    #[serde(skip_serializing_if = "is_default")]
    pub retries: i64,
    /// How often in a row the download was tried again by itself.
    #[serde(skip_serializing_if = "is_default")]
    pub auto_retries: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub retry_at: i64,
    /// Where the data is moved, written before the move starts.
    #[serde(skip_serializing_if = "is_default")]
    pub move_src: String,
    #[serde(skip_serializing_if = "is_default")]
    pub move_dst: String,
    #[serde(skip_serializing_if = "is_default")]
    pub move_at: i64,
    /// The name of a torrent's data at its destination when it is not the
    /// torrent's.
    #[serde(skip_serializing_if = "is_default")]
    pub root: String,
    /// Removed together with its data.
    #[serde(skip_serializing_if = "is_default")]
    pub data_deleted: bool,
    /// Check the data the next time it is added to the engine.
    #[serde(skip_serializing_if = "is_default")]
    pub check: bool,
    /// The file name the user chose.
    #[serde(skip_serializing_if = "is_default")]
    pub out: String,
    /// Imported, with its data in the folder of the official package.
    #[serde(skip_serializing_if = "is_default")]
    pub official: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub magnet: String,
    #[serde(skip_serializing_if = "is_default")]
    pub resume_file: String,
    /// When data moved last.
    #[serde(skip_serializing_if = "is_default")]
    pub last_active: i64,
    /// Empty for automatic, `none`, or the id of a proxy.
    #[serde(skip_serializing_if = "is_default")]
    pub proxy: String,
    /// Added by a program: kept away from the NAS itself whoever the owner is.
    #[serde(skip_serializing_if = "is_default")]
    pub guarded: bool,
    /// Those of `trackers` that were added by a program, or by a regular user:
    /// the engine must not reach the NAS itself through them.
    #[serde(skip_serializing_if = "is_default")]
    pub guarded_trackers: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub skip_cert_check: bool,
    /// Data of that name was in this destination folder when it was added.
    #[serde(skip_serializing_if = "is_default")]
    pub adopt_from: String,
    /// The engine took over the data at the destination.
    #[serde(skip_serializing_if = "is_default")]
    pub adopted: bool,
    /// Settings changed that the engine has not confirmed. It hears of them
    /// again when the daemon was started since.
    #[serde(skip_serializing_if = "is_default")]
    pub untold: bool,
    /// Some of its files still have to follow the others to the destination.
    #[serde(skip_serializing_if = "is_default")]
    pub follows: bool,
    /// How many bytes the files have that were chosen last, until the engine
    /// has counted them.
    #[serde(skip_serializing_if = "is_default")]
    pub wanted: i64,
    /// Removed, and what it left behind is not deleted yet. The daemon may have
    /// been away since: a file that changed after the removal is somebody
    /// else's.
    #[serde(skip_serializing_if = "is_default")]
    pub cleanup: bool,
    /// What another version wrote. Kept as it is.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

/// Names the fields once for reading and for telling the others apart.
macro_rules! fields {
    ($($field:ident),* $(,)?) => {
        dcd_compat::json_fields!(Options { $($field),* });
        const KNOWN: &[&str] = &[$(stringify!($field)),*];
    };
}

fields!(
    select,
    priorities,
    auto_prio,
    trackers,
    public_trackers,
    meta_since,
    health,
    headers,
    sequential,
    max_down,
    max_up,
    account_mode,
    account_id,
    hoster,
    hoster_account,
    orig_url,
    expires_at,
    direct,
    direct_headers,
    no_pages,
    retries,
    auto_retries,
    retry_at,
    move_src,
    move_dst,
    move_at,
    root,
    data_deleted,
    check,
    out,
    official,
    magnet,
    resume_file,
    last_active,
    proxy,
    guarded,
    guarded_trackers,
    skip_cert_check,
    adopt_from,
    adopted,
    untold,
    follows,
    wanted,
    cleanup,
);

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Options {
    /// Reads the column of a task. What cannot be read is left out, as the 1.x
    /// daemon did: a task is not lost over one option.
    pub fn parse(text: &str) -> Options {
        let mut options = Options::default();
        let mut all = Any::default();
        // The error says which option was left out; there is nobody to tell
        let _ = json::decode(text.as_bytes(), &mut options);
        if json::decode(text.as_bytes(), &mut all).is_ok() {
            options.other = unknown(&all, KNOWN);
        }
        options
    }

    /// The column of a task.
    pub fn to_json(&self) -> String {
        json::string(self).unwrap_or_default()
    }
}

/// The members of an object that have none of these names.
pub(crate) fn unknown(object: &Any, known: &[&str]) -> Map<String, Value> {
    let members = object.value().members().into_iter().flatten();
    members
        .filter(|(name, _)| !known.iter().any(|known| known.eq_ignore_ascii_case(name)))
        .filter_map(|(name, value)| {
            Some((
                name.into_owned(),
                serde_json::from_str(&value.to_string()).ok()?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field that is missing in the list would be read as an unknown one, and
    /// written twice.
    #[test]
    fn every_field_is_known() {
        let full = r#"{"select":[1],"priorities":{"1":7},"auto_prio":true,"trackers":["a"],"public_trackers":["b"],"meta_since":1,"health":{"stalled_secs":1},"headers":["c"],"sequential":true,"max_down":1,"max_up":1,"account_mode":"id","account_id":"d","hoster":"e","hoster_account":"f","orig_url":"g","expires_at":1,"direct":"h","direct_headers":["i"],"no_pages":true,"retries":1,"auto_retries":1,"retry_at":1,"move_src":"j","move_dst":"k","move_at":1,"root":"l","data_deleted":true,"check":true,"out":"m","official":true,"magnet":"n","resume_file":"o","last_active":1,"proxy":"p","guarded":true,"guarded_trackers":["r"],"skip_cert_check":true,"adopt_from":"q","adopted":true,"untold":true,"follows":true,"wanted":1,"cleanup":true}"#;
        let options = Options::parse(full);
        assert!(options.other.is_empty(), "{:?}", options.other);
        assert_eq!(options.to_json(), full);
        assert_eq!(full.matches("\":").count() - 2, KNOWN.len());
    }

    #[test]
    fn unknown_names_are_kept() {
        let text = r#"{"root":"x","later":{"b":[1,2.5,"<é>"],"a":null},"Flag":true}"#;
        let options = Options::parse(text);
        assert_eq!(options.root, "x");
        let again: Value = serde_json::from_str(&options.to_json()).unwrap();
        assert_eq!(again, serde_json::from_str::<Value>(text).unwrap());
    }
}
