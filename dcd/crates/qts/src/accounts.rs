use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use dcd_compat::text::lossy;

use crate::Qts;
use crate::place::kept;

const ADMINISTRATORS: &str = "administrators";

/// An account of this NAS that can sign in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    /// An administrator of QTS.
    pub admin: bool,
}

/// The accounts and groups of this NAS, as its files had them a moment ago.
#[derive(Debug, Default)]
pub struct Accounts {
    list: Vec<Account>,
    groups: HashMap<String, HashSet<String>>,
}

impl Accounts {
    fn read(passwd: &Path, group: &Path) -> Accounts {
        let read = |path| std::fs::read(path).unwrap_or_default();
        Accounts::parse(&lossy(&read(passwd)), &lossy(&read(group)))
    }

    fn parse(passwd: &str, group: &str) -> Accounts {
        let mut groups: HashMap<String, HashSet<String>> = HashMap::new();
        for line in group.lines() {
            let Some((name, rest)) = line.split_once(':') else {
                continue;
            };
            let members = rest.split(':').nth(2).unwrap_or_default().split(',');
            let members = members.map(str::trim).filter(|member| !member.is_empty());
            groups
                .entry(name.to_owned())
                .or_default()
                .extend(members.map(str::to_owned));
        }
        let mut accounts = Accounts {
            list: Vec::new(),
            groups,
        };
        for line in passwd.lines() {
            let parts: Vec<&str> = line.split(':').collect();
            let [name, _, uid, gid, ..] = parts[..] else {
                continue;
            };
            let number = |text: &str| text.parse::<u32>().unwrap_or(0);
            let (uid, gid) = (number(uid), number(gid));
            // Below 500 are the system's own
            if name == "guest" || (uid < 500 && name != "admin") || uid >= 65534 {
                continue;
            }
            accounts.list.push(Account {
                name: name.to_owned(),
                uid,
                gid,
                admin: uid == 0 || accounts.member(ADMINISTRATORS, name),
            });
        }
        accounts.list.sort_by(|a, b| a.name.cmp(&b.name));
        accounts
    }

    /// The accounts that can sign in, by name.
    pub fn list(&self) -> &[Account] {
        &self.list
    }

    pub fn find(&self, name: &str) -> Option<&Account> {
        self.list.iter().find(|account| account.name == name)
    }

    pub fn has_group(&self, name: &str) -> bool {
        self.groups.contains_key(name)
    }

    /// Whether an account, a domain's too, is an administrator of QTS.
    pub fn is_admin(&self, name: &str) -> bool {
        name == "admin" || self.member(ADMINISTRATORS, name)
    }

    fn member(&self, group: &str, name: &str) -> bool {
        self.groups
            .get(group)
            .is_some_and(|members| members.contains(name))
    }
}

impl Qts {
    /// The accounts and groups. Read again when a file changed.
    pub fn accounts(&self) -> Arc<Accounts> {
        let (passwd, group) = (self.path("/etc/passwd"), self.path("/etc/group"));
        kept(
            &self.0.accounts,
            &[&passwd, &group],
            &**self.clock(),
            || Accounts::read(&passwd, &group),
        )
    }

    /// Whether an account is an administrator of QTS.
    pub fn is_admin(&self, name: &str) -> bool {
        self.accounts().is_admin(name)
    }
}
