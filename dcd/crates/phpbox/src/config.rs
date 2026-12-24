//! What dcd and the launcher say to each other, over a socket only they have.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{AUTHORITIES, Shown};

/// The argument that makes dcd the launcher.
pub(crate) const ARGUMENT: &std::ffi::CStr = c"__phpbox";

/// The descriptors the launcher is started with. PHP gets all but the last.
pub(crate) const CONTROL: u16 = 4;

/// The user and group ids a plugin can have: they belong to no account of a
/// NAS.
pub(crate) const USERS: std::ops::RangeInclusive<u32> = 59990..=59999;

/// Everything the launcher has to know.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Config {
    /// An empty folder, on which the sandbox's root is mounted.
    pub root: PathBuf,
    pub shown: Vec<Shown>,
    /// The folder with the plugin's files, `None` for the self-check.
    pub plugin: Option<PathBuf>,
    /// The file with the merged authorities.
    pub authorities: Option<PathBuf>,
    pub arguments: Vec<String>,
    pub user: u32,
    /// The address space of PHP, in bytes.
    pub memory: u64,
    /// The time of its processor it may use.
    pub seconds: u64,
}

/// How far the launcher got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Start,
    /// Finding out that nothing it does reaches the NAS.
    Namespaces,
    Root,
    /// Copying the files of the plugin.
    Plugin,
    Network,
    Limits,
    User,
    Filter,
    Php,
}

const STEPS: [Step; 9] = [
    Step::Start,
    Step::Namespaces,
    Step::Root,
    Step::Plugin,
    Step::Network,
    Step::Limits,
    Step::User,
    Step::Filter,
    Step::Php,
];

/// Why there is no sandbox.
#[derive(Debug)]
pub(crate) struct Failed {
    pub step: Step,
    pub error: io::Error,
}

/// The first byte of what the launcher sends: the door comes with a descriptor,
/// a failure with a step and the number of an error.
pub(crate) const DOOR: u8 = b'D';
const FAILURE: u8 = b'F';

impl Config {
    /// Whether PHP can see the authorities of the system.
    pub fn shows_authorities(&self) -> bool {
        self.shown.iter().any(|s| s.at == Path::new(AUTHORITIES))
    }
}

impl Failed {
    pub fn message(&self) -> [u8; 6] {
        let step = STEPS.iter().position(|step| *step == self.step);
        let step = step.and_then(|at| u8::try_from(at).ok()).unwrap_or(0);
        let [a, b, c, d] = self.error.raw_os_error().unwrap_or(0).to_le_bytes();
        [FAILURE, step, a, b, c, d]
    }

    /// Reads everything the launcher has sent.
    pub fn read(messages: &[u8]) -> Option<Failed> {
        let messages = messages.strip_prefix(&[DOOR]).unwrap_or(messages);
        let &[FAILURE, step, a, b, c, d] = messages else {
            return None;
        };
        Some(Failed {
            step: *STEPS.get(usize::from(step))?,
            error: io::Error::from_raw_os_error(i32::from_le_bytes([a, b, c, d])),
        })
    }
}

/// Says where something went wrong.
pub(crate) trait At<T> {
    fn at(self, step: Step) -> Result<T, Failed>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, step: Step) -> Result<T, Failed> {
        self.map_err(|error| Failed { step, error })
    }
}
