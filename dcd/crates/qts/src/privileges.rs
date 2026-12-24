use std::fmt;
use std::io::ErrorKind;

use dcd_compat::json_fields;
use serde::Serialize;

use crate::programs::{Output, RunError};
use crate::{Qts, Stamp};

/// The name Download Center is registered under (Control Panel > Privilege >
/// Users > Edit Application Privilege). It has to be the section of qpkg.conf,
/// so that the dialog shows the package's display name.
pub const APP: &str = "DownloadCenter";

/// The official package, whose users are let in at first.
const OFFICIAL: &str = "DownloadStation";

const APPRIV: &str = "/sbin/appriv";

/// Whose name an entry of a privilege list is, as QTS numbers it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct Kind(pub i64);

impl Kind {
    pub const LOCAL_USER: Kind = Kind(1);
    pub const LOCAL_GROUP: Kind = Kind(2);
    pub const DOMAIN_USER: Kind = Kind(4);
    pub const DOMAIN_GROUP: Kind = Kind(8);
    pub const ALL: [Kind; 4] = [
        Kind::LOCAL_USER,
        Kind::LOCAL_GROUP,
        Kind::DOMAIN_USER,
        Kind::DOMAIN_GROUP,
    ];

    fn group(self) -> bool {
        self == Kind::LOCAL_GROUP || self == Kind::DOMAIN_GROUP
    }
}

/// An account or a group that may use an application.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct Grant {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Kind,
}

impl dcd_compat::json::Decode for Kind {
    fn decode(&mut self, json: &mut dcd_compat::json::Reader<'_>) {
        self.0.decode(json);
    }
}

json_fields!(Grant { name, kind => "type" });

/// Why QTS did not do or say something about application privileges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrivilegeError {
    /// Its program did not run to its end.
    Run(RunError),
    /// The program refused: the option, how it ended, and what it said.
    Refused(String, Option<i32>, String),
}

impl fmt::Display for PrivilegeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrivilegeError::Run(error) => error.fmt(f),
            PrivilegeError::Refused(option, status, said) => {
                write!(f, "appriv {option}: exit {}", status.unwrap_or(-1))?;
                match said.trim() {
                    "" => Ok(()),
                    said => write!(f, ": {said}"),
                }
            }
        }
    }
}

impl std::error::Error for PrivilegeError {}

/// The entries that are granted, of lines "name:id:type:privilege" after a
/// line "count = n/m" and a heading. A name may hold colons itself.
fn granted(list: &str, asked: Kind) -> Vec<Grant> {
    let entry = |line: &str| {
        let mut parts = line.rsplitn(4, ':');
        let (privilege, kind) = (parts.next()?, parts.next()?.parse().ok()?);
        let (_, name) = (parts.next()?, parts.next()?);
        (privilege == "1").then(|| Grant {
            name: name.to_owned(),
            kind: if kind == 0 { asked } else { Kind(kind) },
        })
    };
    list.lines().map(str::trim).filter_map(entry).collect()
}

impl Qts {
    /// Whether this version of QTS has application privileges.
    pub fn has_privileges(&self) -> bool {
        self.path(APPRIV).exists()
    }

    /// Changes whenever QTS's list of privileges may have changed. `None` when
    /// that cannot be told.
    pub fn privileges_stamp(&self) -> Option<Vec<Option<Stamp>>> {
        let stamp = |end| Stamp::of(&self.path(&format!("/etc/config/nas_priv2.db{end}")));
        let list = stamp("")?;
        Some(vec![Some(list), stamp("-wal"), stamp("-journal")])
    }

    /// Whether Download Center is registered. QTS lets everybody use an
    /// application that is not, so [`Qts::may_use`] means nothing without it.
    pub async fn registered(&self) -> Result<bool, RunError> {
        self.is_registered(APP).await
    }

    async fn is_registered(&self, app: &str) -> Result<bool, RunError> {
        yes(self.ask_program(APPRIV, &["--get_app", app]).await)
    }

    /// Whether QTS lets an account use Download Center.
    pub async fn may_use(&self, user: &str) -> Result<bool, RunError> {
        if user.is_empty() {
            return Ok(false);
        }
        yes(self
            .ask_program(APPRIV, &["-C", "-n", user, "--app_name", APP])
            .await)
    }

    /// Registers Download Center so that nobody but those granted in QTS may
    /// use it, whether their account is of this NAS or of a domain.
    pub async fn register(&self) -> Result<(), PrivilegeError> {
        self.change(&["--register_app", APP, "--local", "1", "--domain", "1"])
            .await
    }

