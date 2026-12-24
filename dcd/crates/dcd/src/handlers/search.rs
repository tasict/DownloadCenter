//! The torrent search and its sources.

use std::sync::Arc;

use bytes::Bytes;
use dcd_api::{AdminSession, Answer, Api, Call, Error, Object, routes};
use dcd_auth::Principal;
use dcd_compat::json_fields;
use dcd_search::{Change, Offer, Search, TorrentFile};
use http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use serde_json::json;

use super::looking;

const JSON: &str = "application/json; charset=utf-8";

pub fn serve(api: &mut Api, search: &Search) {
    let search = Arc::new(search.clone());
    api.serve(routes::SEARCH_SOURCES, &search, sources);
    api.serve(routes::START_SEARCH, &search, start);
    api.serve(routes::SEARCH, &search, view);
    api.serve(routes::END_SEARCH, &search, cancel);
    api.serve(routes::SEARCH_TORRENT, &search, torrent);
    api.serve(routes::PLUGINS, &search, plugins);
    api.serve(routes::ADD_PLUGIN, &search, install);
    api.serve(routes::INSPECT_PLUGIN, &search, inspect);
    api.serve(routes::TRY_PLUGIN, &search, try_out);
    api.serve(routes::PLUGIN, &search, export);
    api.serve(routes::EDIT_PLUGIN, &search, edit);
    api.serve(routes::REMOVE_PLUGIN, &search, remove);
    api.serve(routes::TEST_PLUGIN, &search, test);
    api.serve(routes::VERIFY_PLUGIN, &search, verify);
    // Whether the page shows the search at all
    api.tell(
        "search",
        move |by, _| json!({ "available": search.is_available(by.is_admin()) }),
    );
}

fn refused(error: dcd_search::Error) -> Error {
    let (status, code) = error.code();
    Error::new(status, code, error.to_string())
}

/// Answers with something in the language of the caller.
macro_rules! shown {
    ($call:expr, $view:expr) => {{
        let mut view = $view;
        view.translate(|text| $call.say(text).into_owned());
        Ok(Answer::json(&view))
    }};
}

async fn sources(search: &Search, by: &Principal, _: &mut Call) -> Result<Answer, Error> {
    let mut object = Object::default();
    object.set("sources", &search.sources(by.is_admin()));
    Ok(object.into())
}

async fn start(search: &Search, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    #[derive(Default)]
    struct Body {
        q: String,
        category: String,
        sources: Vec<String>,
    }
    json_fields!(Body {
        q,
        category,
        sources
    });

    let mut body = Body::default();
    call.json(&mut body).await?;
    let (user, admin) = (by.user(), by.is_admin());
    let id = search.start(user, admin, &body.q, &body.category, &body.sources);
    let id = id.map_err(refused)?;
    Ok(Answer::json(&json!({ "id": id })).with_status(202))
}

async fn view(search: &Search, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let view = search.view(by.user(), call.param("id")).await;
    let mut view = view.map_err(refused)?;
    view.translate(|text| call.say(text).into_owned());
    let wishes = call.wishes();
    looking(move || {
        let text = view.to_json().map_err(refused)?;
        Ok(wishes.shape(Answer::bytes(text).with_header(CONTENT_TYPE, JSON)))
    })
    .await?
}

async fn cancel(search: &Search, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let cancelled = search.cancel(by.user(), call.param("id"));
    cancelled.map(|()| Answer::ok()).map_err(refused)
}

async fn torrent(search: &Search, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let (id, code) = (call.param("id"), call.param("ref"));
    let file = search.torrent(by.user(), by.is_admin(), id, code).await;
    Ok(match file.map_err(refused)? {
        TorrentFile::Magnet(link) => Answer::json(&json!({ "magnet": link })),
        TorrentFile::File { data, info_hash } => {
            let name = format!("{info_hash}.torrent");
            attached(data, "application/x-bittorrent", &name)
        }
    })
}

fn attached(data: impl Into<Bytes>, kind: &str, name: &str) -> Answer {
    let name = format!("attachment; filename=\"{name}\"");
    Answer::bytes(data)
        .with_header(CONTENT_TYPE, kind)
        .with_header(CONTENT_DISPOSITION, &name)
}

async fn offer(call: &mut Call) -> Result<Offer, Error> {
    let mut offer = Offer::default();
    call.json(&mut offer).await?;
    Ok(offer)
}

async fn plugins(search: &Search, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    shown!(call, search.plugins())
}

async fn inspect(search: &Search, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    let offer = offer(call).await?;
    shown!(call, search.inspect(offer).await.map_err(refused)?)
}

async fn install(search: &Search, by: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    let offer = offer(call).await?;
    shown!(
        call,
        search.install(by.user(), offer).await.map_err(refused)?
    )
}

async fn try_out(search: &Search, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    let offer = offer(call).await?;
    shown!(call, search.try_out(offer).await.map_err(refused)?)
}

async fn test(search: &Search, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    shown!(call, search.test(call.param("id")).await.map_err(refused)?)
}

async fn verify(search: &Search, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    shown!(
        call,
        search.verify(call.param("id")).await.map_err(refused)?
    )
}

async fn edit(search: &Search, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut change = Change::default();
    call.json(&mut change).await?;
    let source = search.edit(call.param("id"), change).await;
    shown!(call, source.map_err(refused)?)
}

async fn remove(search: &Search, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    let removed = search.remove(call.param("id")).await;
    removed.map(|()| Answer::ok()).map_err(refused)
}

async fn export(search: &Search, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    let file = search.export(call.param("id")).map_err(refused)?;
    Ok(attached(file.json, JSON, &file.name))
}
