//! GitHub as far as the release commands use it. It keeps everything in memory
//! and is only on the loopback network.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::runtime::Runtime;

use super::server::{Answer, Asked, Server};

pub const REPOSITORY: &str = "owner/name";

#[derive(Default)]
pub struct State {
    pub releases: Vec<Value>,
    pub files: BTreeMap<i64, String>,
    last_id: i64,
}

fn number(id: &str) -> i64 {
    id.parse().unwrap()
}

impl State {
    fn id(&mut self) -> i64 {
        self.last_id += 1;
        self.last_id
    }

    fn release(&mut self, id: &str) -> Option<&mut Value> {
        let mut releases = self.releases.iter_mut();
        releases.find(|release| release["id"] == number(id))
    }

    fn add_file(&mut self, release: &str, host: &str, name: &str, content: String) {
        let id = self.id();
        let asset = json!({
            "id": id,
            "name": name,
            "size": content.len(),
            "url": format!("http://{host}/repos/{REPOSITORY}/releases/assets/{id}"),
            "browser_download_url": format!("http://{host}/download/{id}/{name}"),
        });
        self.files.insert(id, content);
        let release = self.release(release).unwrap();
        release["assets"].as_array_mut().unwrap().push(asset);
    }

    fn answer(&mut self, asked: &Asked) -> Answer {
        let host = asked.header("host").unwrap();
        let prefix = format!("/repos/{REPOSITORY}/releases");
        // The files come from another server
        if let Some(id) = asked.path().strip_prefix("/files/") {
            assert_eq!(asked.header("authorization"), None);
            return Answer::ok(&self.files[&number(id)]);
        }
        if asked.header("authorization") != Some("Bearer secret-token") {
            return Answer::new(401, &[], r#"{"message":"Bad credentials"}"#);
        }
        if let Some(id) = asked.path().strip_prefix("/upload/") {
            let (_, name) = asked.target.split_once("?name=").unwrap();
            self.add_file(id, host, name, asked.body.clone());
            return Answer::new(201, &[], "{}");
        }
        let path = asked.path().strip_prefix(&prefix).unwrap();
        match (&*asked.method, path) {
            ("GET", "") => {
                let page = asked.target.rsplit_once("page=").unwrap().1;
                let page: usize = page.parse().unwrap();
                let some = self.releases.iter().skip(100 * (page - 1)).take(100);
                Answer::ok(json!(some.collect::<Vec<_>>()).to_string())
            }
            ("POST", "") => {
                let mut release: Value = serde_json::from_str(&asked.body).unwrap();
                let id = self.id();
                release["id"] = json!(id);
                release["assets"] = json!([]);
                release["published_at"] = Value::Null;
                release["html_url"] = json!(format!("https://github.com/{REPOSITORY}/{id}"));
                release["upload_url"] = json!(format!("http://{host}/upload/{id}{{?name,label}}"));
                self.releases.insert(0, release.clone());
                Answer::new(201, &[], release.to_string())
            }
            ("GET", asset) => {
                let id = asset.strip_prefix("/assets/").unwrap();
                let port = host.rsplit_once(':').unwrap().1;
                Answer::redirect(&format!("http://localhost:{port}/files/{id}"))
            }
            ("DELETE", asset) => {
                let id = asset.strip_prefix("/assets/").unwrap();
                self.files.remove(&number(id)).unwrap();
                for release in &mut self.releases {
                    let assets = release["assets"].as_array_mut().unwrap();
                    assets.retain(|asset| asset["id"] != number(id));
                }
                Answer::new(204, &[], "")
            }
            ("PATCH", id) => {
                let id = id.strip_prefix('/').unwrap();
                let Value::Object(change) = serde_json::from_str(&asked.body).unwrap() else {
                    panic!("{}", asked.body);
                };
                let release = self.release(id).unwrap();
                for (name, value) in change {
                    release[name] = value;
                }
                release["published_at"] = json!("2026-12-01T08:00:00Z");
                Answer::ok(release.to_string())
            }
            (method, path) => panic!("{method} {path}"),
        }
    }
}

pub struct GitHub {
    pub state: Arc<Mutex<State>>,
    pub server: Server,
    // The server ends with it
    _runtime: Runtime,
}

impl GitHub {
    pub fn start() -> GitHub {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let server = Server::start(move |asked| shared.lock().unwrap().answer(asked));
        GitHub {
            server: runtime.block_on(server),
            state,
            _runtime: runtime,
        }
    }

    pub fn api(&self) -> String {
        self.server.url("")
    }

    /// The names of the files of the newest release.
    pub fn names(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let assets = state.releases[0]["assets"].as_array().unwrap();
        let name = |asset: &Value| asset["name"].as_str().unwrap().to_owned();
        assets.iter().map(name).collect()
    }

    /// Adds a file to the newest release.
    pub fn add_file(&self, name: &str, content: &str) {
        let mut state = self.state.lock().unwrap();
        let id = state.releases[0]["id"].to_string();
        let host = self.server.at.to_string();
        state.add_file(&id, &host, name, content.to_owned());
    }
}
