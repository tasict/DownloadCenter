//! The cases of `tests/vectors`, made with the 1.5.1 daemon.

use dcd_compat::text::lossy;
use serde_json::{Value, json};

use crate::answer::{content_range, is_page, response_name};
use crate::control::Aria2;
use crate::failure::{Failure, Then};
use crate::redirect::{same_origin, target};
use crate::wire::{CertificateReason, CurlError, Head, Outcome, Refused};

use super::vectors::{self, bytes, cases, damaged, value};

#[test]
fn aria2_control() {
    let mut inputs = Vec::new();
    for case in cases("aria2-control") {
        let input = bytes(&case.input);
        let read = Aria2::read(&input).map(
            |a| json!({"bits": {"hex": vectors::hex(a.bits)}, "piece": a.piece, "total": a.total}),
        );
        match case.output {
            Ok(mut output) => {
                let bits = vectors::hex(&bytes(&output["bits"]));
                output["bits"] = json!({ "hex": bits });
                assert_eq!(read, Some(output), "{}", case.name);
            }
            Err(e) => {
                assert_eq!(e, "not an aria2 control file");
                assert_eq!(read, None, "{}", case.name);
            }
        }
        inputs.push(input);
    }
    // Whatever is there, nothing is read past the end
    damaged(&inputs, 20_000, |data| {
        let _ = Aria2::read(data);
    });
}

#[test]
fn redirects() {
    for case in cases("url-redirect") {
        let text = |key: &str| case.input[key].as_str().unwrap().to_owned();
        let (from, location) = (text("from"), text("location"));
        let result = target(&from, &location)
            .map(|to| json!({"same_origin": same_origin(&from, &to), "to": to}))
            .map_err(|e| format!("{}: {}", e.code, e.message));
        assert_eq!(result, case.output, "{}", case.name);
    }
}

#[test]
fn responses() {
    for case in cases("url-response") {
        let lines = case.input["headers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let head = Head {
            id: 1,
            status: case.input["status"].as_u64().unwrap().try_into().unwrap(),
            headers: lines
                .iter()
                .map(|l| lossy(&bytes(l)).into_owned())
                .collect(),
            length: None,
            time: None,
        };
        let url = case.input["url"].as_str().unwrap();
        let range = content_range(&head);
        let mut result = json!({
            "name": value(response_name(&head, url).as_bytes()),
            "page": is_page(head.header("Content-Type")),
            "ranged": range.is_some(),
        });
        if let Some((start, total)) = range {
            result["start"] = start.into();
            result["total"] = total.into();
        }
        assert_eq!(result, case.output.unwrap(), "{}", case.name);
    }
}

/// The reason 1.5.1 read out of the message of libcurl or OpenSSL. dc-dl tells
/// it now.
fn reason_of(message: &str) -> CertificateReason {
    let message = message.to_lowercase();
    let says = |parts: &[&str]| parts.iter().any(|part| message.contains(part));
    // The first one quotes names, and those can contain the other words
    if says(&["subject name", "hostname mismatch"]) {
        CertificateReason::OtherHost
    } else if says(&[
        "local issuer",
        "get issuer certificate",
        "verify the first certificate",
    ]) {
        CertificateReason::Incomplete
    } else if says(&["self-signed", "self signed"]) {
        CertificateReason::SelfSigned
    } else if says(&["has expired", "not yet valid"]) {
        CertificateReason::Expired
    } else {
        CertificateReason::Other
    }
}

fn described(failure: &Failure) -> Value {
    json!({
        "code": failure.code,
        "message": failure.message,
        "transient": failure.then == Then::Reconnect,
        "per_connection": failure.crowded,
        "restart": matches!(failure.then, Then::StartOver { .. }),
        "no_ranges": failure.then == Then::StartOver { without_ranges: true },
    })
}

#[test]
fn failures() {
    for case in cases("url-failure") {
        let input = &case.input;
        let failure = match input.get("curl").and_then(Value::as_u64) {
            Some(code) => {
                let text = input["message"].as_str().unwrap_or_default().to_owned();
                let outcome = match code {
                    60 => Outcome::Certificate(Refused {
                        why: reason_of(&text),
                        text,
                        issuer: None,
                    }),
                    _ => Outcome::Curl(CurlError {
                        code: code.try_into().unwrap(),
                        text,
                        connect_status: 0,
                    }),
                };
                Failure::transfer(&outcome, input["server"].as_str().unwrap_or_default())
            }
            None => Failure::status(input["status"].as_u64().unwrap().try_into().unwrap()),
        };
        assert_eq!(described(&failure), case.output.unwrap(), "{}", case.name);
    }
}
