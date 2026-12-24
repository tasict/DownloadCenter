//! A task as the API lists it: the order of the fields, and which are left
//! out when they are empty.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub proto: String,
    pub source: String,
    pub owner: String,
    pub state: String,
    pub user_paused: bool,
    pub sched_paused: bool,
    #[serde(skip_serializing_if = "empty")]
    pub seed_waiting: bool,
    pub wake_time: i64,
    pub position: i64,
    pub size: i64,
    pub done: i64,
    pub progress: f64,
    pub down_rate: i64,
    pub up_rate: i64,
    pub eta: i64,
    pub peers: i64,
    pub seeds: i64,
    pub ratio: f64,
    pub up_total: i64,
    pub active_secs: i64,
    pub created_at: i64,
    pub started_at: i64,
    pub finished_at: i64,
    pub error: Option<Map<String, Value>>,
    pub folder: String,
    pub move_to: String,
    pub location: String,
    #[serde(skip_serializing_if = "empty")]
    pub in_temp: bool,
    pub auto_remove: String,
    pub files_total: i64,
    pub files_chosen: i64,
    pub is_folder: bool,
    pub comment: String,
    pub engine: String,
    #[serde(skip_serializing_if = "empty")]
    pub hoster: String,
    pub sequential: bool,
    #[serde(skip_serializing_if = "empty")]
    pub imported: bool,
    pub caller: String,
    #[serde(skip_serializing_if = "empty")]
    pub diag_code: String,
    #[serde(skip_serializing_if = "empty")]
    pub proxy: String,
    #[serde(skip_serializing_if = "empty")]
    pub skip_cert_check: Option<bool>,
    #[serde(skip_serializing_if = "empty")]
    pub proxy_name: String,
    #[serde(skip_serializing_if = "empty")]
    pub proxy_error: String,
    #[serde(skip_serializing_if = "empty")]
    pub removed_at: i64,
    #[serde(skip_serializing_if = "empty")]
    pub queue_rank: i64,
    #[serde(skip_serializing_if = "empty")]
    pub private: bool,
    #[serde(skip_serializing_if = "empty")]
    pub peers_known: Option<i64>,
    #[serde(skip_serializing_if = "empty")]
    pub no_peers_since: Option<i64>,
    #[serde(skip_serializing_if = "empty")]
    pub peer_searches: Option<i64>,
    #[serde(skip_serializing_if = "empty")]
    pub metadata_since: Option<i64>,
    #[serde(skip_serializing_if = "empty")]
    pub tracker_count: Option<i64>,
    #[serde(skip_serializing_if = "empty")]
    pub public_missing: Option<i64>,
    #[serde(skip_serializing_if = "empty")]
    pub source_health: String,
    #[serde(skip_serializing_if = "empty")]
    pub bitfield: String,
    #[serde(skip_serializing_if = "empty")]
    pub pieces: i64,
}

fn empty<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}
