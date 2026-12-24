use std::fmt;

/// The flags of all commands. Each takes those it needs and ignores the
/// others, so that one line in a script can give the same ones to several.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flags {
    pub changelog: String,
    pub channel: String,
    pub commit: String,
    pub folder: String,
    pub key: String,
    pub out: String,
    pub previous: String,
    pub public: String,
    pub repository: String,
    pub source: String,
    pub tag: String,
    pub token_file: String,
    pub version: String,
}

impl Default for Flags {
    fn default() -> Flags {
        let none = String::new;
        Flags {
            changelog: "CHANGELOG.md".to_owned(),
            channel: "release".to_owned(),
            commit: none(),
            folder: none(),
            key: none(),
            out: none(),
            previous: none(),
            public: none(),
            repository: none(),
            source: super::trackers::NEW_TRACKON.to_owned(),
            tag: none(),
            token_file: none(),
            version: none(),
        }
    }
}

type Place = fn(&mut Flags) -> &mut String;

/// The name of each flag, what it is for, and where it is kept.
const FLAGS: [(&str, &str, Place); 13] = [
    ("changelog", "CHANGELOG.md", |flags| &mut flags.changelog),
    (
        "channel",
        "what sums makes the list for: release, or test to try the updater",
        |flags| &mut flags.channel,
    ),
    ("commit", "commit to tag", |flags| &mut flags.commit),
    ("dir", "directory with the packages", |flags| {
        &mut flags.folder
    }),
    ("key", "private key file", |flags| &mut flags.key),
    ("out", "output file", |flags| &mut flags.out),
    ("prev", "URL of the trackers.json published now", |flags| {
        &mut flags.previous
    }),
    ("pub", "public key file", |flags| &mut flags.public),
    ("repo", "GitHub repository owner/name", |flags| {
        &mut flags.repository
    }),
    ("source", "list of stable trackers, one per line", |flags| {
        &mut flags.source
    }),
    ("tag", "release tag, e.g. v1.0.0", |flags| &mut flags.tag),
    (
        "token-file",
        "file with a GitHub token (else $GITHUB_TOKEN)",
        |flags| &mut flags.token_file,
    ),
    ("version", "version, e.g. 1.0.0", |flags| &mut flags.version),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlagError {
    /// It was asked what flags there are.
    Help,
    /// It has no name, or more than two dashes.
    Syntax(String),
    Unknown(String),
    NoValue(String),
}

impl fmt::Display for FlagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlagError::Help => Ok(()),
            FlagError::Syntax(flag) => write!(f, "bad flag syntax: {flag}"),
            FlagError::Unknown(flag) => write!(f, "flag provided but not defined: -{flag}"),
            FlagError::NoValue(flag) => write!(f, "flag needs an argument: -{flag}"),
        }
    }
}

impl Flags {
    /// Reads flags with one dash or two, and the value behind a space or a `=`.
    /// What comes behind the first argument that is no flag is not looked at.
    pub fn parse(args: &[&str]) -> Result<Flags, FlagError> {
        let mut flags = Flags::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let Some(flag) = arg.strip_prefix('-').filter(|flag| !flag.is_empty()) else {
                break;
            };
            let flag = match flag.strip_prefix('-') {
                Some("") => break,
                Some(flag) => flag,
                None => flag,
            };
            if flag.is_empty() || flag.starts_with(['-', '=']) {
                return Err(FlagError::Syntax((*arg).to_owned()));
            }
            let (name, value) = match flag.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (flag, None),
            };
            let Some((_, _, place)) = FLAGS.iter().find(|(known, _, _)| *known == name) else {
                return Err(match name {
                    "h" | "help" => FlagError::Help,
                    name => FlagError::Unknown(name.to_owned()),
                });
            };
            let value = value.or_else(|| args.next().copied());
            let value = value.ok_or_else(|| FlagError::NoValue(name.to_owned()))?;
            value.clone_into(place(&mut flags));
        }
        Ok(flags)
    }

    /// What `-h` prints below the name of the command.
    pub fn help() -> String {
        let mut unset = Flags::default();
        let mut text = String::new();
        for (name, about, place) in FLAGS {
            text += &format!("  -{name} string\n    \t{about}");
            let default = place(&mut unset);
            if !default.is_empty() {
                text += &format!(" (default {default:?})");
            }
            text.push('\n');
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings() {
        let args = [
            "-key",
            "k",
            "--dir=d",
            "-version=1=2",
            "--pub",
            "-x",
            "-tag=",
        ];
        let flags = Flags::parse(&args).unwrap();
        let expected = Flags {
            key: "k".to_owned(),
            folder: "d".to_owned(),
            version: "1=2".to_owned(),
            public: "-x".to_owned(),
            ..Flags::default()
        };
        assert_eq!(flags, expected);
        for rest in [["x", "-key", "k"], ["-", "-key", "k"], ["--", "-key", "k"]] {
            assert_eq!(Flags::parse(&rest), Ok(Flags::default()));
        }
        for (args, error) in [
            (&["-h"][..], ""),
            (&["--help", "-x"], ""),
            (&["-x"], "flag provided but not defined: -x"),
            (&["--x=1"], "flag provided but not defined: -x"),
            (&["-key", "k", "-dir"], "flag needs an argument: -dir"),
            (&["---key"], "bad flag syntax: ---key"),
            (&["-=k"], "bad flag syntax: -=k"),
        ] {
            assert_eq!(Flags::parse(args).unwrap_err().to_string(), error);
        }
    }
}
