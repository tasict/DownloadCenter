//! Real-Debrid: a token as bearer.

use super::{Found, other, plan};
use crate::Info;
use crate::ask::Ask;
use crate::error::Failure;
use crate::value::Value;

pub(crate) fn failure(status: u16, answer: Value<'_>) -> Failure {
    match answer.get("error_code").whole() {
        8 | 9 | 12 | 13 | 14 => Failure::BadLogin,
        20 => Failure::Expired,
        24 | 25 => Failure::Missing,
        16 | 28 => Failure::OtherSite,
        21 | 34 => Failure::TryLater,
        36 => Failure::NoTraffic,
        _ if status == 401 => Failure::BadLogin,
        _ => other("Real-Debrid", &answer.get("error").text(), || {
            format!("HTTP {status}")
        }),
    }
}

pub(crate) async fn resolve(ask: &Ask<'_>, token: &str, link: &str) -> Result<Found, Failure> {
    let url = format!("{}/unrestrict/link", ask.bases.real_debrid);
    let request = ask.post_form(&url, "link", link)?;
    let request = request.header("Authorization", format!("Bearer {token}"))?;
    let (status, answer) = ask.object(request).await?;
    let answer = Value::from(&answer);
    let url = answer.get("download").text();
    if status >= 400 || url.is_empty() {
        return Err(failure(status, answer));
    }
    Ok(Found {
        url,
        name: answer.get("filename").text(),
        size: answer.get("filesize").whole().max(0),
        expires_at: ask.now + 6 * 60 * 60,
        ..Found::default()
    })
}

pub(crate) async fn verify(ask: &Ask<'_>, token: &str) -> Result<Info, Failure> {
    let request = ask.get(&format!("{}/user", ask.bases.real_debrid))?;
    let request = request.header("Authorization", format!("Bearer {token}"))?;
    let (status, answer) = ask.object(request).await?;
    let answer = Value::from(&answer);
    if status >= 400 {
        return Err(failure(status, answer));
    }
    let premium = answer.get("type").text() == "premium";
    let mut info = crate::info(plan(premium), premium, answer.get("expiration").time(), -1);
    if !premium {
        let text = "This Real-Debrid account has no Premium and cannot download";
        info.insert("error".into(), text.into());
    }
    Ok(info)
}

/// The sites it can download from, which it tells everybody.
pub(crate) async fn sites(ask: &Ask<'_>) -> Result<Vec<String>, Failure> {
    let request = ask.get(&format!("{}/hosts/domains", ask.bases.real_debrid))?;
    let (status, answer) = ask.any(request).await?;
    let answer = Value::from(&answer);
    match status >= 400 || !answer.is_null() && !answer.is_list() {
        true => Err(Failure::BadAnswer(status)),
        false => Ok(super::sites([answer])),
    }
}
