//! Codes of failed downloads ([`Status::error_code`](crate::Status)). The
//! numbers are the exit codes of aria2, the engine of the first version:
//! stored tasks, the automatic retries and the renewal of file-hosting links
//! go by them.

pub const UNKNOWN: &str = "1";
pub const TIMEOUT: &str = "2";
pub const NOT_FOUND: &str = "3";
pub const NETWORK: &str = "6";
pub const NO_RESUME: &str = "8";
pub const DISK_FULL: &str = "9";
pub const CREATE_FILE: &str = "16";
pub const FILE_IO: &str = "17";
pub const CREATE_FOLDER: &str = "18";
pub const RESOLVE: &str = "19";
pub const FTP_COMMAND: &str = "21";
pub const BAD_RESPONSE: &str = "22";
pub const REDIRECTS: &str = "23";
pub const LOGIN: &str = "24";
pub const SERVER_BUSY: &str = "29";
/// The component that downloads URLs is missing.
pub const NO_TRANSPORT: &str = "dcdl";
/// The host key of an SSH server is not the one seen before.
pub const HOST_KEY: &str = "hostkey";
