use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dcd_release::PublicKey;
use dcd_trackers::Judge;
use serde_json::{Value, json};

use super::super::packages;
use super::super::trackers::Sources;
use super::fake::{GitHub, REPOSITORY};
use super::server::{Answer, Server, lookup, net, no_roots, own};
use super::{CHANGELOG, Folder, Outcome, run_at};
use crate::console::Console;

/// A folder with a signed release, and GitHub without any.
struct Case {
    folder: Folder,
    github: GitHub,
    version: &'static str,
}

impl Case {
    fn new(name: &str, version: &'static str) -> Case {
        let folder = Folder::new(name);
        folder.release(version);
        folder.write("CHANGELOG.md", CHANGELOG);
        let github = GitHub::start();
        Case {
            folder,
            github,
            version,
        }
    }

    fn run(&self, command: &str) -> Outcome {
        let tag = format!("v{}", self.version);
        let [folder, changelog, public, out] =
            ["", "CHANGELOG.md", "pub", "updates.json"].map(|name| self.folder.path(name));
        let mut args = vec!["-repo", REPOSITORY, "-changelog", &changelog, "-tag", &tag];
        args.extend([
            "-pub", &public, "-dir", &folder, "-commit", "0123abcd", "-out", &out,
        ]);
        if command == "draft" {
            args.extend(["-version", self.version]);
        }
        run_at(&self.github.api(), command, &args)
    }

    fn id(&self) -> String {
        let public = self.folder.read("pub");
        PublicKey::parse(public.as_bytes()).unwrap().id()
    }

    fn feed(&self) -> Value {
        serde_json::from_str(&self.folder.read("updates.json")).unwrap()
    }
}

#[test]
fn from_draft_to_feed() {
    for (version, prerelease) in [("2.0.0", false), ("2.0.0-beta.1", true), ("1.5.1", false)] {
        let case = Case::new(&format!("draft-{version}"), version);
        let files = ["SHA256SUMS", "SHA256SUMS.sig", "release.json"].map(String::from);
        let files = [files.to_vec(), packages(version).to_vec()].concat();
        let uploads: String = files
            .iter()
            .map(|name| format!("  uploading {name}\n"))
            .collect();
        let page = "https://github.com/owner/name/1\n";

        let expected = format!("created draft release v{version}\n{uploads}{page}");
        assert_eq!(case.run("draft"), Outcome::new(0, &expected, ""));
        assert_eq!(case.github.names(), files);
        let asked = case.github.server.asked();
        let target = "/repos/owner/name/releases?per_page=100&page=1";
        assert_eq!((&*asked[0].method, &*asked[0].target), ("GET", target));
        for (name, value) in [
            ("accept", "application/vnd.github+json"),
            ("x-github-api-version", "2022-11-28"),
            ("user-agent", "dctool"),
            ("authorization", "Bearer secret-token"),
        ] {
            assert_eq!(asked[0].header(name), Some(value));
        }
        let body: Value = serde_json::from_str(&asked[1].body).unwrap();
        let notes = dcd_release::notes(CHANGELOG, version).unwrap();
        let expected = json!({
            "tag_name": format!("v{version}"),
            "target_commitish": "0123abcd",
            "name": format!("Download Center {version}"),
            "body": notes,
            "draft": true,
            "prerelease": prerelease,
        });
        assert_eq!(body, expected);

        let checked = format!(
            "draft v{version}: 4 packages, list and signature (key {}) check out\n",
            case.id()
        );
        assert_eq!(case.run("verify"), Outcome::new(0, &checked, ""));

        // Another attempt replaces all files, and what does not belong goes
        case.github.add_file("notes.txt", "x");
        assert_eq!(case.run("verify").code, 1);
        let expected = format!(
            "refilling the existing draft release v{version}\n  deleting notes.txt\n{uploads}{page}"
        );
        assert_eq!(case.run("draft"), Outcome::new(0, &expected, ""));
        assert_eq!(case.github.names(), files);
        assert_eq!(case.run("verify"), Outcome::new(0, &checked, ""));

        // Drafts are in no feed
        let out = case.folder.path("updates.json");
        let expected = format!("{out}: 0 releases\n");
        assert_eq!(case.run("feed"), Outcome::new(0, &expected, ""));

        let expected = format!("published {page}");
        assert_eq!(case.run("publish"), Outcome::new(0, &expected, ""));
        let asked = case.github.server.asked().pop().unwrap();
        assert_eq!(asked.method, "PATCH");
        let expected = json!({
            "draft": false,
            "body": notes,
            "prerelease": prerelease,
            "make_latest": if prerelease { "false" } else { "true" },
        });
        assert_eq!(
            serde_json::from_str::<Value>(&asked.body).unwrap(),
            expected
        );

        let expected = format!("{out}: 1 releases\n");
        assert_eq!(case.run("feed"), Outcome::new(0, &expected, ""));
        let feed = case.feed();
        let (latest, other) = ("latest", "latest_prerelease");
        let (latest, other) = if prerelease {
            (other, latest)
        } else {
            (latest, other)
        };
        assert_eq!(
            (&feed[latest], &feed[other]),
            (&json!(version), &Value::Null)
        );

        // What is published stays as it is
        let text = format!("release v{version} is already published\n");
        for command in ["draft", "verify", "publish"] {
            let expected = format!("dctool release {command}: {text}");
            assert_eq!(case.run(command), Outcome::new(1, "", &expected));
        }
    }
}

