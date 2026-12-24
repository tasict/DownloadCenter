//! The usage statistics: whether they are on, and what the page counts.

use std::collections::BTreeMap;
use std::sync::Arc;

use dcd_analytics::Analytics;
use dcd_api::{AdminSession, Answer, Api, Call, Error, routes};
use dcd_auth::Session;
use dcd_compat::json_fields;
use serde_json::json;

pub fn serve(api: &mut Api, analytics: &Analytics) {
    let shared = Arc::new(analytics.clone());
    api.serve(routes::ANALYTICS, &shared, choice);
    api.serve(routes::CHANGE_ANALYTICS, &shared, choose);
    api.serve(routes::COUNT_CLICKS, &shared, clicks);
    api.tell_admins("analytics", move |_, _| json!(shared.choice()));
}

async fn choice(own: &Analytics, _: AdminSession<'_>, _: &mut Call) -> Result<Answer, Error> {
    Ok(Answer::json(&own.choice()))
}

async fn choose(own: &Analytics, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    #[derive(Default)]
    struct Body {
        enabled: Option<bool>,
    }
    json_fields!(Body { enabled });

    let mut body = Body::default();
    let read = call.json(&mut body).await;
    let (Ok(()), Some(enabled)) = (read, body.enabled) else {
        return Err(Error::new(400, "bad_request", "enabled required"));
    };
    Ok(Answer::json(&own.choose(enabled).await?))
}

async fn clicks(own: &Analytics, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    #[derive(Default)]
    struct Body {
        counts: BTreeMap<String, i64>,
    }
    json_fields!(Body { counts });

    let mut body = Body::default();
    call.json(&mut body).await?;
    own.clicks(by.user(), &body.counts);
    Ok(Answer::no_content())
}
