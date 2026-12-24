use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use dcd_compat::encoding::hex;
use dcd_store::Batch;
use serde_json::{Value, json};

use super::*;
use crate::sha256;

const VERSIONS: [&str; 4] = ["0.9.1", "1.3.0", "1.4.5", "1.5.1"];

/// A NAS with the database an old version left behind.
async fn left_by(version: &str) -> World {
    World::with(None, |nas| {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3);
        let archive = format!("tests/fixtures/data/data-{version}.tar.gz");
        let done = Command::new("tar")
            .arg("-xzf")
            .arg(repository.unwrap().join(archive))
            .arg("-C")
            .arg(&nas.root)
            .status();
        assert!(done.unwrap().success());
        let data = nas.path("share/CACHEDEV1_DATA/.qpkg/DownloadCenter/data");
        fs::rename(data.join("dc.db"), nas.path("dc.db")).unwrap();
    })
    .await
}

/// The accounts and tokens of old versions: they are read as they were, and a
/// token goes on working.
#[tokio::test]
async fn accounts_and_tokens_of_old_versions() {
    for version in VERSIONS {
        let w = left_by(version).await;
        let users = w.store.read(|db| db.users()).await.unwrap();
        assert!(users.len() >= 3, "{version}");
        for row in users {
            let user = w.auth.user(&row.name).await.unwrap().unwrap();
            assert_eq!(
                (user.role, user.last_login_at),
                (row.role.as_str(), row.last_login_at)
            );
            assert_eq!(json::string(&user.prefs).unwrap(), row.prefs, "{version}");
        }
        let admin = person("admin");
        let tokens = w
            .auth
            .all_tokens(admin.admin_in_person().unwrap())
            .await
            .unwrap();
        assert!(tokens.len() >= 2, "{version}");
        for token in tokens {
            let row = w.row(&token.id).await;
            assert_eq!(token.row(), row, "{version}");
            // Their values are not known, so this one gets a value as 1.x made
            // them
            let mut known = row.clone();
            known.secret_hash = hex(&sha256("secret_with_a_line"));
            let mut batch = Batch::new();
            batch.update_token(known);
            w.store.write(batch).await.unwrap();
            let value = format!("dct_{}_secret_with_a_line", &row.id[4..]);
            let place = if row.ip_allow == "[]" {
                "192.0.2.1"
            } else {
                "10.77.0.5"
            };
            let caller = w.token(&value, place).await.unwrap();
            assert_eq!(caller.user(), row.owner);
            assert_eq!(caller.sees_all(), row.tasks == "all");
            let names = caller.scopes().iter().map(|s| s.to_string());
            assert_eq!(
                json::string(&names.collect::<Vec<_>>()).unwrap(),
                row.scopes
            );
            assert!(caller.may_read_files());
        }
    }
}

/// A running 1.5.1.
struct Before(Child, u16);

impl Before {
    /// Starts `program` on the database of `w`, which nobody else has open.
    fn start(program: &Path, root: &Path, port: u16) -> Before {
        fs::create_dir_all(root.join("data/logs")).unwrap();
        fs::create_dir_all(root.join("web")).unwrap();
        fs::rename(root.join("../dc.db"), root.join("data/dc.db")).unwrap();
        let log = fs::File::create(root.join("data/logs/dcd.log")).unwrap();
        let child = Command::new(program)
            .args([
                "serve",
                "-dev-user",
                "admin",
                "-port",
                &port.to_string(),
                "-root",
            ])
            .arg(root)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn();
        let mut this = Before(child.unwrap(), port);
        for _ in 0..600 {
            if let Some((200, _)) = this.ask("GET", "healthz", "", "") {
                return this;
            }
            let log = || fs::read_to_string(root.join("data/logs/dcd.log")).unwrap();
            assert!(this.0.try_wait().unwrap().is_none(), "it ended: {}", log());
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("it does not answer");
    }

    fn ask(&self, method: &str, path: &str, token: &str, body: &str) -> Option<(u16, String)> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.1)).ok()?;
        let credentials = match token {
            "" => "X-Requested-With: XMLHttpRequest".to_owned(),
            token => format!("Authorization: Bearer {token}"),
        };
        write!(
            stream,
            "{method} /DownloadCenter/{path} HTTP/1.0\r\nHost: nas\r\nConnection: close\r\n{credentials}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .ok()?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).ok()?;
        let status = answer.split(' ').nth(1)?.parse().ok()?;
        let (_, body) = answer.split_once("\r\n\r\n")?;
        Some((status, body.to_owned()))
    }

    fn stop(mut self, root: &Path) {
        let id = self.0.id().to_string();
        let done = Command::new("sh").args(["-c", "kill $0", &id]).status();
        assert!(done.unwrap().success());
        assert!(self.0.wait().unwrap().success());
        fs::rename(root.join("data/dc.db"), root.join("../dc.db")).unwrap();
        // Closed properly, it leaves nothing beside the file
        assert!(!root.join("data/dc.db-wal").exists());
    }
}

