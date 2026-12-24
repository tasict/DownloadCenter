use dcd_compat::json::decode;
use dcd_engine::Tracker;
use serde_json::{Value, json};

use super::vectors::cases;
use super::{number, text};
use crate::health::{Health, Limits};
use crate::priority::{Candidate, automatic};
use crate::rates::RateHistory;
use crate::selection::{Entry, missing, same_files, size, union, valid};
use crate::trackers::{TrackerState, TrackerSummary};

fn health(value: &Value) -> Health {
    let mut health = Health::default();
    decode(value.to_string().as_bytes(), &mut health).unwrap();
    health
}

#[test]
fn the_health_as_before() {
    for case in cases("source-health") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        if let Some(days) = input.get("likely_dead_days") {
            let limits = Limits::new(number(&input["no_sharing_hours"]), number(days));
            assert_eq!(
                limits.no_sharing,
                number(&wanted["no_sharing"]),
                "{}",
                case.name
            );
            assert_eq!(
                limits.likely_dead,
                number(&wanted["likely_dead"]),
                "{}",
                case.name
            );
            continue;
        }
        let limits = Limits {
            no_sharing: number(&input["no_sharing"]),
            likely_dead: number(&input["likely_dead"]),
        };
        let private = input["private"].as_bool().unwrap();
        let level = health(&input["health"]).level(limits, private, number(&input["connections"]));
        assert_eq!(level.name(), wanted["level"], "{}", case.name);
        assert_eq!(level.reason(), wanted["reason"], "{}", case.name);
    }
}

fn tracker(value: &Value) -> Tracker {
    Tracker {
        url: text(&value["url"]),
        tier: number(&value["tier"]),
        contacted: value["contacted"].as_bool().unwrap(),
        updating: value["updating"].as_bool().unwrap(),
        fails: number(&value["fails"]),
        message: text(&value["message"]),
        seeds: number(&value["seeds"]),
        leechers: number(&value["leechers"]),
    }
}

fn texts(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().map(text).collect()
}

#[test]
fn trackers_are_summed_up_as_before() {
    for case in cases("tracker-summary") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        if let Some(one) = input.get("tracker") {
            assert_eq!(
                TrackerState::of(&tracker(one)).name(),
                wanted,
                "{}",
                case.name
            );
            continue;
        }
        let trackers: Vec<Tracker> = input["trackers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(tracker)
            .collect();
        let sum = TrackerSummary::new(&trackers, &texts(&input["public"]), number(&input["now"]));
        assert_eq!(json!(sum), wanted, "{}", case.name);
    }
}

#[test]
fn the_main_video_as_before() {
    for case in cases("auto-priority") {
        let files: Vec<Candidate<'_>> = (case.input.as_array().into_iter().flatten())
            .map(|file| Candidate {
                index: number(&file["Index"]),
                path: file["Path"].as_str().unwrap(),
                size: number(&file["Size"]),
                wanted: file["Wanted"].as_bool().unwrap(),
                pad: file["Pad"].as_bool().unwrap(),
            })
            .collect();
        let shown = match automatic(&files) {
            Some((priorities, main)) => {
                json!({ "main": main.index, "main_path": main.path, "priorities": priorities })
            }
            None => json!({ "main": -1, "priorities": null }),
        };
        assert_eq!(shown, case.output.unwrap(), "{}", case.name);
    }
}

#[test]
fn files_are_chosen_as_before() {
    fn files(value: &Value) -> Vec<Entry<'_>> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .map(|file| Entry {
                index: number(&file["index"]),
                path: file["path"].as_str().unwrap(),
                size: number(&file["size"]),
                pad: file.get("pad").is_some_and(|pad| pad == true),
                root: file["Root"]
                    .as_str()
                    .filter(|root| !root.is_empty())
                    .map(str::as_bytes),
            })
            .collect()
    }
    // What is empty was `null` or left out
    let list = |value: Value| {
        if value == json!([]) {
            Value::Null
        } else {
            value
        }
    };
    for case in cases("selection") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        let shown = if input.get("files").is_some() {
            let files = files(&input["files"]);
            let select: Option<Vec<i64>> = input["select"]
                .as_array()
                .map(|select| select.iter().map(number).collect());
            let kept = valid(select.as_deref(), &files);
            json!({ "size": size(kept.as_deref(), &files), "kept": kept })
        } else if input.get("a").is_some() {
            json!({ "same": same_files(&files(&input["a"]), &files(&input["b"])) })
        } else {
            let (a, b) = (texts(&input["list_a"]), texts(&input["list_b"]));
            json!({ "missing": list(json!(missing(&a, &b))), "union": list(json!(union([&a[..], &b]))) })
        };
        let wanted: Value = match wanted {
            Value::Object(object) => object
                .into_iter()
                .map(|(name, value)| (name, list(value)))
                .collect(),
            other => other,
        };
        assert_eq!(shown, wanted, "{}", case.name);
    }
}

#[test]
fn the_rate_history_as_before() {
    for case in cases("rate-history") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        let mut history = RateHistory::default();
        for sample in input["samples"].as_array().into_iter().flatten() {
            let rates = sample["rates"].as_object().into_iter().flatten();
            let rates = rates
                .map(|(owner, rate)| (owner.clone(), number(rate)))
                .collect();
            history.record(number(&sample["at"]), rates);
        }
        let owners = input["owners"].is_array().then(|| texts(&input["owners"]));
        let sum = history.sum(number(&input["now"]), |owner| {
            owners
                .as_ref()
                .is_none_or(|owners| owners.iter().any(|other| other == owner))
        });
        let nonzero: serde_json::Map<String, Value> = (sum.iter().enumerate())
            .filter(|(_, rate)| **rate != 0)
            .map(|(place, rate)| (place.to_string(), json!(rate)))
            .collect();
        assert_eq!(
            json!({ "length": sum.len(), "nonzero": nonzero }),
            wanted,
            "{}",
            case.name
        );
    }
}
