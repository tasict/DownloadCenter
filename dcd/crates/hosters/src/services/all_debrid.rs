//! AllDebrid: an API key as bearer. 1.x put it, and the link, into the address
//! as well.

use dcd_compat::json::Any;
use dcd_net::Request;

use super::{Found, other, plan};
use crate::Info;
use crate::ask::Ask;
use crate::error::Failure;
use crate::value::Value;

/// What stands in an answer that says it went well.
async fn ask_for(ask: &Ask<'_>, request: Request) -> Result<Any, Failure> {
    let (_, answer) = ask.object(request).await?;
    let error = {
        let answer = Value::from(&answer);
        let error = answer.get("error");
        (answer.get("status").text() != "success")
            .then(|| failure(&error.get("code").text(), &error.get("message").text()))
    };
    match error {
        Some(error) => Err(error),
        None => Ok(answer),
    }
}

fn address(ask: &Ask<'_>, endpoint: &str) -> String {
    format!("{}{endpoint}?agent=DownloadCenter", ask.bases.all_debrid)
}

fn with_key(request: Request, key: &str) -> Result<Request, Failure> {
    Ok(request.header("Authorization", format!("Bearer {key}"))?)
}

pub(crate) fn failure(code: &str, message: &str) -> Failure {
    match code {
        _ if code.starts_with("AUTH_") => Failure::BadLogin,
        "MUST_BE_PREMIUM" | "FREE_TRIAL_LIMIT_REACHED" | "PREMIUM_ONLY" => Failure::Expired,
        "LINK_DOWN" | "LINK_NOT_FOUND" | "LINK_IS_MISSING" | "LINK_PASS_PROTECTED" => {
            Failure::Missing
        }
        "LINK_HOST_NOT_SUPPORTED" | "LINK_HOST_UNAVAILABLE" | "LINK_NOT_SUPPORTED" => {
            Failure::OtherSite
        }
        "LINK_HOST_LIMIT_REACHED" | "LINK_TOO_MANY_DOWNLOADS" | "LINK_ERROR" => Failure::NoTraffic,
        "LINK_TEMPORARY_UNAVAILABLE" | "MAINTENANCE" => Failure::TryLater,
        _ => other("AllDebrid", message, || match code {
            "" => "Unknown error".to_owned(),
            code => code.to_owned(),
        }),
    }
}

pub(crate) async fn resolve(ask: &Ask<'_>, key: &str, link: &str) -> Result<Found, Failure> {
    let request = ask.post_form(&address(ask, "/link/unlock"), "link", link)?;
    let answer = ask_for(ask, with_key(request, key)?).await?;
    let data = Value::from(&answer).get("data");
    let url = data.get("link").text();
    if url.is_empty() {
        return Err(match data.get("delayed").is_null() {
            true => Failure::NoAddress,
            false => Failure::TryLater,
        });
    }
    Ok(Found {
        url,
        name: data.get("filename").text(),
        size: data.get("filesize").whole().max(0),
        expires_at: ask.now + 6 * 60 * 60,
        ..Found::default()
    })
}

pub(crate) async fn verify(ask: &Ask<'_>, key: &str) -> Result<Info, Failure> {
    let request = ask.get(&address(ask, "/user"))?;
    let answer = ask_for(ask, with_key(request, key)?).await?;
    let data = Value::from(&answer).get("data");
    let user = match data.get("user") {
        user if user.is_object() => user,
        _ => data,
    };
    let premium = user.get("isPremium").is_true();
    let ends = user.get("premiumUntil").time();
    let mut info = crate::info(plan(premium), premium, ends, -1);
    if !premium {
        let text = "This AllDebrid account has no Premium and cannot download";
        info.insert("error".into(), text.into());
    }
    Ok(info)
}

/// The sites it can download from, which it tells everybody: nobody's key is
/// used for that.
pub(crate) async fn sites(ask: &Ask<'_>) -> Result<Vec<String>, Failure> {
    let request = ask.get(&address(ask, "/hosts/domains"))?;
    let answer = ask_for(ask, request).await?;
    let data = Value::from(&answer).get("data");
    Ok(super::sites([data.get("hosts"), data.get("redirectors")]))
}
