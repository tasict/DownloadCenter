//! What 1.5.1 made of cookies, links, numbers and errors.

use dcd_compat::json::{Any, decode};
use dcd_compat::text::lossy;

use super::vectors_file::{bytes, cases};
use super::*;
use crate::cookies::{cookies, header};
use crate::link::{DriveLink, file_name};
use crate::services::rapidgator::User;
use crate::services::{all_debrid, one_fichier, rapidgator, real_debrid};
use crate::value::Value as Read;

fn text(value: &Value) -> String {
    lossy(&bytes(value)).into_owned()
}

#[test]
fn cookie_files() {
    for case in cases("cookie-file") {
        let file = text(&case.input);
        let got: Vec<Value> = cookies(&file)
            .map(|c| {
                json!({
                    "Domain": c.domain, "Subdomains": c.subdomains, "Path": c.path,
                    "Secure": c.secure, "Expires": c.expires, "Name": c.name, "Value": c.value,
                })
            })
            .collect();
        let want = case.output.unwrap();
        let mut want = want.as_array().cloned().unwrap_or_default();
        for cookie in &mut want {
            cookie["Value"] = text(&cookie["Value"]).into();
        }
        assert_eq!(got, want, "{}", case.name);
    }
}

#[test]
fn cookie_headers() {
    // Between the cookies of the file that ended and those that will
    for case in cases("cookie-header") {
        let (file, url) = (text(&case.input["file"]), text(&case.input["url"]));
        let want = text(&case.output.unwrap());
        assert_eq!(header(&file, &url, NOW), want, "{}", case.name);
    }
    // A control character would end the header
    let file = "h.org\tFALSE\t/\tFALSE\t0\ta\t1\rX: y\nh.org\tFALSE\t/\tFALSE\t0\tb\t2\n";
    assert_eq!(header(file, "http://h.org/", NOW), "b=2");
}

#[tokio::test]
async fn drive_links() {
    let world = World::new(services).await;
    for case in cases("drive-link") {
        let service = world.service_of(&text(&case.input)).await;
        let is_drive = service.unwrap() == Some(Service::GoogleDrive);
        assert_eq!(is_drive, case.output.as_ref().unwrap()["matches"]);
        let got = match DriveLink::of(&text(&case.input)) {
            Some(link) => json!({
                "matches": true, "id": link.id, "resource_key": link.key, "folder": link.folder,
            }),
            None => json!({"matches": false}),
        };
        assert_eq!(got, case.output.unwrap(), "{}", case.name);
    }
}

#[test]
fn failures() {
    for case in cases("hoster-failure") {
        let status = case.input["status"].as_u64().unwrap() as u16;
        let [code, message, service] =
            ["code", "message", "service"].map(|name| case.input[name].as_str().unwrap());
        let failure = match service {
            "1fichier" => one_fichier::failure(status, message),
            "rapidgator" => rapidgator::failure(status.into(), message),
            "realdebrid" => {
                let answer = json!({"error_code": code, "error": message}).to_string();
                let mut any = Any::default();
                decode(answer.as_bytes(), &mut any).unwrap();
                real_debrid::failure(status, Read::from(&any))
            }
            _ => all_debrid::failure(code, message),
        };
        let mut got = json!({"error": failure.clone().without(&[SECRET]).to_string()});
        match failure {
            Failure::Expired => got["account"] = "expired".into(),
            Failure::NoTraffic => got["account"] = "traffic".into(),
            _ => {}
        }
        assert_eq!(got, case.output.unwrap(), "{}", case.name);
    }
}

#[test]
fn values() {
    for case in cases("hoster-value") {
        let want = case.output.unwrap();
        if let Some(url) = case.input.get("url") {
            assert_eq!(file_name(&text(url)), want["name"], "{}", case.name);
            continue;
        }
        let user = case.input.get("rapidgator_user");
        let mut any = Any::default();
        let json = text(user.unwrap_or(&case.input["json"]));
        decode(json.as_bytes(), &mut any).unwrap();
        let value = Read::from(&any);
        let got = match user {
            Some(_) => Value::Object(User::read(value).info()),
            None => json!({
                "number": value.whole(), "text": value.text(), "time": value.time(),
                "true": value.is_true(),
            }),
        };
        let mut want = want;
        if let Some(decimal) = want.as_object_mut().unwrap().remove("decimal") {
            assert_eq!(Some(value.decimal()), decimal.as_f64(), "{}", case.name);
        }
        assert_eq!(got, want, "{}", case.name);
    }
}
