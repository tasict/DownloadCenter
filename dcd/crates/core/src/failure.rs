//! What a failed download says to the user, and whether it is tried again.

use dcd_engine::code;

/// The code and the text of a task the engine gave up. The texts are the keys
/// of their translations.
pub fn describe(engine_code: &str, message: &str) -> (String, String) {
    let text = match engine_code {
        code::UNKNOWN => "Download failed (unknown error)",
        code::TIMEOUT => "Connection timed out",
        code::NOT_FOUND => "File not found (404)",
        "4" => "File not found too many times",
        "5" => "Download too slow; aborted",
        code::NETWORK => "Network problem",
        code::NO_RESUME => "The server does not support resuming",
        code::DISK_FULL => "Not enough disk space",
        "10" => "Piece size does not match the control file",
        "11" => "The same file is already being downloaded",
        "12" => "The same torrent is already being downloaded",
        "13" => "A file with the same name exists at the destination",
        "14" => "Cannot rename file",
        "15" => "Cannot open existing file",
        code::CREATE_FILE => "Cannot create file",
        code::FILE_IO => "File read/write failed",
        code::CREATE_FOLDER => "Cannot create folder",
        code::RESOLVE => "Cannot resolve the URL's host name",
        code::FTP_COMMAND => "FTP command failed",
        code::BAD_RESPONSE => "Invalid server response",
        code::REDIRECTS => "Too many redirects",
        code::LOGIN => {
            "Sign-in required, or wrong user name or password. Check this site's account under Settings › Site accounts"
        }
        "25" => "Invalid torrent file format",
        "26" => "Torrent file is corrupted",
        "27" => "Invalid magnet link format",
        "28" => "Invalid parameter",
        code::SERVER_BUSY => "The server is busy (503). Try again later",
        "32" => "File checksum failed",
        code::NO_TRANSPORT => {
            "This NAS cannot download this kind of URL (the download component dc-dl is unavailable)"
        }
        code::HOST_KEY => {
            "The SFTP server's host key differs from the last connection; the download was stopped for safety"
        }
        _ => "Download failed",
    };
    let alone = message.is_empty()
        || text.contains(message)
        || matches!(engine_code, code::NO_TRANSPORT | code::HOST_KEY);
    let text = if alone {
        text.to_owned()
    } else {
        // Long enough for a message with a host name in it: one that was cut
        // is no longer translated
        format!("{text} ({})", truncate(message, 512))
    };
    let code = match engine_code {
        "" => "engine".to_owned(),
        code => format!("dl_{code}"),
    };
    (code, text)
}

/// Whether a failure may pass by itself: a timeout, the network, a server that
/// is busy.
pub fn is_transient(engine_code: &str, message: &str) -> bool {
    match engine_code {
        code::TIMEOUT | "5" | code::NETWORK | code::RESOLVE | code::SERVER_BUSY => true,
        code::UNKNOWN | code::BAD_RESPONSE => [
            "Failed to establish connection",
            "status=429",
            "status=503",
            "status=502",
            "status=504",
            "No URI available",
            "timeout",
        ]
        .iter()
        .any(|sign| message.contains(sign)),
        _ => false,
    }
}

/// Whether the address a file-hosting link led to may have expired.
pub(crate) fn may_have_expired(engine_code: &str) -> bool {
    matches!(
        engine_code,
        code::BAD_RESPONSE | code::LOGIN | code::NOT_FOUND
    )
}

/// The first `length` characters, with an ellipsis when there were more.
pub(crate) fn truncate(text: &str, length: usize) -> String {
    match text.char_indices().nth(length) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}
