//! What our PHP is asked, and what it answers. The answer comes from the same
//! process as the plugin, so nothing about it is certain.

use dcd_compat::text::lossy;
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::php::CACERT;
use crate::run::Found;

/// Of an answer, in bytes.
pub(crate) const MAX_ANSWER: usize = 1 << 20;
const MAX_RESULTS: usize = 200;

/// The questions.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    Search,
    Verify,
    Probe,
}

/// `common.php` knows these names. An empty text is the same as none.
#[derive(Clone, Serialize)]
pub(crate) struct Request {
    pub mode: Mode,
    pub entry: String,
    pub class: String,
    pub account: bool,
    pub keyword: String,
    pub category: &'static str,
    pub limit: usize,
    pub username: String,
    pub password: String,
    pub user_agent: String,
    /// The authorities of the system, and the merged ones.
    pub capath: &'static str,
    pub cainfo: &'static str,
    /// For the self-check: an address that must not be reached.
    pub direct: String,
}

impl Request {
    pub fn new(mode: Mode) -> Request {
        Request {
            mode,
            entry: String::new(),
            class: String::new(),
            account: false,
            keyword: String::new(),
            category: "",
            limit: 0,
            username: String::new(),
            password: String::new(),
            user_agent: String::new(),
            capath: "",
            cainfo: "",
            direct: String::new(),
        }
    }

    /// Tells PHP which authorities there are.
    pub fn trust(&mut self, system: bool, merged: bool) {
        self.capath = if system {
            crate::layout::AUTHORITIES
        } else {
            ""
        };
        self.cainfo = if merged { CACERT } else { "" };
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Answer {
    /// Whether the plugin got to its end.
    pub ok: bool,
    results: Vec<Value>,
    pub verified: Option<bool>,
    pub probe: Option<Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Result {
    title: String,
    download: String,
    size: Option<Number>,
    date: String,
    page: String,
    hash: String,
    seeds: Option<Number>,
    leechs: Option<Number>,
    category: String,
}

impl Answer {
    pub fn read(answer: &[u8]) -> Option<Answer> {
        serde_json::from_str(&lossy(answer)).ok()
    }

    /// The results whose fields have the right types, cut to what is sensible.
    pub fn found(self) -> Vec<Found> {
        let results = self.results.into_iter();
        let results = results.filter_map(|result| serde_json::from_value(result).ok());
        results.map(found).take(MAX_RESULTS).collect()
    }
}

fn found(result: Result) -> Found {
    Found {
        title: cut(result.title, 1000),
        download: cut(result.download, 4096),
        page: cut(result.page, 2048),
        hash: cut(result.hash, 100),
        category: cut(result.category, 100),
        date: cut(result.date, 100),
        size: count(result.size),
        seeders: count(result.seeds),
        leechers: count(result.leechs),
    }
}

fn cut(mut text: String, max: usize) -> String {
    text.truncate(text.floor_char_boundary(max));
    text
}

/// A negative number is how our PHP says that it does not know.
fn count(number: Option<Number>) -> Option<u64> {
    const MAX: f64 = (1_u64 << 62) as f64;
    let number = number?.as_f64()?;
    (0.0..=MAX).contains(&number).then_some(number as u64)
}
