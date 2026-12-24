//! 1fichier: an API key as bearer, questions as JSON.

use dcd_compat::json::Any;
use dcd_compat::number::truncate;
use serde_json::{Value as Json, json};

use super::{Found, other, plan, says};
use crate::Info;
use crate::ask::Ask;
use crate::error::{Failure, said};
use crate::value::Value;

async fn ask_for(
    ask: &Ask<'_>,
    key: &str,
    endpoint: &str,
    question: &Json,
) -> Result<(u16, Any), Failure> {
    let url = format!("{}{endpoint}", ask.bases.one_fichier);
    let request = ask.post_json(&url, question)?;
    let request = request.header("Authorization", format!("Bearer {key}"))?;
    ask.object(request).await
}

pub(crate) fn failure(status: u16, message: &str) -> Failure {
    let says = |words: &[&str]| says(message, words);
    if status == 401 || status == 403 && says(&["key"]) || says(&["not authenticated", "bad key"]) {
        Failure::BadLogin
    } else if says(&["not found", "deleted", "invalid url", "#606"]) {
        Failure::Missing
    } else if says(&["premium", "subscription", "expired"]) {
        Failure::Expired
    } else if says(&["flood", "too many"]) {
        Failure::TryLater
    } else if says(&["traffic", "credit", "quota"]) {
        Failure::NoTraffic
    } else {
        other("1fichier", message, || format!("HTTP {status}"))
    }
}

pub(crate) async fn resolve(ask: &Ask<'_>, key: &str, link: &str) -> Result<Found, Failure> {
    let question = json!({ "url": link });
    let (status, answer) = ask_for(ask, key, "/download/get_token.cgi", &question).await?;
    let answer = Value::from(&answer);
    let url = answer.get("url").text();
    if !answer.get("status").text().eq_ignore_ascii_case("ok") || url.is_empty() {
        return Err(failure(status, &answer.get("message").text()));
    }
    let mut found = Found {
        url,
        expires_at: ask.now + 30 * 60,
        ..Found::default()
    };
    // The download does without these
    if let Ok((_, file)) = ask_for(ask, key, "/file/info.cgi", &question).await {
        let file = Value::from(&file);
        found.name = file.get("filename").text();
        found.size = file.get("size").whole().max(0);
    }
    Ok(found)
}

pub(crate) async fn verify(ask: &Ask<'_>, key: &str) -> Result<Info, Failure> {
    let (status, answer) = ask_for(ask, key, "/user/info.cgi", &json!({})).await?;
    let answer = Value::from(&answer);
    if answer.get("status").text().eq_ignore_ascii_case("ko") || status >= 400 {
        return Err(failure(status, &answer.get("message").text()));
    }
    let offers = ["offer", "account_type"].map(|name| answer.get(name).text());
    let offer = offers.into_iter().find(|offer| !offer.is_empty());
    let ends = [
        "premium_expire",
        "premium_end",
        "subscription_end",
        "offer_end",
        "access_expire",
        "expire",
    ];
    let ends = ends.map(|name| answer.get(name).time());
    let ends = ends.into_iter().rfind(|end| *end > 0).unwrap_or_default();
    let premium = ends > ask.now
        || answer.get("premium").is_true()
        || says(offer.as_deref().unwrap_or_default(), &["premium", "access"]);
    let credits = answer.get("available_credits_in_gigabyte");
    let left = match credits.is_there() {
        true => truncate(credits.decimal() * f64::from(1 << 30)),
        false => -1,
    };
    let plan = offer.map_or(plan(premium).to_owned(), |offer| said(&offer, &[]));
    let mut info = crate::info(&plan, premium, ends, left);
    if ends > 0 && ends < ask.now {
        info.insert("error".into(), Failure::Expired.to_string().into());
    }
    Ok(info)
}
