use dcd_i18n::Language;
use dcd_net::ProxyProblem;
use serde_json::json;

use super::text;
use super::vectors::{bytes, cases};
use crate::error::Error;
use crate::event::{Viewer, is_visible};
use crate::failure::{describe, is_transient};

fn error(name: &str) -> Error {
    match name {
        "ErrDuplicate" => Error::Duplicate,
        "ErrTooManyTrackers" => Error::TooManyTrackers,
        "ErrPrivateTrackers" => Error::PrivateTrackers,
        "ErrPrivate" => Error::Private,
        "ErrFolder" => Error::Folder,
        "ErrReadOnly" => Error::ReadOnly,
        "ErrNotFound" => Error::NotFound,
        "ErrNotOwner" => Error::NotOwner,
        "ErrBadURL" => Error::BadUrl,
        "ErrBadTorrent" => Error::BadTorrent,
        "ErrBadMagnet" => Error::BadMagnet,
        "ErrOtherOwner" => Error::OtherOwner,
        "ErrProxyGone" => Error::Proxy(ProxyProblem::Gone),
        "ErrProxyNotAllowed" => Error::Proxy(ProxyProblem::NotAllowed),
        "ErrProxyRequired" => Error::Proxy(ProxyProblem::Required),
        "ErrNoURL" => Error::NoUrlEngine,
        "ErrNoBT" => Error::NoTorrentEngine,
        "ErrBadPosition" => Error::BadPosition,
        "ErrMoving" => Error::Moving,
        "ErrUnsupported" => Error::Unsupported,
        "ErrProbeLimit" => Error::TooManyProbes,
        "other" => Error::Other("disk <full>".to_owned()),
        name => panic!("no error: {name}"),
    }
}

/// The cases marked `wrapped` are about text the 1.x daemon put before an
/// error on its way; the kind of an error is not in its text here, and nothing
/// is put before it.
#[test]
fn refusals_as_before() {
    let mut seen = 0;
    for case in cases("core-error") {
        if case.input["wrapped"] == true {
            continue;
        }
        let error = error(case.input["error"].as_str().unwrap());
        let wanted = case.output.unwrap();
        let message = error.to_string();
        let translated = |code| {
            let language = Language::from_code(code).unwrap();
            dcd_i18n::translate(language, &message).to_string()
        };
        let shown = json!({
            "status": error.status(),
            "code": error.code(),
            "message": message,
            "TCH": translated("TCH"),
            "GER": translated("GER"),
            "text": wanted["text"],
        });
        assert_eq!(shown, wanted, "{}", case.name);
        seen += 1;
    }
    assert_eq!(seen, 22);
}

#[test]
fn engine_errors_as_before() {
    for case in cases("engine-error") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        let message = dcd_compat::text::lossy(&bytes(&input["message"])).into_owned();
        if let Some(code) = input.get("retry_code") {
            assert_eq!(
                is_transient(code.as_str().unwrap(), &message),
                wanted,
                "{}",
                case.name
            );
            continue;
        }
        let (code, message) = describe(input["code"].as_str().unwrap(), &message);
        assert_eq!(code, wanted["code"], "{}", case.name);
        // A message that is no text is made one before it gets here
        let shown = bytes(&wanted["message"]);
        assert_eq!(message, dcd_compat::text::lossy(&shown), "{}", case.name);
    }
}

#[test]
fn events_are_seen_by_whom_they_were() {
    for case in cases("event-visible") {
        let input = &case.input;
        let user = text(&input["user"]);
        let viewer = Viewer {
            user: &user,
            admin: input["admin"].as_bool().unwrap(),
            all_tasks: input["all_tasks"].as_bool().unwrap(),
        };
        let seen = is_visible(
            input["type"].as_str().unwrap(),
            input["owner"].as_str().unwrap(),
            viewer,
        );
        assert_eq!(seen, case.output.unwrap(), "{}", case.name);
    }
}