#[test]
fn damaged_uploads() {
    let case = Case::new("damaged", "2.0.0");
    assert_eq!(case.run("draft").code, 0);
    let ids: Vec<i64> = case
        .github
        .state
        .lock()
        .unwrap()
        .files
        .keys()
        .copied()
        .collect();
    assert_eq!(ids.len(), 7);
    let change = |id: i64, content: &str| {
        let mut state = case.github.state.lock().unwrap();
        state.files.insert(id, content.to_owned()).unwrap()
    };
    for id in ids {
        let good = change(id, "");
        for at in [0, good.len() / 2, good.len() - 2] {
            let mut bad = good.clone().into_bytes();
            bad[at] ^= 1;
            change(id, std::str::from_utf8(&bad).unwrap());
            let checked = case.run("verify");
            assert_eq!((checked.code, &*checked.out), (1, ""), "{id} {at}");
        }
        change(id, &good);
        assert_eq!(case.run("verify").code, 0);
    }
    // The feed leaves such a release out, says so, and is still written. It
    // reads only the list and its signature: GitHub does not change files
    assert_eq!(case.run("publish").code, 0);
    let list = case.folder.read("SHA256SUMS");
    let first = change(2, &list.replacen(['0', '1', '2', '3'], "4", 1));
    assert_eq!(first, list);
    let feed = case.run("feed");
    assert_eq!(feed.code, 0);
    assert!(feed.errors.starts_with("left out "), "{feed:?}");
    assert_eq!(case.feed()["releases"], json!([]));
}

#[test]
fn refusals() {
    let case = Case::new("refusals", "2.0.0");
    let none = "no release for v2.0.0: run tools/release.sh, which creates the draft before pushing the tag";
    for command in ["verify", "publish"] {
        let expected = format!("dctool release {command}: {none}\n");
        assert_eq!(case.run(command), Outcome::new(1, "", &expected));
    }
    // Nothing is made at GitHub before all files are there
    let package = case.folder.path(&packages("2.0.0")[3]);
    std::fs::remove_file(&package).unwrap();
    let before = case.github.server.count();
    let expected = format!("dctool release draft: stat {package}: no such file or directory\n");
    assert_eq!(case.run("draft"), Outcome::new(1, "", &expected));
    assert_eq!(case.github.server.count(), before);

    let api = case.github.api();
    let token = case.folder.write("token", " another-token\n");
    let empty = case.folder.write("empty", "\n");
    let public = case.folder.path("pub");
    let run = |args: &[&str]| run_at(&api, "verify", &[&["-pub", &*public], args].concat());
    for (args, error) in [
        (
            &[
                "-tag",
                "v2.0.0",
                "-repo",
                REPOSITORY,
                "-token-file",
                &*token,
            ][..],
            format!(
                "GET {api}/repos/owner/name/releases?per_page=100&page=1: HTTP 401: Bad credentials"
            ),
        ),
        (
            &[
                "-tag",
                "v2.0.0",
                "-repo",
                REPOSITORY,
                "-token-file",
                &*empty,
            ],
            format!("{empty} is empty"),
        ),
        (&["-tag", "v2.0.0"], "missing -repo".to_owned()),
        (
            &["-tag", "2.0.0", "-repo", REPOSITORY],
            "tag \"2.0.0\" is not v<version>".to_owned(),
        ),
    ] {
        let expected = format!("dctool release verify: {error}\n");
        assert_eq!(run(args), Outcome::new(1, "", &expected));
    }
}