    /// Lets an account or a group use Download Center.
    pub async fn grant(&self, to: &Grant) -> Result<(), PrivilegeError> {
        let mut args = vec!["-A", "-n", &to.name, "--app_name", APP];
        if to.kind.group() {
            args.extend(["--is_group", "1"]);
        }
        self.change(&args).await
    }

    /// The accounts or groups that were granted the use of Download Center.
    pub async fn grants(&self, kind: Kind) -> Result<Vec<Grant>, PrivilegeError> {
        self.entries(APP, "0", kind).await
    }

    /// The accounts or groups that QTS lets use the official package, whatever
    /// its policy. None when that is not registered: QTS would list everybody.
    pub async fn official_grants(&self, kind: Kind) -> Result<Vec<Grant>, RunError> {
        if !self.is_registered(OFFICIAL).await? {
            return Ok(Vec::new());
        }
        match self.entries(OFFICIAL, "2", kind).await {
            Ok(grants) => Ok(grants),
            // It would say the same the next time
            Err(PrivilegeError::Refused(..)) => Ok(Vec::new()),
            Err(PrivilegeError::Run(why)) => Err(why),
        }
    }

    /// Whether the account or group still exists. Names of a domain cannot be
    /// looked up here and count as existing.
    pub fn exists(&self, grant: &Grant) -> bool {
        match grant.kind {
            Kind::LOCAL_USER => self.accounts().find(&grant.name).is_some(),
            Kind::LOCAL_GROUP => self.accounts().has_group(&grant.name),
            _ => true,
        }
    }

    async fn entries(
        &self,
        app: &str,
        mode: &str,
        kind: Kind,
    ) -> Result<Vec<Grant>, PrivilegeError> {
        let number = kind.0.to_string();
        let args = [
            "-l",
            "--app_name",
            app,
            "--list_mode",
            mode,
            "--list_type",
            &number,
        ];
        let said = self.ask_program(APPRIV, &args).await;
        let said = said.map_err(PrivilegeError::Run)?;
        if said.status.is_none() {
            return Err(PrivilegeError::Run(RunError::Killed));
        }
        if !said.success() {
            // What it prints then may be a list, and long
            return Err(PrivilegeError::Refused(
                "-l".into(),
                said.status,
                String::new(),
            ));
        }
        Ok(granted(&said.text(), kind))
    }

    async fn change(&self, args: &[&str]) -> Result<(), PrivilegeError> {
        let said = self.tell_program(APPRIV, args).await;
        let said = said.map_err(PrivilegeError::Run)?;
        if said.success() {
            return Ok(());
        }
        let option = args.first().copied().unwrap_or_default();
        Err(PrivilegeError::Refused(
            option.into(),
            said.status,
            said.text(),
        ))
    }
}

/// `appriv` ends with 0 for yes. A firmware without it says no to everything.
/// When it could not be started or did not finish, which happens on a NAS that
/// is short of memory, there is no answer: a no would have Download Center
/// registered again, and that forgets what the administrators chose.
fn yes(said: Result<Output, RunError>) -> Result<bool, RunError> {
    match said {
        Ok(said) if said.status.is_none() => Err(RunError::Killed),
        Ok(said) => Ok(said.success()),
        Err(RunError::Start(ErrorKind::NotFound, _)) => Ok(false),
        Err(why) => Err(why),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn lists_are_read_as_by_1_5_1() {
        for case in crate::vectors::cases("qts-privileges") {
            let list = case.input["output"].as_str().unwrap();
            let asked = Kind(case.input["type"].as_i64().unwrap());
            let read = granted(list, asked);
            let want = case.output.unwrap();
            let read = if read.is_empty() {
                Value::Null
            } else {
                json!(read)
            };
            assert_eq!(read, want, "{}", case.name);
        }
    }

    #[test]
    fn grants_are_written_as_by_1_5_1() {
        let grants = vec![
            Grant {
                name: r"DOMAIN\joe".into(),
                kind: Kind::DOMAIN_USER,
            },
            Grant {
                name: "a&b".into(),
                kind: Kind::LOCAL_GROUP,
            },
        ];
        let text = dcd_compat::json::string(&grants).unwrap();
        assert_eq!(
            text,
            r#"[{"name":"DOMAIN\\joe","type":4},{"name":"a\u0026b","type":2}]"#
        );
        let mut read: Vec<Grant> = Vec::new();
        dcd_compat::json::decode(text.as_bytes(), &mut read).unwrap();
        assert_eq!(read, grants);
    }
}
