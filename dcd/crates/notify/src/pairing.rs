//! Links an account at a chat service to one of this NAS: whoever sends the
//! code that Download Center shows its user is that user.

use dcd_auth::{Principal, Scope, random_digits};
use dcd_compat::json::{decode, string};
use dcd_store::{Batch, Db, Error, LinkRow, PairCodeRow};
use serde::Serialize;

use crate::channel::Channel;
use crate::channels::Refused;
use crate::{Notifications, Trouble, lock};

/// How long a code counts, in seconds.
const LIFETIME: i64 = 10 * 60;
/// With so many wrong codes within that time all codes of a channel are void.
/// Otherwise six digits could be guessed.
const GUESSES: u32 = 5;

/// What a chat may do when nothing else is chosen: everything with tasks but
/// deleting files.
const USUAL_SCOPES: [Scope; 6] = [
    Scope::TasksRead,
    Scope::TasksAdd,
    Scope::TasksControl,
    Scope::TasksRemove,
    Scope::StatsRead,
    Scope::EventsRead,
];

/// A code for one account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Pair {
    pub code: String,
    pub expires_at: i64,
    /// What to send to the chat.
    pub command: String,
}

/// An account at a chat service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Link {
    pub chat_user: String,
    pub qts_user: String,
    /// `None` when they cannot be read.
    pub scopes: Option<Vec<String>>,
    pub created_at: i64,
}

/// The same with the channel it is linked to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChatLink {
    #[serde(flatten)]
    pub link: Link,
    pub channel_id: String,
    pub channel_name: String,
    pub service: String,
    pub owner: String,
}

/// The wrong codes that were sent to a channel.
pub(crate) struct Guesses {
    since: i64,
    count: u32,
}

impl Notifications {
    /// Makes a code for the caller, with those of the scopes that they have.
    pub(crate) async fn new_pair(
        &self,
        channel: &Channel,
        by: &Principal,
        scopes: &[String],
    ) -> Result<Pair, Refused> {
        if !channel.operate {
            return Err(Refused::Invalid(
                "“Control downloads in the channel” is not turned on for this channel".into(),
            ));
        }
        let scopes = match scopes {
            [] => USUAL_SCOPES.to_vec(),
            scopes => scopes
                .iter()
                .filter_map(|scope| Scope::parse(scope))
                .collect(),
        };
        let granted = scopes.into_iter().filter(|scope| by.can(*scope));
        let granted: Vec<&str> = granted.map(Scope::name).collect();
        if granted.is_empty() {
            return Err(Refused::Invalid("No permissions to grant".into()));
        }
        let scopes = string(&granted).map_err(Trouble::from)?;
        let expires_at = self.now() + LIFETIME;
        // Another channel can have the same code
        for _ in 0..5 {
            let code = random_digits(6).map_err(Trouble::from)?;
            let mut batch = Batch::new();
            batch.delete_pair_codes_before(self.now());
            batch.add_pair_code(PairCodeRow {
                code: code.clone(),
                channel_id: channel.id.clone(),
                qts_user: by.user().to_owned(),
                scopes: scopes.clone(),
                expires_at,
            });
            match self.0.store.write(batch).await {
                Ok(_) => {
                    return Ok(Pair {
                        command: format!("/link {code}"),
                        code,
                        expires_at,
                    });
                }
                Err(Error::Exists) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Refused::Invalid("Cannot generate pairing code".into()))
    }

    /// Links whoever sent a code. The answer is the account on this NAS, `None`
    /// when the code is wrong or too old.
    pub(crate) async fn link(
        &self,
        channel_id: &str,
        chat_user: &str,
        code: &str,
    ) -> Result<Option<String>, Error> {
        let now = self.now();
        // A code is good for one
        let _changes = self.0.changes.lock().await;
        let read = {
            let (id, code) = (channel_id.to_owned(), code.to_owned());
            move |db: &Db<'_>| db.pair_code(&id, &code)
        };
        let pair = self.0.store.read(read).await?;
        let mut batch = Batch::new();
        let Some(pair) = pair.filter(|pair| pair.expires_at >= now) else {
            if self.is_guessing(channel_id, now) {
                batch.delete_pair_codes_of(channel_id);
                self.0.store.write(batch).await?;
            }
            return Ok(None);
        };
        batch.delete_pair_code(pair.code);
        batch.put_link(LinkRow {
            channel_id: channel_id.to_owned(),
            chat_user: chat_user.to_owned(),
            qts_user: pair.qts_user.clone(),
            scopes: pair.scopes,
            created_at: now,
        });
        self.0.store.write(batch).await?;
        Ok(Some(pair.qts_user))
    }

    /// Notes a wrong code. The answer is whether there were too many.
    fn is_guessing(&self, channel_id: &str, now: i64) -> bool {
        let mut guesses = lock(&self.0.guesses);
        guesses.retain(|_, guesses| now - guesses.since <= LIFETIME);
        let new = Guesses {
            since: now,
            count: 0,
        };
        let guesses = guesses.entry(channel_id.to_owned()).or_insert(new);
        guesses.count += 1;
        guesses.count >= GUESSES
    }

    /// The account a chat account is linked to, with what that may do now.
    pub(crate) async fn linked(&self, channel_id: &str, chat_user: &str) -> Option<Principal> {
        let (id, user) = (channel_id.to_owned(), chat_user.to_owned());
        let link = self.0.store.read(move |db| db.link(&id, &user)).await;
        let link = link.ok().flatten()?;
        let scopes = read_scopes(&link.scopes).unwrap_or_default();
        let scopes = scopes.iter().filter_map(|scope| Scope::parse(scope));
        self.0.auth.for_chat(&link.qts_user, scopes).await.ok()
    }
}

impl From<LinkRow> for Link {
    fn from(row: LinkRow) -> Link {
        Link {
            chat_user: row.chat_user,
            qts_user: row.qts_user,
            scopes: read_scopes(&row.scopes),
            created_at: row.created_at,
        }
    }
}

fn read_scopes(json: &str) -> Option<Vec<String>> {
    let mut scopes = None;
    decode(json.as_bytes(), &mut scopes).ok()?;
    scopes
}

/// The accounts of all channels, with those that were linked first at the front
/// of each.
pub(crate) fn all_links(db: &Db<'_>) -> Result<Vec<ChatLink>, Error> {
    let mut links = Vec::new();
    for channel in db.channels()? {
        for row in db.links(&channel.id)? {
            links.push(ChatLink {
                link: row.into(),
                channel_id: channel.id.clone(),
                channel_name: channel.name.clone(),
                service: channel.service.clone(),
                owner: channel.owner.clone(),
            });
        }
    }
    Ok(links)
}
