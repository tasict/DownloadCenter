//! Paths and names as 1.x had them: the cases in `tests/vectors`, on the NAS
//! they were made on.

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use dcd_compat::text::lossy;
use dcd_qts::{Place, Qts};
use serde_json::{Value, json};

use super::vectors::{Case, bytes, cases};
use super::world::{put, usual_volumes};
use crate::files::nas::{is_private, text};
use crate::files::own::is_control_file;
use crate::files::{Files, Folder, pickers};

const V1: &str = "/share/CACHEDEV1_DATA";

/// Builds that NAS at its own place, where nothing may be yet, and reads its
/// lists from `/etc`. So this is only for a container of its own.
fn nas() -> Option<(Files, MutexGuard<'static, ()>)> {
    let volumes = usual_volumes()?;
    let at = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/vectors/nas/world.json");
    let world: Value = serde_json::from_slice(&fs::read(at).unwrap()).unwrap();
    let of = |value: &Value| value.as_str().unwrap().to_owned();
    for entry in world["entries"].as_array().unwrap() {
        let [kind, path, target] = [0, 1, 2].map(|i| of(&entry[i]));
        let path = PathBuf::from(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        match &*kind {
            "dir" => fs::create_dir_all(&path).unwrap(),
            "link" => symlink(&target, &path).unwrap(),
            _ => put(&path, "x", 0, 0o644),
        }
    }
    fs::create_dir_all("/etc/config").unwrap();
    for (key, file) in [
        ("smb_conf", "/etc/config/smb.conf"),
        ("passwd", "/etc/passwd"),
        ("group", "/etc/group"),
    ] {
        fs::write(file, of(&world[key])).unwrap();
    }
    Some((Files::new(Qts::new(Place::default())), volumes))
}

fn path(value: &Value) -> PathBuf {
    OsString::from_vec(bytes(value)).into()
}

fn check(topic: &str, answer: impl Fn(&Value) -> Option<Result<Value, String>>) {
    let mut wrong = Vec::new();
    for Case {
        name,
        input,
        output,
    } in cases(topic)
    {
        let output = output.map(|mut value| match &mut value {
            // An answer is JSON, where bytes that are no text cannot be told
            Value::Object(value) if value.contains_key("hex") => {
                json!(viewer(&Value::Object(value.clone())))
            }
            // Only a part of what 2.0 asks before it deletes
            Value::Object(rules) => {
                rules.remove("safe_to_delete");
                value
            }
            _ => value,
        });
        if let Some(got) = answer(&input)
            && got != output
        {
            wrong.push(format!(
                "{name}: {input}\n  want {output:?}\n  got  {got:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// One test, in the order the cases were made in: some of them make folders that
/// others find.
#[test]
fn folders_are_those_of_1x() {
    let Some((files, _volumes)) = nas() else {
        return;
    };
    check("display-path", |input| {
        let shown = files.shown_folder(&viewer(&input["viewer"]), &path(&input["path"]));
        Some(Ok(json!(shown)))
    });
    check("folder-list", |input| Some(lists(&files, input)));
    check("folder-rules", |input| Some(Ok(rules(&files, input)?)));
    check("resolve-path", |input| {
        let Value::String(folder) = &input["folder"] else {
            // A request is text
            return None;
        };
        let found = files.find_folder(&viewer(&input["viewer"]), folder);
        Some(match found {
            Some(folder) => Ok(json!(text(folder))),
            None => Err("folder_not_allowed".to_owned()),
        })
    });
    check("work-folder", |input| {
        let to = match &*text(path(&input.get("move").cloned()?)) {
            "" => path(&input["temp"]),
            to => to.into(),
        };
        let users = input["user_data"].as_bool().unwrap();
        let id = String::from_utf8(bytes(&input["id"])).unwrap();
        let work = files.nas().private_folder_for(&to, users, &id);
        Some(Ok(json!(work.map(text).unwrap_or_default())))
    });
}

fn viewer(value: &Value) -> String {
    lossy(&bytes(value)).into_owned()
}

fn rules(files: &Files, input: &Value) -> Option<Value> {
    let nas = files.nas();
    if let Some(account) = input.get("home_of") {
        return Some(json!(
            nas.home(&viewer(account)).map(text).unwrap_or_default()
        ));
    }
    if let Some(admin) = input.get("admin") {
        let [temp, to] = ["temp", "move"].map(|key| path(&input[key]));
        let users = !admin.as_bool()? || nas.is_user_tree(&temp) || nas.is_user_tree(&to);
        return Some(json!({"user_dest": users}));
    }
    let at = path(input.get("path")?);
    if at.starts_with("/share/homes") {
        // The way through QTS's link: nothing here is asked about one
        return None;
    }
    let mut all = json!({"user_tree": nas.is_user_tree(&at)});
    if at.starts_with("/") {
        all["volume"] = json!(nas.is_volume(&at));
        all["in_staging"] = json!(is_private(&at.join("x")));
    }
    if input_has_owner(input) {
        let owner = |admin| {
            let ids = nas.owner_of("bob", admin, &at);
            let accounts = nas.accounts.list().iter();
            let mut names = accounts.filter(|a| Some((a.uid, a.gid)) == ids);
            names.next().map(|a| a.name.clone()).unwrap_or_default()
        };
        all["owner_for_admin"] = json!(owner(true));
        all["owner_for_user"] = json!(owner(false));
        if at.starts_with("/") {
            all["choosable"] = json!(files.usable(&at).is_ok());
        }
    }
    Some(all)
}

/// The first list of paths was asked about more.
fn input_has_owner(input: &Value) -> bool {
    let all = cases("folder-rules");
    let case = all.iter().find(|case| case.input == *input).unwrap();
    case.output
        .as_ref()
        .unwrap()
        .get("owner_for_user")
        .is_some()
}

fn lists(files: &Files, input: &Value) -> Result<Value, String> {
    let folder = |folder: Folder| {
        json!({
            "name": folder.name,
            "path": folder.path,
            "writable": folder.writable,
            "choosable": folder.choosable,
        })
    };
    let folders = |list: Vec<Folder>| json!(list.into_iter().map(folder).collect::<Vec<_>>());
    if let Some(account) = input.get("download_folder_of") {
        return Ok(json!(text(files.download_folder(&viewer(account)))));
    }
    if let Some(account) = input.get("make_as") {
        let [parent, name] = ["in", "folder_name"].map(|key| viewer(&input[key]));
        let made = files.make_folder(&viewer(account), &parent, &name);
        return made
            .map(Value::from)
            .map_err(|error| error.code().to_owned());
    }
    let (real, shown) = (path(&input["real"]), viewer(&input["display"]));
    if real.as_os_str().is_empty() {
        let list = files.shared_folders();
        assert!(list.iter().all(|share| share.free > Some(0)), "{list:?}");
        return Ok(folders(list));
    }
    let list = files.list_folders(&real, &shown).map(folders);
    list.map_err(|error| error.code().to_owned())
}

#[test]
fn names_are_those_of_1x() {
    check("folder-names", |input| {
        let name = bytes(input);
        // A new folder's name comes in a request, as text
        let good = std::str::from_utf8(&name).is_ok_and(pickers::is_good_name);
        let shown = lossy(&name);
        Some(Ok(json!({
            "valid_folder": good,
            "hidden": pickers::is_hidden(&shown),
            "control_file": is_control_file(OsString::from_vec(name.clone())),
            "valid_name": crate::files::nas::plain_name(&shown).is_some(),
        })))
    });
}

/// Strictly inside a folder of the task, and nothing QTS or a user cannot do
/// without.
#[test]
fn what_a_task_may_delete() {
    let Some(world) = super::world::World::new() else {
        return;
    };
    let nas = world.nas();
    let volume = text(&world.a);
    let task = [text(world.home("alice")), text(world.download())];
    let mut folders: Vec<&str> = task.iter().map(|folder| &**folder).collect();
    let may = |folders: &[&str], path: &str| {
        nas.may_delete(folders, Path::new(&format!("{volume}{path}")))
    };
    assert!(may(&folders, "/homes/alice/Download/x"));
    assert!(may(&folders, "/Download/x/y"));
    for path in [
        "/homes/alice/Download",
        "/homes/alice/Download/../x",
        "/homes/bob/Download/x",
        "/Download",
        "/Downloads/x",
        "/Public/x",
        "",
    ] {
        assert!(!may(&folders, path), "{path}");
    }
    let above = [volume.clone(), text(world.a.join("homes")), String::new()];
    folders.extend(above.iter().map(|folder| &**folder));
    for path in [
        "/homes",
        "/homes/bob",
        "/homes/bob/Download",
        "/Public",
        "/new/x",
    ] {
        assert_eq!(may(&folders, path), path == "/new/x", "{path}");
    }
    assert!(!nas.may_delete(&["/etc", "/"], Path::new("/etc/passwd")));
}

#[test]
fn a_volume_is_no_share() {
    let Some(world) = super::world::World::new() else {
        return;
    };
    let nas = world.nas();
    assert!(nas.is_volume(&world.a));
    for path in [
        &world.download(),
        &world.small,
        Path::new("/"),
        Path::new(V1),
    ] {
        assert!(
            !nas.is_volume(path) || path == Path::new(V1),
            "{}",
            path.display()
        );
    }
}
