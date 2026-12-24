//! The engine runs as root, and nothing that a server says, or that somebody
//! put into the folder of a task, leads it anywhere else or ends dcd.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;
use std::time::Duration;

use dcd_engine::{Add, code};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::world::{
    Answer, File, FileServer, Rig, Scratch, Server, Setup, add, check, http_proxy, noise, run,
};

const BEFORE: &[u8] = b"ORIGINAL CONTENT\n";

/// A file outside of the folder of the task, which must stay as it is.
struct Victim(Scratch);

impl Victim {
    fn new() -> Victim {
        let folder = Scratch::new();
        fs::write(folder.join("target.conf"), BEFORE).unwrap();
        Victim(folder)
    }

    fn path(&self) -> std::path::PathBuf {
        self.0.join("target.conf")
    }

    fn is_unchanged(&self) {
        assert!(fs::symlink_metadata(self.path()).unwrap().is_file());
        check(self.path(), BEFORE);
    }
}

#[test]
fn a_link_as_the_folder() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "ATTACKER CONTENT\n")).await;
        let rig = Rig::start(Setup::default()).await?;
        let (victim, home) = (Victim::new(), Scratch::new());
        let work = home.join("0123hash");
        symlink(&*victim.0, &work).unwrap();
        std::os::unix::fs::lchown(&work, Some(54321), Some(54321)).unwrap();
        rig.run(Add {
            dir: work.to_str().unwrap().into(),
            out: "target.conf".into(),
            ..add("wl", server.url("/x"), &home)
        })
        .await;
        let (code, message) = rig.error("wl").await;
        victim.is_unchanged();
        assert_eq!(code, code::CREATE_FOLDER);
        assert!(
            message.starts_with("the download folder cannot be used: "),
            "{message}"
        );
        Some(())
    });
}

/// Links that only root can have made are fine, as `/share/homes` is one.
#[test]
fn a_link_on_the_way_to_the_folder() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "data")).await;
        let rig = Rig::start(Setup::default()).await?;
        for (id, mode, good) in [
            ("t1", 0o755, true),
            ("t2", 0o1755, true),
            ("t3", 0o777, false),
        ] {
            let home = Scratch::new();
            fs::create_dir(home.join("real")).unwrap();
            fs::create_dir(home.join("links")).unwrap();
            fs::set_permissions(home.join("links"), fs::Permissions::from_mode(mode)).unwrap();
            symlink("../real", home.join("links/work")).unwrap();
            rig.run(Add {
                dir: format!("{}/links/work", home.text()),
                ..add(id, server.url("/f.bin"), &home)
            })
            .await;
            if good {
                rig.complete(id).await;
                check(home.join("real/f.bin"), b"data");
            } else {
                assert_eq!(rig.error(id).await.0, code::CREATE_FOLDER);
            }
        }
        Some(())
    });
}

#[test]
fn a_link_as_the_file() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "ATTACKER CONTENT\n")).await;
        let rig = Rig::start(Setup::default()).await?;
        for hard in [false, true] {
            let (victim, dir) = (Victim::new(), Scratch::new());
            let name = dir.join("movie.mp4");
            if hard {
                fs::hard_link(victim.path(), &name).unwrap();
            } else {
                symlink(victim.path(), &name).unwrap();
            }
            let id = format!("link-{hard}");
            rig.run(add(&id, server.url("/movie.mp4"), &dir)).await;
            let (code, _) = rig.error(&id).await;
            assert_eq!(code, code::CREATE_FILE);
            victim.is_unchanged();
        }
        Some(())
    });
}

/// A link in the place of the control file is replaced, and never written
/// through.
#[test]
fn a_link_as_the_control_file() {
    run(async {
        let server = FileServer::start(File {
            data: noise(6 << 20, 20),
            etag: "\"c\"".into(),
            ranges: true,
            delay: Duration::from_millis(15),
            held: true,
            ..File::default()
        })
        .await;
        let (one, two, dir) = (Victim::new(), Victim::new(), Scratch::new());
        symlink(one.path(), dir.join(".c.bin.dcdl.tmp")).unwrap();
        symlink(two.path(), dir.join(".c.bin.dcdl")).unwrap();
        let rig = Rig::start(Setup::default()).await?;
        rig.run(add("cl", server.url("/c.bin"), &dir)).await;
        rig.reach("cl", 1 << 20).await;
        rig.engine.stop().await;
        one.is_unchanged();
        two.is_unchanged();
        let control = fs::symlink_metadata(dir.join(".c.bin.dcdl")).unwrap();
        assert!(control.is_file());
        assert_eq!(control.permissions().mode() & 0o777, 0o600);
        Some(())
    });
}

