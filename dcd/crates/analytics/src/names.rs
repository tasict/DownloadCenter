//! Every name that can be in a report. A report is made of these and of
//! numbers, so nothing of anybody can get into it.

/// The groups a report has, by which they are told apart where they are read.
/// Counters of others are left out of it and go with the rest: `v4`, which
/// versions up to 1.4.5 counted.
pub(crate) const GROUPS: [&str; 7] = ["add", "res", "ui", "tok", "api", "chat", "wdg"];

/// The groups others count with [`Analytics::counter`](crate::Analytics::counter).
pub(crate) const OF_OTHERS: [&str; 4] = ["tok", "api", "chat", "wdg"];

/// What the page counts, without `ui_`.
#[rustfmt::skip]
pub(crate) const OF_THE_PAGE: &[&str] = &[
    "session", "layout_desktop", "layout_phone", "layout_embedded", "theme_light", "theme_dark",
    "theme_auto",
    "details", "tab_info", "tab_files", "tab_preview", "tab_peers", "tab_log",
    "sort_queue", "sort_status", "sort_progress", "sort_eta", "sort_elapsed", "sort_added",
    "sort_finished",
    "set_dl", "set_sched", "set_users", "set_acct", "set_token", "set_notify", "set_import",
    "set_about", "diag_logs", "diag_find",
    "add_paste", "add_text", "add_drop", "add_pick", "add_clip", "add_merge", "add_link",
    "bookmarklet_copy", "magnet_handler", "name_filter",
    "pick_mode", "pick_all", "pick_range", "clear_done", "bulk", "queue_move", "stream_on",
    "preview_play", "preview_subs", "subs_enc", "open_folder", "open_on_phone",
    "token_agent", "agent_copy_claude", "agent_copy_other", "skill_download",
    "mcp_on", "mcp_overview", "mcp_list", "mcp_get", "mcp_add", "mcp_control", "mcp_files",
    "mcp_remove", "mcp_show", "mcp_switch_off", "mcp_trackers",
    "trk_dialog", "trk_add", "trk_public", "trk_bulk", "trk_find", "src_tracker",
    "search_open", "search_run", "search_add", "search_filter", "search_sort", "set_search",
    "search_src_add", "search_src_torznab", "search_src_file", "search_src_code",
    "search_src_test",
];

/// The languages of the page, which it counts as `lang_TCH`.
pub(crate) const LANGUAGES: [&str; 14] = [
    "TCH", "SCH", "ENG", "JPN", "KOR", "GER", "FRE", "SPA", "ITA", "POR", "RUS", "DUT", "THA",
    "HUN",
];

const SCHEMES: [&str; 6] = ["http", "https", "ftp", "ftps", "sftp", "scp"];

/// The longest name the receiving side takes.
const LONGEST: usize = 40;

/// Small letters, digits and `_`, with a letter first.
pub(crate) fn is_name(name: &str) -> bool {
    name.len() <= LONGEST && name.starts_with(|c: char| c.is_ascii_lowercase()) && is_plain(name)
}

/// The code of an error or the name of a service, to become part of a name.
pub(crate) fn is_code(code: &str) -> bool {
    (1..=24).contains(&code.len()) && is_plain(code)
}

fn is_plain(name: &str) -> bool {
    name.bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

/// `1.5.1`, `2.0.0-rc1`.
pub(crate) fn is_version(version: &str) -> bool {
    let mut rest = Some(version);
    for place in 0..3 {
        if place > 0 {
            rest = rest.and_then(|rest| rest.strip_prefix('.'));
        }
        rest = rest.and_then(|rest| {
            let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
            (after.len() < rest.len()).then_some(after)
        });
    }
    let fits = |b| matches!(b, b'-' | b'+' | b'.' | b'a'..=b'z' | b'0'..=b'9');
    rest.is_some_and(|rest| rest.len() <= 16 && rest.bytes().all(fits))
}

/// What describes the installation: a version, a model.
pub(crate) fn is_property(value: &str) -> bool {
    let fits = |b: u8| b.is_ascii_alphanumeric() || b" ._+-".contains(&b);
    (1..=36).contains(&value.len()) && value.bytes().all(fits)
}

/// The group of a counter: what stands before the first `_`.
pub(crate) fn group(name: &str) -> &str {
    name.split('_').next().unwrap_or_default()
}

/// The counter behind a name the page sent.
pub(crate) fn of_the_page(name: &str) -> Option<String> {
    let known = match name.strip_prefix("lang_") {
        Some(language) => LANGUAGES.contains(&language),
        None => OF_THE_PAGE.contains(&name),
    };
    known.then(|| format!("ui_{}", name.to_ascii_lowercase()))
}

/// How a task was added, by the name its caller has in it. Such a name can have
/// one that somebody gave a token.
pub(crate) fn way(caller: &str) -> &'static str {
    match caller {
        "" | "Download Center" => "ui",
        "Chat" => "chat",
        "Deskpane" => "widget",
        "AI agent" => "webmcp",
        "Link" => "link",
        _ if caller.starts_with("API: ") => "api",
        _ => "other",
    }
}

pub(crate) fn scheme(source: &str) -> &'static str {
    let scheme = source.split("://").next().unwrap_or_default();
    let known = SCHEMES.into_iter();
    let mut known = known.filter(|known| known.eq_ignore_ascii_case(scheme));
    known.next().unwrap_or("other")
}

/// A file hoster: one of those with accounts, or Google Drive, whose links need
/// none.
pub(crate) fn hoster<'a>(name: &'a str, kinds: &[&str]) -> &'a str {
    if is_code(name) && (name == "gdrive" || kinds.contains(&name)) {
        name
    } else {
        "other"
    }
}
