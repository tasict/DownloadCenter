//! Taking over what the official Download Station left.

use std::sync::Arc;

use dcd_api::{AdminSession, Answer, Api, Call, Error, Object, routes};
use dcd_importer::{Importer, Refused, Request};
use serde_json::{Map, Value, json};

pub fn serve(api: &mut Api, importer: &Importer) {
    if importer.is_offered() {
        api.tell_admins("import_available", |_, _| true.into());
    }
    let importer = Arc::new(importer.clone());
    api.serve(routes::IMPORT_STATE, &importer, state);
    api.serve(routes::IMPORT, &importer, import);
    api.serve(routes::STOP_OFFICIAL, &importer, stop);
}

async fn state(importer: &Importer, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut found = importer.detect().await.map_err(refused)?;
    translate(call, found.warnings.iter_mut().flatten());
    if let Some(last) = &mut found.last {
        translate_last(call, last);
    }
    Ok(Answer::json(&found))
}

async fn import(
    importer: &Importer,
    by: AdminSession<'_>,
    call: &mut Call,
) -> Result<Answer, Error> {
    let mut request = Request::default();
    call.json(&mut request).await?;
    let done = importer.import(by.into(), request).await;
    let mut summary = done.map_err(refused)?;
    // They are stored in English
    translate(call, summary.warnings.iter_mut());
    let mut object = Object::default();
    object.set("summary", &summary);
    Ok(object.into())
}

async fn stop(importer: &Importer, by: AdminSession<'_>, _: &mut Call) -> Result<Answer, Error> {
    let runs = importer.stop_official(by.into()).await.map_err(refused)?;
    Ok(Answer::json(&json!({ "ok": true, "running": runs })))
}

fn translate<'a>(call: &Call, texts: impl Iterator<Item = &'a mut String>) {
    for text in texts {
        *text = call.say(text).into_owned();
    }
}

/// The warnings of the last import. Another version may have stored it.
fn translate_last(call: &Call, last: &mut Map<String, Value>) {
    let warnings = last.get_mut("warnings").and_then(Value::as_array_mut);
    let texts = warnings
        .into_iter()
        .flatten()
        .filter_map(|warning| match warning {
            Value::String(text) => Some(text),
            _ => None,
        });
    translate(call, texts);
}

fn refused(refused: Refused) -> Error {
    let (status, code) = match refused {
        Refused::OfficialRuns => (409, "official_running"),
        Refused::NotStopped(_) | Refused::Broken => (500, "failed"),
    };
    Error::new(status, code, refused.to_string())
}