#[test]
fn an_impossible_size() {
    run(async {
        let server = Server::start(|_| {
            Answer::new(206, "x").with("Content-Range", "bytes 0-0/9223372036854775807")
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("big", server.url("/big"), &dir)).await;
        let expected = "The server reports an impossible file size";
        assert_eq!(
            rig.error("big").await,
            (code::BAD_RESPONSE.into(), expected.into())
        );
        Some(())
    });
}

#[test]
fn control_files_that_do_not_add_up() {
    run(async {
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        fs::write(dir.join("f.bin"), [0; 10]).unwrap();
        let good = json!({"v": 1, "ref": "bc", "url": "", "name": "f.bin",
            "size": 16, "piece": 1024, "bits": "00"});
        let mut cases = vec![(good.clone(), true)];
        for (key, value) in [
            ("size", json!(i64::MAX)),
            ("size", json!(-1)),
            ("size", json!(0)),
            ("size", json!(1_u64 << 40)),
            ("size", json!("16")),
            ("piece", json!(0)),
            ("piece", json!(1)),
            ("piece", json!(1_u64 << 62)),
            ("bits", json!("")),
            ("bits", json!("0")),
            ("bits", json!("0000")),
            ("bits", json!("zz")),
            ("bits", json!("+1")),
            // The file is shorter than what this claims to be there
            ("bits", json!("80")),
            ("ref", json!("other")),
            ("name", json!("g.bin")),
            ("name", json!("../f.bin")),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            cases.push((bad, false));
        }
        for (i, (record, taken)) in cases.iter().enumerate() {
            fs::write(dir.join(".f.bin.dcdl"), record.to_string()).unwrap();
            rig.add(add("bc", "http://127.0.0.1:1/f.bin", &dir)).await;
            let status = rig.status("bc");
            assert_eq!(status.total, if *taken { 16 } else { 0 }, "{i}: {record}");
            assert_eq!(status.completed, 0);
            let remove = dcd_engine::Command::Remove { comes_back: false };
            rig.engine.command("bc", remove).await.unwrap();
        }
        Some(())
    });
}

/// A redirect does not lead a guarded download through its proxy to the NAS.
#[test]
fn guard_after_a_redirect_through_a_proxy() {
    run(async {
        let secret = Server::start(|_| Answer::new(200, "SECRET-ONLY-ON-LOOPBACK")).await;
        let (proxy, seen) = http_proxy(None).await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(Add {
            guard: true,
            proxy: format!("http://{proxy}"),
            headers: vec![format!("X-Next: {}", secret.url("/secret.bin"))],
            ..add("pr", "http://203.0.113.10/file.bin", &dir)
        })
        .await;
        let expected = "address 127.0.0.1 is not allowed";
        assert_eq!(
            rig.error("pr").await,
            (code::UNKNOWN.into(), expected.into())
        );
        assert_eq!(
            *seen.lock().unwrap(),
            ["GET http://203.0.113.10/file.bin 203.0.113.10"]
        );
        assert!(dir.names().is_empty());
        Some(())
    });
}

/// The headers and the login of a task are for the server it names, not for
/// another one that it points at.
#[test]
fn headers_after_a_redirect() {
    run(async {
        let other = Arc::new(Server::start(|_| Answer::new(200, "data")).await);
        let away = other.url("/other");
        let server = Server::start(move |asked| match asked.path.as_str() {
            "/same" => Answer::redirect("/final"),
            "/final" => Answer::new(200, "data"),
            _ => Answer::redirect(away.clone()),
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        for (id, path) in [("r1", "/away"), ("r2", "/same")] {
            let dir = Scratch::new();
            rig.run(Add {
                headers: vec!["X-Token: SECRET".into(), "Cookie: s=1".into()],
                user: "u".into(),
                password: "p".into(),
                ..add(id, server.url(path), &dir)
            })
            .await;
            rig.complete(id).await;
        }
        let said = |asked: &super::world::Asked| {
            ["X-Token", "Cookie", "Authorization", "Accept-Encoding"]
                .map(|name| asked.header(name).to_owned())
                .join("|")
        };
        let all = "SECRET|s=1|Basic dTpw|identity";
        let seen: Vec<_> = server.seen().iter().map(said).collect();
        assert_eq!(seen, [all, all, all]);
        let seen: Vec<_> = other.seen().iter().map(said).collect();
        assert_eq!(seen, ["|||identity"]);
        Some(())
    });
}

#[test]
fn redirects_end() {
    run(async {
        let server = Server::start(|asked| {
            let n: u32 = asked.path[1..].parse().unwrap();
            if n == 0 {
                Answer::new(200, "data")
            } else {
                Answer::redirect(format!("/{}", n - 1))
            }
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("ten", server.url("/10"), &dir)).await;
        rig.complete("ten").await;
        rig.run(add("eleven", server.url("/11"), &dir)).await;
        let expected = "Maximum (10) redirects followed";
        assert_eq!(
            rig.error("eleven").await,
            (code::REDIRECTS.into(), expected.into())
        );
        // Not where libcurl could go, but dcd does not
        let server = Server::start(|_| Answer::redirect("ftp://127.0.0.1/x")).await;
        rig.run(add("ftp", server.url("/"), &dir)).await;
        assert_eq!(rig.error("ftp").await.0, code::UNKNOWN);
        Some(())
    });
}

/// Headers that would fill the first frame are cut by dc-dl.
#[test]
fn huge_headers() {
    run(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = [0; 4096];
                let _ = stream.read(&mut request).await;
                let mut answer = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n".to_owned();
                for i in 0..40 {
                    answer += &format!("X-{i}: {}\r\n", "\x01".repeat(6000));
                }
                let _ = stream.write_all((answer + "\r\ndata").as_bytes()).await;
            }
        });
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("hh", format!("http://{at}/h.bin"), &dir)).await;
        rig.complete("hh").await;
        check(dir.join("h.bin"), b"data");
        Some(())
    });
}