/// More releases than fit on a page.
#[test]
fn pages() {
    let case = Case::new("pages", "2.0.0");
    assert_eq!(case.run("draft").code, 0);
    {
        let mut state = case.github.state.lock().unwrap();
        for n in 0..230 {
            let old = json!({"id": 1000 + n, "tag_name": format!("old-{n}"), "assets": []});
            state.releases.insert(0, old);
        }
    }
    assert_eq!(case.run("verify").code, 0);
    let asked = case.github.server.asked();
    let last = asked
        .iter()
        .rfind(|asked| asked.target.contains("per_page"));
    assert!(last.unwrap().target.ends_with("&page=3"));
}

#[tokio::test]
async fn tracker_list() {
    let up = Arc::new(AtomicBool::new(true));
    let is_up = up.clone();
    let source = Server::start(move |_| {
        if !is_up.load(Ordering::Relaxed) {
            return Answer::new(502, &[], "down");
        }
        Answer::ok(
            "udp://a.example.org:6969/announce\n\nhttp://10.0.0.1/announce\n\n\
             https://b.example.org:443/announce\n\nudp://lan.example.org:1/announce\n",
        )
    });
    let published = Server::start(|_| {
        Answer::ok(
            r#"{"schema":1,"generated":1,"source":"newtrackon","trackers":["udp://old.example.org:1/announce"]}"#,
        )
    });
    let (source, published) = (source.await, published.await);
    let names: &[(&str, &[&str])] = &[
        ("a.example.org", &["93.184.216.34"]),
        ("b.example.org", &["93.184.216.34"]),
        ("old.example.org", &["93.184.216.34"]),
        ("lan.example.org", &["10.1.2.3"]),
    ];
    let (source, published) = (source.url("/stable"), published.url("/trackers.json"));
    let list = async |previous: &str| {
        let sources = Sources {
            net: net(names),
            judge: Judge::with(no_roots(), lookup(names), own()),
            source: &source,
            previous,
            now: 1_800_000_000,
        };
        let (mut out, mut errors) = (Vec::new(), Vec::new());
        let mut console = Console {
            out: &mut out,
            errors: &mut errors,
        };
        let result = sources.list(&mut console).await;
        let result = result.map(|(list, from)| (list, from.to_owned()));
        assert!(out.is_empty());
        (
            result.map_err(|error| error.to_string()),
            String::from_utf8(errors).unwrap(),
        )
    };
    let file = |trackers: &[&str]| {
        let trackers: Vec<String> = trackers
            .iter()
            .map(|url| format!("    \"{url}\""))
            .collect();
        format!(
            "{{\n  \"schema\": 1,\n  \"generated\": 1800000000,\n  \"source\": \"newtrackon\",\n  \"trackers\": [\n{}\n  ]\n}}\n",
            trackers.join(",\n")
        )
    };

    // What stands for something inside a local network is never published
    let good = file(&[
        "udp://a.example.org:6969/announce",
        "https://b.example.org:443/announce",
    ]);
    let expected = (Ok((good, source.clone())), String::new());
    assert_eq!(list(&published).await, expected);

    // The published list stays when there is no new one
    up.store(false, Ordering::Relaxed);
    let down = format!("{source}: HTTP 502\n");
    let old = file(&["udp://old.example.org:1/announce"]);
    let expected = (Ok((old, published.clone())), down.clone());
    assert_eq!(list(&published).await, expected);

    let expected = (Err(format!("HTTP 502; {source}: HTTP 502")), down.clone());
    assert_eq!(list(&source).await, expected);
    assert_eq!(list("").await, (Err("HTTP 502".to_owned()), down));
}

/// The site is published without the list too.
#[test]
fn no_tracker_list_is_no_error() {
    let folder = Folder::new("trackers");
    let out = folder.path("trackers.json");
    let nobody = "http://127.0.0.1:1/";
    let done = run_at("", "trackers", &["-out", &out, "-source", nobody]);
    assert_eq!((done.code, &*done.out), (0, ""));
    let last = done.errors.lines().last().unwrap();
    assert!(last.starts_with("trackers.json not written: "), "{done:?}");
    assert!(!std::fs::exists(&out).unwrap());
}
