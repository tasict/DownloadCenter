//! Choosing folders, and what the page shows of the NAS as a whole.

use std::path::Path;
use std::sync::Arc;

use dcd_api::{AdminSession, Answer, Api, Call, Error, Object, routes};
use dcd_auth::Principal;
use dcd_compat::json_fields;
use dcd_core::{FileWork, Files, Folder, FolderError};
use dcd_logs::log;
use serde::Serialize;

use super::{Backend, looking, may_use};

pub fn serve(api: &mut Api, backend: &Arc<Backend>) {
    api.serve(routes::FOLDERS, backend, folders);
    api.serve(routes::MAKE_FOLDER, backend, make_folder);
    api.serve(routes::PROXIES, backend, proxies);
}

/// A folder as the pickers show it.
#[derive(Serialize)]
struct Shown {
    name: String,
    path: String,
    writable: bool,
    choosable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    free: Option<i64>,
}

impl From<Folder> for Shown {
    fn from(folder: Folder) -> Shown {
        Shown {
            name: folder.name,
            path: folder.path,
            writable: folder.writable,
            choosable: folder.choosable,
            free: folder.free,
        }
    }
}

pub fn refused(error: FolderError) -> Error {
    Error::new(error.status(), error.code(), error.to_string())
}

/// The free bytes, -1 when nobody can tell.
fn free(files: &Files, folder: &Path) -> i64 {
    files.free_space(&folder.to_string_lossy()).unwrap_or(-1)
}

async fn folders(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let shown = call.query("path").trim_matches('/').to_owned();
    let free_only = call.query("free_only") == "1";
    let (files, by) = (own.files().clone(), by.clone());
    let list = move || match by.is_admin() {
        true if shown.is_empty() => Ok(top(&files, &by)),
        true => below(&files, &by, &shown, free_only),
        false => Ok(downloads(&files, &by, free_only)),
    };
    let object = looking(list).await?;
    Ok(object.map_err(refused)?.into())
}

/// The only folder of a regular user.
fn downloads(files: &Files, by: &Principal, free_only: bool) -> Object {
    let folder = files.download_folder(by.user());
    let mut object = Object::default();
    if free_only {
        object.set("free", &free(files, &folder));
        return object;
    }
    let writable = files.is_writable(&folder);
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let shown = Shown {
        name: name.into_owned(),
        path: files.shown_folder(by.user(), &folder),
        writable,
        choosable: writable,
        free: None,
    };
    object.set("folders", &[shown]);
    object
}

/// The shared folders, or those a token is limited to by their whole path.
fn top(files: &Files, by: &Principal) -> Object {
    let limited = |allowed: &String| {
        let folder = files.find_folder(by.user(), allowed)?;
        let path = files.shown_folder(by.user(), &folder);
        let choosable = files.usable(&folder).is_ok();
        Some(Shown {
            name: path.clone(),
            path,
            writable: choosable || files.is_writable(&folder),
            choosable,
            free: Some(free(files, &folder)),
        })
    };
    let folders: Vec<Shown> = match by.folders() {
        [] => files
            .shared_folders()
            .into_iter()
            .map(Shown::from)
            .collect(),
        allowed => allowed.iter().filter_map(limited).collect(),
    };
    let mut object = Object::default();
    object.set("folders", &folders);
    object
}

fn below(
    files: &Files,
    by: &Principal,
    shown: &str,
    free_only: bool,
) -> Result<Object, FolderError> {
    let folder = files.find_folder(by.user(), shown);
    let folder = folder.ok_or(FolderError::NotFound)?;
    if !may_use(files, by, &folder) {
        return Err(FolderError::NotAllowed);
    }
    let mut object = Object::default();
    object.set("free", &free(files, &folder));
    if free_only {
        return Ok(object);
    }
    let folders = files.list_folders(&folder, shown)?;
    object.set(
        "folders",
        &Vec::from_iter(folders.into_iter().map(Shown::from)),
    );
    object.set("writable", &files.is_writable(&folder));
    object.set("choosable", &files.usable(&folder).is_ok());
    Ok(object)
}

#[derive(Default)]
struct NewFolder {
    path: String,
    name: String,
}

json_fields!(NewFolder { path, name });

async fn make_folder(
    own: &Backend,
    by: AdminSession<'_>,
    call: &mut Call,
) -> Result<Answer, Error> {
    let mut folder = NewFolder::default();
    call.json(&mut folder).await?;
    let (files, user) = (own.files().clone(), by.user().to_owned());
    let make = move || files.make_folder(&user, &folder.path, folder.name.trim());
    let path = looking(make).await?.map_err(|error| {
        if let FolderError::Failed(why) = &error {
            log!("api: a folder cannot be made: {why}");
        }
        refused(error)
    })?;
    let mut object = Object::default();
    object.set("path", &path);
    Ok(object.into())
}

#[derive(Serialize)]
struct Choice<'a> {
    id: &'a str,
    name: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
}

/// What the add window offers: the proxies this user may choose, what is used
/// without a choice, and whether that can be none.
async fn proxies(own: &Backend, by: &Principal, _: &mut Call) -> Result<Answer, Error> {
    let snapshot = own.snapshot();
    let proxy = &snapshot.settings.proxy;
    let profiles = || proxy.profiles.iter();
    let choices = profiles().filter(|profile| by.is_admin() || profile.for_users);
    let choices = choices.map(|profile| Choice {
        id: &profile.id,
        name: &profile.name,
        kind: &profile.kind,
    });
    let name = |id: &str| proxy.profile(id).map_or("", |profile| &profile.name);
    let mut object = Object::default();
    object.set("profiles", &Vec::from_iter(choices));
    object.set("default", name(&proxy.url_default));
    object.set("torrents", name(&proxy.bt));
    object.set("can_direct", &(by.is_admin() || !proxy.require_for_users));
    object.set(
        "by_site",
        &profiles().any(|profile| !profile.sites.is_empty()),
    );
    Ok(object.into())
}
