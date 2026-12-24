use super::*;
use crate::disposition::file_name;
use crate::services::drive::{DOWNLOAD, form, goes_with};

fn page(status: u16, body: &str) -> Answer {
    let body = format!(
        "<!DOCTYPE html><html><head><title>Google Drive</title></head><body>{body}</body></html>"
    );
    let kind = [("Content-Type", "text/html; charset=utf-8")];
    Answer::new(status, &kind, body)
}

fn file(name: &str) -> Answer {
    let headers = [
        ("Content-Type", "application/octet-stream"),
        ("Content-Disposition", name),
        ("Content-Range", "bytes 0-0/12345"),
    ];
    Answer::new(206, &headers, "x")
}

const SIGN_IN: &str = "https://accounts.google.com/ServiceLogin?continue=x";

/// The files and pages of Google Drive, by the ids of the links.
fn drive(asked: &Asked) -> Answer {
    let parameter = |name| parameter(asked, name);
    let id = parameter("id");
    let right = asked.path() == "/download"
        && parameter("export") == "download"
        && parameter("confirm") == "t"
        && asked.header("range") == Some("bytes=0-0")
        && asked.header("accept-language") == Some("en")
        && asked.header("user-agent") == Some("DownloadCenter/1.0");
    if !right {
        return Answer::new(400, &[], "");
    }
    let base = format!("http://{}", asked.header("host").unwrap());
    let scan = format!(
        r#"<form id="download-form" action="{base}/download" method="get">
        <input type="submit" id="uc-download-link" value="Download anyway"/>
        <input type="hidden" name="id" value="{id}">
        <input type="hidden" name="export" value="download">
        <input type="hidden" name="confirm" value="t">
        <input type="hidden" name="uuid" value="u&amp;1"></form>"#
    );
    match id.as_str() {
        "fileRanged0001" => file(r#"attachment; filename="a b.bin""#),
        "fileUtf8Name01" => file("attachment; filename*=UTF-8''%E6%B8%AC%E8%A9%A6.zip"),
        "fileWhole00001" => Answer::new(200, &[("Content-Type", "application/zip")], vec![0; 777]),
        "keyedFile0001" if parameter("resourcekey") == "0-RK" => {
            file(r#"attachment; filename="k.bin""#)
        }
        "scanAgain0001" if parameter("uuid") == "u&1" => file(r#"attachment; filename="big.iso""#),
        "scanAgain0001" | "scanLoop00001" => page(
            200,
            &format!("<p>Google Drive can't scan this file for viruses.</p>{scan}"),
        ),
        "scanPrivate01" if asked.header("cookie") != Some("SID=secret") => {
            Answer::redirect(SIGN_IN)
        }
        "scanPrivate01" if parameter("uuid") == "u&1" => file(r#"attachment; filename="mine.iso""#),
        "scanPrivate01" => page(200, &scan),
        // Shared with one user: only the session of that one gets it
        "sharedWithMe1" if asked.header("cookie") == Some("SID=secret") => {
            file(r#"attachment; filename="mine.bin""#)
        }
        "private000001" | "sharedWithMe1" => Answer::redirect(SIGN_IN),
        "forbidden0001" => page(403, "You need access"),
        "limited000001" => Answer::new(429, &[], ""),
        "quotaPage0001" => page(
            200,
            "<p>Too many users have viewed or downloaded this file recently.</p>",
        ),
        "unknownPage01" => page(200, "<p>Something else</p>"),
        "broken0000001" => Answer::new(500, &[], ""),
        "teapot0000001" => Answer::new(418, &[], ""),
        "foreign000001" => Answer::redirect("http://example.invalid/x"),
        "plainHttp0001" => Answer::redirect("http://doc-0s.google.com/x"),
        // Four times round, or for ever
        "moved00000001" | "movedMore0001" => {
            let step: usize = parameter("step").parse().unwrap_or(0);
            if step == 4 && id == "moved00000001" {
                return file("attachment; filename=moved.bin");
            }
            let step = step + 1;
            Answer::redirect(&format!(
                "/download?id={id}&export=download&confirm=t&step={step}"
            ))
        }
        _ => page(404, "Not Found"),
    }
}

fn share(id: &str) -> String {
    format!("https://drive.google.com/file/d/{id}/view?usp=sharing")
}

#[tokio::test]
async fn public_files() {
    let world = World::new(drive).await;
    for (id, name, size) in [
        ("fileRanged0001", "a b.bin", 12345),
        ("fileUtf8Name01", "測試.zip", 12345),
        ("fileWhole00001", "", 777),
        ("scanAgain0001", "big.iso", 12345),
        ("moved00000001", "moved.bin", 12345),
    ] {
        let bare = Link {
            account: None,
            url: &share(id),
            ..link("alice", "")
        };
        for found in [
            world.resolve("alice", &share(id)).await.unwrap(),
            // An id that is no account changes nothing
            world.resolve_with("alice", "x", &share(id)).await.unwrap(),
            world.hosters.resolve(&bare).await.unwrap().unwrap(),
        ] {
            let more = if id == "scanAgain0001" {
                "&uuid=u%261"
            } else {
                ""
            };
            let address = format!("/download?confirm=t&export=download&id={id}{more}");
            let want = Found {
                url: world.server.url(&address),
                name: name.into(),
                size,
                no_pages: true,
                ..Found::default()
            };
            assert_eq!(found, want, "{id}");
            assert_eq!(found.url, want.url);
        }
    }
    let keyed = format!("{}&resourcekey=0-RK", share("keyedFile0001"));
    assert_eq!(world.resolve("alice", &keyed).await.unwrap().name, "k.bin");
    for (id, want) in [
        ("scanLoop00001", Failure::DrivePage),
        ("private000001", Failure::DrivePrivate),
        ("forbidden0001", Failure::DrivePrivate),
        ("missing000001", Failure::Missing),
        ("limited000001", Failure::DriveBusy),
        ("quotaPage0001", Failure::DriveBusy),
        ("unknownPage01", Failure::DrivePage),
        ("broken0000001", Failure::TryLater),
        ("teapot0000001", Failure::DrivePage),
        ("foreign000001", Failure::DrivePage),
        ("plainHttp0001", Failure::DrivePage),
        ("movedMore0001", Failure::DrivePage),
    ] {
        let got = world.resolve("alice", &share(id)).await;
        assert_eq!(got, Err(want), "{id}");
    }
    let count = world.server.count();
    let folder = "https://drive.google.com/drive/folders/1XyZaBcDeFgHiJ";
    assert_eq!(
        world.resolve("alice", folder).await,
        Err(Failure::DriveFolder)
    );
    assert_eq!(world.server.count(), count);
}

const JAR: &str = "# Netscape HTTP Cookie File\n\
    .google.com\tTRUE\t/\tTRUE\t4102444800\tSID\tsecret\n\
    drive.google.com\tFALSE\t/\tTRUE\t4102444800\tDRIVE\tsecret\n";

#[tokio::test]
async fn files_shared_with_one_account() {
    let world = World::new(drive).await;
    let shared = share("sharedWithMe1");
    assert_eq!(
        world.resolve("alice", &shared).await,
        Err(Failure::DrivePrivate)
    );
    world.put("c1", "alice", "cookies", "", JAR).await;
    world
        .change("c1", |row| row.host = "drive.google.com".into())
        .await;
    let service = world.service_of(&shared).await.unwrap();
    assert_eq!(service, Some(Service::GoogleDrive));
    for account in ["", "c1", "x"] {
        let found = world.resolve_with("alice", account, &shared).await.unwrap();
        assert_eq!((&found.name[..], &found.account[..]), ("mine.bin", "c1"));
        // Those for the address of the download, not those for the link
        assert_eq!(found.headers, ["Cookie: SID=secret"]);
        assert!(found.no_pages);
    }
    // The page with the warning, and what its button leads to
    let found = world
        .resolve("alice", &share("scanPrivate01"))
        .await
        .unwrap();
    assert_eq!((&found.name[..], &found.account[..]), ("mine.iso", "c1"));
    // The cookies of nobody else, none without an account, none of an account
    // that is off or for another site
    let bob = world.resolve_with("bob", "c1", &shared).await;
    assert_eq!(bob, Err(Failure::DrivePrivate));
    let bare = Link {
        account: None,
        ..link("alice", &shared)
    };
    let bare = world.hosters.resolve(&bare).await;
    assert_eq!(bare, Err(Failure::DrivePrivate));
    world
        .change("c1", |row| row.host = "example.com".into())
        .await;
    let other = world.resolve_with("alice", "c1", &shared).await;
    assert_eq!(other, Err(Failure::DrivePrivate));
    let off = |row: &mut AccountRow| (row.host, row.enabled) = (String::new(), false);
    world.change("c1", off).await;
    let off = world.resolve("alice", &shared).await;
    assert_eq!(off, Err(Failure::DrivePrivate));
}

/// The cookies are Google's session of the user: a page or a redirect does not
/// choose who gets them.
#[test]
fn where_the_cookies_go() {
    for (address, goes) in [
        (DOWNLOAD, true),
        ("https://drive.usercontent.google.com:443/uc?id=1", true),
        ("https://DRIVE.usercontent.google.com/download?id=1", true),
        ("http://drive.usercontent.google.com/download?id=1", false),
        ("https://drive.usercontent.google.com:8443/download", false),
        ("https://drive.google.com/uc?id=1", false),
        ("https://docs.google.com/uc?id=1", false),
        ("https://drive.usercontent.google.com.example.com/", false),
        ("https://drive.usercontent.google.com@example.com/", false),
        ("", false),
    ] {
        assert_eq!(goes_with(address, DOWNLOAD), goes, "{address}");
    }
}

#[test]
fn forms() {
    let of = |tag: &str, inputs: &str| {
        let page = format!("<body><form><input name=a></form><FORM {tag}>{inputs}</Form> <p>");
        form(&page, DOWNLOAD)
    };
    let id = r#"<input type="hidden" name="id" value="1Ab">"#;
    let good = r#"id="download-form" action="https://drive.usercontent.google.com/download""#;
    let want = "https://drive.usercontent.google.com/download?id=1Ab";
    for (tag, inputs, want) in [
        (good, id, Some(want)),
        // The query of the address is that of the inputs
        (
            r#"action='https://drive.usercontent.google.com/download?x=1#y' ID="Download-Form""#,
            id,
            Some(want),
        ),
        (
            r#"id="download-form" action="https://u:p@drive.usercontent.google.com/download""#,
            id,
            Some(want),
        ),
        (
            r#"id="download-form" action="https://drive.google.com/uc""#,
            id,
            Some("https://drive.google.com/uc?id=1Ab"),
        ),
        (
            good,
            r#"<INPUT value="a&amp;b&#x3d;&#39;&lt;&nope;&" name="z" TYPE=hidden /><input type=hidden name=id value=1Ab>"#,
            Some(
                "https://drive.usercontent.google.com/download?id=1Ab&z=a%26b%3D%27%3C%26nope%3B%26",
            ),
        ),
        (good, r#"<input type="submit" name="id" value="1Ab">"#, None),
        (good, r#"<input type="hidden" name="id" value="">"#, None),
        (
            r#"data-id="download-form" action="https://drive.google.com/uc""#,
            id,
            None,
        ),
        (r#"id="download-form""#, id, None),
        (r#"id="download-form" action="/download""#, id, None),
        (
            r#"id="download-form" action="https://www.example.com/x""#,
            id,
            None,
        ),
        (
            r#"id="download-form" action="https://google.com.example.com/x""#,
            id,
            None,
        ),
        (
            r#"id="download-form" action="https://notgoogle.com/x""#,
            id,
            None,
        ),
        (
            r#"id="download-form" action="http://drive.google.com/uc""#,
            id,
            None,
        ),
        (
            r#"id="download-form" action="https://accounts.google.com/x""#,
            id,
            None,
        ),
        (
            r#"id="download-form" action="file:///etc/passwd""#,
            id,
            None,
        ),
    ] {
        assert_eq!(of(tag, inputs).as_deref(), want, "{tag} {inputs}");
    }
    assert_eq!(form(&format!("<form {good}>{id}"), DOWNLOAD), None);
    // Neither endless nor as large as it likes
    let many: String = (0..60)
        .map(|i| format!("<input type=hidden name=n{i} value=1>"))
        .collect();
    assert_eq!(of(good, &format!("{id}{many}")), None);
    let long = format!("<input type=hidden name=n value={}>", "x".repeat(5000));
    assert_eq!(of(good, &format!("{id}{long}")), None);
}

#[test]
fn names_in_headers() {
    for (header, name) in [
        (r#"attachment; filename="a b.bin""#, "a b.bin"),
        (r#"attachment;filename=a.bin"#, "a.bin"),
        (
            r#"attachment; filename="a;\"b\".bin"; size=5"#,
            "a;\"b\".bin",
        ),
        (
            r#"attachment; filename="_.bin"; filename*=UTF-8''%E9%9B%BB%E5%BD%B1.bin"#,
            "電影.bin",
        ),
        (
            r#"attachment; filename*=utf-8'en'%E9%9B%BB.bin; filename="_.bin""#,
            "電.bin",
        ),
        (
            r#"attachment; filename*=koi8-r''%E9.bin; filename="_.bin""#,
            "_.bin",
        ),
        (
            r#"attachment; filename*=UTF-8''%zz; filename="_.bin""#,
            "_.bin",
        ),
        ("attachment", ""),
        ("", ""),
        (r#"attachment; filename="open"#, ""),
        ("attachment; filename", ""),
        (r#"attachment; filename="a"b"#, ""),
    ] {
        assert_eq!(file_name(header), name, "{header}");
    }
}
