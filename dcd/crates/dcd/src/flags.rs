//! The flags of `dcd serve`, written as the service script of every version
//! writes them: `-root <dir> -port <n>`, with one dash or two, and the value
//! behind a space or a `=`.

use std::ffi::OsString;
use std::fmt;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Serve {
    /// The folder the package is installed in.
    pub root: PathBuf,
    /// 0: the one in `data/http_port`.
    pub port: u16,
    /// For development only: whom requests from this machine act as.
    pub developer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlagError {
    /// It was asked what flags there are.
    Help,
    Unknown(String),
    NoValue(String),
    Bad {
        flag: String,
        value: String,
    },
}

impl FlagError {
    pub fn exit_code(&self) -> u8 {
        if *self == FlagError::Help { 0 } else { 2 }
    }
}

impl fmt::Display for FlagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlagError::Help => Ok(()),
            FlagError::Unknown(flag) => {
                write!(f, "flag provided but not defined: -{flag}")
            }
            FlagError::NoValue(flag) => write!(f, "flag needs an argument: -{flag}"),
            FlagError::Bad { flag, value } => {
                write!(f, "invalid value \"{value}\" for flag -{flag}: parse error")
            }
        }
    }
}

impl Serve {
    pub const HELP: &str = "Usage of serve:
  -dev-user string
    \tdevelopment only: direct loopback requests act as this user
  -port int
    \tHTTP port on 127.0.0.1
  -root string
    \tQPKG install path
";

    /// What comes behind the first argument that is no flag is not looked at.
    pub fn parse(args: &[OsString]) -> Result<Serve, FlagError> {
        let mut serve = Serve::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let arg = arg.as_bytes();
            let Some(flag) = arg.strip_prefix(b"-").filter(|flag| !flag.is_empty()) else {
                break;
            };
            let flag = flag.strip_prefix(b"-").unwrap_or(flag);
            if flag.is_empty() {
                break;
            }
            let equals = flag.iter().position(|c| *c == b'=');
            let (name, value) = match equals {
                Some(at) => (&flag[..at], Some(flag[at + 1..].to_vec())),
                None => (flag, None),
            };
            let name = String::from_utf8_lossy(name).into_owned();
            match name.as_str() {
                "root" | "port" | "dev-user" => {}
                "h" | "help" => return Err(FlagError::Help),
                _ => return Err(FlagError::Unknown(name)),
            }
            let value = value.or_else(|| args.next().map(|value| value.as_bytes().to_vec()));
            let value = value.ok_or_else(|| FlagError::NoValue(name.clone()))?;
            let text = String::from_utf8_lossy(&value).into_owned();
            match name.as_str() {
                "root" => serve.root = OsString::from_vec(value).into(),
                "port" => match text.parse() {
                    Ok(port) => serve.port = port,
                    Err(_) => {
                        return Err(FlagError::Bad {
                            flag: name,
                            value: text,
                        });
                    }
                },
                _ => serve.developer = Some(text).filter(|name| !name.is_empty()),
            }
        }
        Ok(serve)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Serve, FlagError> {
        let args: Vec<OsString> = line.split(' ').map(OsString::from).collect();
        Serve::parse(&args)
    }

    #[test]
    fn flags_as_scripts_write_them() {
        let serve = Serve {
            root: "/x y".into(),
            port: 18780,
            developer: None,
        };
        let args = ["-root", "/x y", "-port", "18780"].map(OsString::from);
        assert_eq!(Serve::parse(&args), Ok(serve));
        let serve = Serve {
            root: "/x".into(),
            port: 18799,
            developer: Some("admin".into()),
        };
        for line in [
            "-root /x -port 18799 -dev-user admin",
            "--root=/x --port=18799 --dev-user=admin",
            "-dev-user admin -port=18799 -root /x more -port 1",
            "-port 1 -port 18799 -root /x -dev-user admin -- -root /y",
        ] {
            assert_eq!(parse(line).as_ref(), Ok(&serve), "{line}");
        }
        assert_eq!(parse("-root /x -dev-user=").unwrap().developer, None);
    }

    #[test]
    fn wrong_flags() {
        for (line, message) in [
            ("-rot /x", "flag provided but not defined: -rot"),
            ("-root", "flag needs an argument: -root"),
            (
                "-root /x -port x",
                "invalid value \"x\" for flag -port: parse error",
            ),
            (
                "-port 70000",
                "invalid value \"70000\" for flag -port: parse error",
            ),
        ] {
            let error = parse(line).unwrap_err();
            assert_eq!((error.to_string(), error.exit_code()), (message.into(), 2));
        }
        assert_eq!(parse("-help").unwrap_err().exit_code(), 0);
    }
}
