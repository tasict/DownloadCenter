//! New versions of Download Center.

use std::sync::Arc;

use dcd_api::{AdminSession, Answer, Api, Call, Error, routes};
use dcd_compat::json_fields;
use dcd_update::{Preferences, Refused, Updater};
use tokio::runtime::Handle;
use tokio::task::spawn_blocking;

pub fn serve(api: &mut Api, updater: &Updater) {
    let updater = Arc::new(updater.clone());
    api.serve(routes::UPDATE, &updater, status);
    api.serve(routes::UPDATE_JOB, &updater, job);
    api.serve(routes::CHECK_UPDATE, &updater, check);
    api.serve(routes::UPDATE_SETTINGS, &updater, set);
    api.serve(routes::INSTALL_UPDATE, &updater, install);
}

/// Does what looks into the folder of the backups, where it holds nobody up.
async fn ask<T: Send + 'static>(
    updater: &Updater,
    ask: impl FnOnce(&Updater) -> T + Send + 'static,
) -> Result<T, Error> {
    let updater = updater.clone();
    let answer = spawn_blocking(move || ask(&updater)).await;
    answer.map_err(|_| Error::internal())
}

async fn view(updater: &Updater) -> Result<Answer, Error> {
    Ok(Answer::json(&ask(updater, Updater::status).await?))
}

async fn status(updater: &Updater, _: AdminSession<'_>, _: &mut Call) -> Result<Answer, Error> {
    view(updater).await
}

async fn job(updater: &Updater, _: AdminSession<'_>, _: &mut Call) -> Result<Answer, Error> {
    Ok(Answer::json(&updater.job()))
}

async fn check(updater: &Updater, _: AdminSession<'_>, _: &mut Call) -> Result<Answer, Error> {
    if updater.check().await.is_err() {
        let message = "Could not get update information";
        return Err(Error::new(502, "update_check_failed", message));
    }
    view(updater).await
}

async fn set(updater: &Updater, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    #[derive(Default)]
    struct Body {
        auto_check: Option<bool>,
        prerelease: Option<bool>,
        skip: Option<String>,
    }
    json_fields!(Body {
        auto_check,
        prerelease,
        skip
    });

    let mut body = Body::default();
    call.json(&mut body).await?;
    let preferences = Preferences {
        auto_check: body.auto_check,
        prerelease: body.prerelease,
        skip: body.skip,
    };
    updater.set(preferences).await?;
    view(updater).await
}

async fn install(updater: &Updater, _: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    #[derive(Default)]
    struct Body {
        version: String,
        restore: bool,
    }
    json_fields!(Body { version, restore });

    let mut body = Body::default();
    call.json(&mut body).await?;
    // The update goes on after the request
    let runtime = Handle::current();
    let started = ask(updater, move |updater| {
        let _runtime = runtime.enter();
        updater.install(&body.version, body.restore)
    });
    let view = started.await?.map_err(refused)?;
    Ok(Answer::json(&view).with_status(202))
}

fn refused(refused: Refused) -> Error {
    let (status, code, message) = match refused {
        Refused::Busy => (409, "update_busy", "An update is already running"),
        Refused::NotFound => (404, "update_not_found", "Version not found"),
        Refused::Same => (400, "update_same", "This version is already installed"),
        Refused::NoPackage => (
            400,
            "update_no_package",
            "This version has no package for this NAS",
        ),
        Refused::NoBackup => (
            409,
            "update_no_backup",
            "Going back to this version needs a database backup from that time, and there is none",
        ),
        Refused::RestoreRequired => (
            409,
            "update_restore_required",
            "Going back to this version needs the database backup from that time restored",
        ),
    };
    Error::new(status, code, message)
}
