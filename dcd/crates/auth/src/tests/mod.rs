#[path = "../../../qts/tests/nas/mod.rs"]
mod nas;

mod audit;
mod old;
mod privileges;
mod requests;
mod sessions;
mod tokens;
mod users;

use std::collections::BTreeMap;
use std::time::Duration;

use dcd_compat::json::{self, Any};
use dcd_qts::Qts;
use dcd_store::{Faults, Store, TokenRow};
use nas::{Nas, Server, Who};

use crate::{Address, Auth, Kind, Principal, ProxySecret, Refusal, Token};

/// A NAS where Download Center is registered and alice may use it, joe may
/// not, and carol is an administrator.
struct World {
    auth: Auth,
    store: Store,
    faults: Faults,
    server: Server,
    nas: Nas,
}

const SECRET: &str = "0123456789abcdef0123456789abcdef";

impl World {
    async fn new() -> World {
        World::with(None, |_| {}).await
    }

    async fn with(developer: Option<&str>, prepare: impl FnOnce(&Nas)) -> World {
        let nas = Nas::default();
        let server = Server::start(nas::sign_in).await;
        nas.listens(server.port, Who::Root);
        nas.register("DownloadCenter");
        nas.allow(&["alice"]);
        nas.write(crate::PROXY_AUTH_FILE, SECRET);
        prepare(&nas);
        let faults = Faults::default();
        let store = Store::open_with(&nas.path("dc.db"), faults.clone()).unwrap();
        let qts = Qts::new(nas.place(server.port));
        let secret = ProxySecret::load(&nas.root).unwrap();
        World {
            auth: Auth::new(store.clone(), qts, secret, developer.map(str::to_owned)),
            store,
            faults,
            server,
            nas,
        }
    }

    fn pass(&self, seconds: u64) {
        self.nas.clock.advance(Duration::from_secs(seconds));
    }

    async fn session(&self, id: &str, address: &str) -> Result<Principal, Refusal> {
        self.auth
            .from_session(id, &at(address), "test", Kind::Person)
            .await
    }

    async fn token(&self, value: &str, address: &str) -> Result<Principal, Refusal> {
        self.auth.from_token(value, &at(address)).await
    }

    /// Makes a token as somebody at the page.
    async fn make(&self, by: &Principal, wanted: impl FnOnce(&mut Token)) -> (Token, String) {
        let made = self.auth.create_token(by.session().unwrap(), |token| {
            token.name = "test".into();
            token.scopes = vec!["tasks:read".into()];
            wanted(token);
        });
        made.await.unwrap()
    }

    /// A token's row as it is in the file.
    async fn row(&self, id: &str) -> TokenRow {
        let id = id.to_owned();
        self.store
            .read(move |db| db.token(&id))
            .await
            .unwrap()
            .unwrap()
    }

    async fn meta(&self, key: &'static str) -> String {
        let value = self.store.read(move |db| db.meta(key)).await.unwrap();
        value.unwrap_or_default()
    }
}

fn at(address: &str) -> Address {
    Address::parse(address.as_bytes()).unwrap()
}

fn person(name: &str) -> Principal {
    Principal::pretend(name, name == "carol" || name == "admin", Kind::Person)
}

fn prefs(text: &str) -> BTreeMap<String, Any> {
    let mut prefs = BTreeMap::new();
    json::decode(text.as_bytes(), &mut prefs).unwrap();
    prefs
}
