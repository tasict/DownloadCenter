//! How PHP is started, and our own PHP that a plugin is loaded by.

use crate::layout::EXTENSIONS;
use crate::package::Format;

/// Where the merged authorities are in the sandbox.
pub(crate) const CACERT: &str = "/host/cacert.pem";

/// The entrance of the relay.
pub(crate) const PROXY: &str = "http://127.0.0.1:3128";

/// The files in `/host`. They implement what plugins for other download
/// managers expect.
pub(crate) const FILES: [(&str, &str); 4] = [
    ("common.php", include_str!("shim/common.php")),
    ("dlm.php", include_str!("shim/dlm.php")),
    ("addon.php", include_str!("shim/addon.php")),
    ("probe.php", include_str!("shim/probe.php")),
];

/// What PHP is started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    Plugin(Format),
    /// Looking at the sandbox from inside.
    Check,
}

impl Purpose {
    fn file(self) -> &'static str {
        match self {
            Purpose::Plugin(Format::Dlm) => "/host/dlm.php",
            Purpose::Plugin(Format::Addon) => "/host/addon.php",
            Purpose::Check => "/host/probe.php",
        }
    }
}

/// Functions a plugin cannot call: starting programs, opening sockets by
/// itself, signals, identity, mail, links, loading code, and changing the
/// environment or the time limit. The sandbox holds without this; it makes
/// plugins fail with a clear message. `ini_set` comes back in `common.php`.
const DISABLED: [&str; 45] = [
    "exec",
    "shell_exec",
    "system",
    "passthru",
    "proc_open",
    "popen",
    "proc_close",
    "proc_get_status",
    "proc_nice",
    "proc_terminate",
    "pcntl_exec",
    "pcntl_fork",
    "dl",
    "mail",
    "mb_send_mail",
    "putenv",
    "set_time_limit",
    "ini_set",
    "fsockopen",
    "pfsockopen",
    "stream_socket_client",
    "stream_socket_server",
    "stream_socket_pair",
    "stream_socket_accept",
    "stream_socket_recvfrom",
    "stream_socket_sendto",
    "posix_kill",
    "posix_setuid",
    "posix_setgid",
    "posix_seteuid",
    "posix_setegid",
    "posix_setsid",
    "posix_setpgid",
    "posix_setrlimit",
    MAKES_FIFO,
    "posix_mknod",
    "posix_initgroups",
    "link",
    "symlink",
    "chown",
    "chgrp",
    "lchown",
    "lchgrp",
    "openlog",
    "syslog",
];

/// The one the self-check may call, to see the kernel refuse it.
const MAKES_FIFO: &str = "posix_mkfifo";

/// `seconds` is the time of the whole run. No php.ini is read.
pub(crate) fn arguments(
    purpose: Purpose,
    extensions: &[&str],
    authorities: bool,
    seconds: u64,
) -> Vec<String> {
    let disabled = DISABLED
        .into_iter()
        .filter(|name| purpose != Purpose::Check || *name != MAKES_FIFO);
    let disabled: Vec<_> = disabled.collect();
    let mut settings = vec![format!("extension_dir={EXTENSIONS}")];
    settings.extend(extensions.iter().map(|name| format!("extension={name}")));
    if authorities {
        // For the handles a plugin makes itself
        settings.push(format!("curl.cainfo={CACERT}"));
        settings.push(format!("openssl.cafile={CACERT}"));
    }
    settings.push(format!("disable_functions={}", disabled.join(",")));
    // Its own limit comes first and can say what went wrong
    settings.push(format!(
        "max_execution_time={}",
        seconds.saturating_sub(5).max(5)
    ));
    settings.extend(SETTINGS.map(str::to_owned));

    let settings = settings.into_iter().flat_map(|s| ["-d".to_owned(), s]);
    let file = ["-f".to_owned(), purpose.file().to_owned()];
    ["-n".to_owned()]
        .into_iter()
        .chain(settings)
        .chain(file)
        .collect()
}

const SETTINGS: [&str; 22] = [
    "open_basedir=/plugin:/host:/tmp",
    "memory_limit=128M",
    "display_errors=0",
    "display_startup_errors=0",
    "log_errors=1",
    "html_errors=0",
    "error_reporting=32767",
    "allow_url_fopen=0",
    "allow_url_include=0",
    "enable_dl=0",
    "file_uploads=0",
    "auto_prepend_file=",
    "auto_append_file=",
    "include_path=.:/host",
    "date.timezone=UTC",
    "default_socket_timeout=20",
    "sys_temp_dir=/tmp",
    "upload_tmp_dir=/tmp",
    "session.save_path=/tmp",
    "zend.assertions=-1",
    "expose_php=0",
    "variables_order=GPCS",
];

/// The whole environment.
pub(crate) const ENVIRONMENT: [(&str, &str); 6] = [
    ("http_proxy", PROXY),
    ("https_proxy", PROXY),
    ("HOME", "/tmp"),
    ("TMPDIR", "/tmp"),
    ("PATH", "/nonexistent"),
    ("LD_LIBRARY_PATH", crate::layout::LIBRARIES),
];
