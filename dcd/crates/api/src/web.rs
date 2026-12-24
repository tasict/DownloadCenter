//! The page and its files.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use dcd_compat::text::lossy;
use dcd_compat::url::{Part, unescape};
use http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName, LOCATION, REFERRER_POLICY,
    X_CONTENT_TYPE_OPTIONS,
};
use http::{HeaderMap, Method};

use crate::BASE;
use crate::answer::Answer;
use crate::file::Content;
use crate::mux;

const HTML: &str = "text/html; charset=utf-8";
const TEXT: &str = "text/plain; charset=utf-8";
/// What the page may load, and who may show it in a frame. Markup can only come
/// from the two policies of the page's scripts that are named here, where the
/// browser knows such things.
const POLICY: &str = "default-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; \
    style-src 'self'; script-src 'self'; connect-src 'self'; object-src 'none'; \
    frame-ancestors 'self'; base-uri 'self'; form-action 'self'; \
    require-trusted-types-for 'script'; trusted-types dc-icons dc-lang";
/// How much of a file says what it is.
const BEGINNING: usize = 512;

/// The answer to a `GET` below [`BASE`] that no route takes. `path` is as it
/// was sent.
pub(crate) fn answer(folder: &Path, path: &str, query: &str, request: &HeaderMap) -> Answer {
    let plain = unescape(path, Part::Path).unwrap_or_else(|_| path.into());
    let plain = lossy(&plain);
    let wanted = match plain.strip_prefix(BASE).unwrap_or(&plain) {
        "" | "/" => "/index.html".to_owned(),
        path => mux::clean(path).trim_end_matches('/').to_owned(),
    };
    let Some(found) = find(folder, &wanted) else {
        return not_found();
    };
    let page = found.extension().is_some_and(|name| name == "html");
    let content_type = content_type(&found);
    let mut headers = vec![
        (CACHE_CONTROL, "no-cache"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (REFERRER_POLICY, "same-origin"),
    ];
    if page {
        headers.push((CONTENT_SECURITY_POLICY, POLICY));
    }
    let dress = |mut answer: Answer, without: Option<HeaderName>| {
        for (name, value) in &headers {
            if Some(name) != without.as_ref() {
                answer = answer.with_header(name.clone(), value);
            }
        }
        answer
    };
    if plain.split(['/', '\\']).any(|part| part == "..") {
        // Escaped, or it would have been cleaned up
        let answer = Answer::text(400, "invalid URL path");
        return dress(answer, Some(CACHE_CONTROL));
    }
    if plain.ends_with("/index.html") {
        if path.contains("%2f") || path.contains("%2F") {
            return dress(not_found(), None);
        }
        let to = if query.is_empty() {
            "./".to_owned()
        } else {
            format!("./?{query}")
        };
        let answer = Answer::bytes("")
            .with_status(301)
            .with_header(LOCATION, &to);
        return dress(answer.with_header(CONTENT_TYPE, HTML), None);
    }
    match open(&found, content_type) {
        Ok(content) => content.answer(request, &headers),
        Err(_) => dress(not_found(), Some(CACHE_CONTROL)),
    }
}

/// The file for a clean path. Paths that name no file belong to the page, which
/// knows what to show.
fn find(folder: &Path, wanted: &str) -> Option<PathBuf> {
    let wanted = wanted.trim_start_matches('/');
    if wanted.is_empty() {
        // An escaped `..` led to the folder itself
        return None;
    }
    let path = folder.join(wanted);
    if path.metadata().is_ok_and(|found| !found.is_dir()) {
        return Some(path);
    }
    let name = wanted.rsplit('/').next().unwrap_or_default();
    (!name.contains('.')).then(|| folder.join("index.html"))
}

fn open(path: &Path, content_type: Option<&str>) -> io::Result<Content> {
    let file = File::open(path)?;
    let about = file.metadata()?;
    if !about.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let content_type = match content_type {
        Some(known) => known,
        None => {
            let mut beginning = [0; BEGINNING];
            let length = file.read_at(&mut beginning, 0)?;
            sniff(&beginning[..length])
        }
    };
    Ok(Content {
        size: about.len(),
        modified: about.modified().unwrap_or(UNIX_EPOCH),
        content_type: content_type.to_owned(),
        file,
    })
}

/// By the name; `None` when that says nothing.
fn content_type(path: &Path) -> Option<&'static str> {
    let name = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match name.as_str() {
        "html" | "htm" => HTML,
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "md" | "txt" => TEXT,
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "ico" => "image/vnd.microsoft.icon",
        "xml" => "text/xml; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        _ => return None,
    })
}

/// Text or not. The files are our own, so nothing else has to be told apart.
fn sniff(beginning: &[u8]) -> &'static str {
    let binary = |c: &u8| matches!(c, 0..=8 | 0x0b | 0x0e..=0x1a | 0x1c..=0x1f);
    if beginning.iter().any(binary) {
        "application/octet-stream"
    } else {
        TEXT
    }
}

pub(crate) fn not_found() -> Answer {
    Answer::text(404, "404 page not found")
}

/// Sends a request to another path, for good or for now.
pub(crate) fn redirect(method: &Method, status: u16, to: &str) -> Answer {
    let answer = match *method {
        Method::GET => {
            let what = if status == 301 {
                "Moved Permanently"
            } else {
                "Temporary Redirect"
            };
            let link = to
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&#34;")
                .replace('\'', "&#39;");
            Answer::bytes(format!("<a href=\"{link}\">{what}</a>.\n\n"))
        }
        _ => Answer::bytes(""),
    };
    let answer = match *method {
        Method::GET | Method::HEAD => answer.with_header(CONTENT_TYPE, HTML),
        _ => answer,
    };
    answer.with_status(status).with_header(LOCATION, to)
}