/// Going back to 1.5.1 and forth again. It knows the tokens made here, except
/// that those with a limit it does not know are worth nothing there.
/// `DC_BEFORE` is its program; it needs an account `admin` in the group
/// `administrators`, so this runs in a container.
#[tokio::test]
async fn back_to_1_5_1() {
    let Some(program) = std::env::var_os("DC_BEFORE").map(PathBuf::from) else {
        println!("DC_BEFORE is not set");
        return;
    };
    for (port, version) in (18762..).zip(VERSIONS) {
        let mut w = left_by(version).await;
        let admin = person("admin");
        let by = admin.session().unwrap();
        let may = |token: &mut Token| {
            token.scopes = vec!["stats:read".into(), "tasks:read".into()];
            token.tasks = "all".into();
        };
        let (free, free_value) = w.make(&admin, may).await;
        let (limited, limited_value) = w
            .make(&admin, |token| {
                may(token);
                token.no_file_content = true;
            })
            .await;
        for value in [&free_value, &limited_value] {
            w.token(value, "192.0.2.1").await.unwrap();
        }
        w.auth
            .audit(&limited.id, "admin", &at("192.0.2.1"), "GET", "/stats", 200);
        w.session("carol-1", "192.0.2.1").await.unwrap();
        w.auth
            .set_prefs(
                person("carol").session().unwrap(),
                &prefs(r#"{"theme":"dark"}"#),
            )
            .await
            .unwrap();
        let rows = w.store.read(|db| db.tasks()).await.unwrap();
        let tasks = rows.len();
        let mut batch = Batch::new();
        for row in rows {
            batch.put_task(row);
        }
        w.store.write(batch).await.unwrap();
        w.auth.flush().await.unwrap();
        w.store.close();

        let root = w.nas.path("before");
        let before = Before::start(&program, &root, port);
        let ask = |method: &str, path: &str, token: &str, body: &Value| {
            let body = if body.is_null() {
                String::new()
            } else {
                body.to_string()
            };
            let path = format!("api/v1/{path}");
            let (status, answer) = before.ask(method, &path, token, &body).unwrap();
            (status, serde_json::from_str::<Value>(&answer).unwrap())
        };
        let (status, answer) = ask("GET", "stats", &free_value, &Value::Null);
        assert_eq!(status, 200, "{version}: {answer}");
        let (status, answer) = ask("GET", "stats", &limited_value, &Value::Null);
        assert_eq!(
            (status, &answer["error"]["code"]),
            (401, &json!("token_invalid")),
            "{answer}"
        );
        let (status, answer) = ask("GET", "tasks", &free_value, &Value::Null);
        let shown = answer["tasks"].as_array().map_or(0, Vec::len);
        assert!(
            status == 200 && shown > 0 && shown == tasks,
            "{version}: {shown} of {tasks}"
        );
        // It shows both, and what they were used for
        let (_, listed) = ask("GET", "tokens?all=1", "", &Value::Null);
        let ids = listed["tokens"].as_array().unwrap();
        let has = |id: &str| {
            ids.iter()
                .any(|token| token["id"] == id && token["use_count"] != 0)
        };
        assert!(has(&free.id) && has(&limited.id), "{listed}");
        let (_, log) = ask("GET", "tokens/audit", "", &Value::Null);
        assert!(
            log["audit"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["token_id"] == *limited.id)
        );
        let wanted = json!({"name": "made by 1.5.1", "scopes": ["stats:read"], "folders": []});
        let (status, made) = ask("POST", "tokens", "", &wanted);
        assert_eq!(status, 200, "{made}");
        before.stop(&root);

        // And here again
        w.store = Store::open(&w.nas.path("dc.db")).unwrap();
        w.auth = Auth::new(w.store.clone(), w.nas.qts(), ProxySecret::default(), None);
        w.token(made["value"].as_str().unwrap(), "192.0.2.1")
            .await
            .unwrap();
        assert!(
            w.token(&free_value, "192.0.2.1")
                .await
                .unwrap()
                .may_read_files()
        );
        assert!(
            !w.token(&limited_value, "192.0.2.1")
                .await
                .unwrap()
                .may_read_files()
        );
        assert_eq!(
            w.auth.token(by, &free.id).await.unwrap().unwrap().use_count,
            4
        );
        let carol = w.auth.user("carol").await.unwrap().unwrap();
        assert_eq!(json::string(&carol.prefs).unwrap(), r#"{"theme":"dark"}"#);
    }
}
