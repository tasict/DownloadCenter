//! Looking into the files of a task while it downloads: only the part from the
//! beginning that is there without a gap.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use dcd_api::file::Content;
use dcd_api::{Answer, Api, Call, Error, Object, disposition, routes};
use dcd_auth::Principal;
use dcd_compat::text::lower;
use dcd_core::{Kind, NotOpened, State, Task};
use dcd_store::FileRow;
use http::HeaderName;
use http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY};
use serde::Serialize;

use super::{Backend, looking, number};
use crate::archives::{of_tar, of_zip};

pub fn serve(api: &mut Api, backend: &Arc<Backend>) {
    api.serve(routes::PREVIEW_INFO, backend, info);
    api.serve(routes::PREVIEW, backend, preview);
    api.serve(routes::ARCHIVE, backend, archive);
}

/// What browsers show themselves, by the ending of the name.
fn inline_type(ending: &str) -> Option<&'static str> {
    Some(match ending {
        ".mp4" | ".m4v" => "video/mp4",
        ".webm" => "video/webm",
        ".ogv" => "video/ogg",
        ".mov" => "video/quicktime",
        ".mp3" => "audio/mpeg",
        ".m4a" => "audio/mp4",
        ".aac" => "audio/aac",
        ".ogg" | ".oga" | ".opus" => "audio/ogg",
        ".flac" => "audio/flac",
        ".wav" => "audio/wav",
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".webp" => "image/webp",
        ".avif" => "image/avif",
        ".txt" | ".nfo" | ".md" | ".srt" | ".vtt" | ".log" | ".sfv" | ".json" | ".csv" => {
            "text/plain; charset=utf-8"
        }
        _ => return None,
    })
}

/// What a file is, and whether the page can show it.
fn sort_of(ending: &str) -> (&'static str, bool) {
    if let Some(mime) = inline_type(ending) {
        let (sort, _) = mime.split_once('/').unwrap_or_default();
        return (sort, !matches!(ending, ".mov" | ".ogv"));
    }
    match ending {
        ".zip" | ".tar" | ".cbz" => ("archive", true),
        ".rar" | ".7z" | ".gz" | ".xz" | ".bz2" | ".iso" | ".img" | ".dmg" => ("archive", false),
        ".mkv" | ".avi" | ".wmv" | ".flv" | ".ts" | ".m2ts" => ("video", false),
        _ => ("other", false),
    }
}

/// Without what the official Download Station puts at the end of the names of
/// unfinished files; imported tasks keep them.
fn clean_name(path: &str) -> &str {
    const SUFFIX: &str = ".dsdownload";
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.len().checked_sub(SUFFIX.len()) {
        Some(at) if name.as_bytes()[at..].eq_ignore_ascii_case(SUFFIX.as_bytes()) => &name[..at],
        _ => name,
    }
}

/// The last dot of a name and what follows, in lowercase.
fn ending(name: &str) -> String {
    name.rfind('.')
        .map_or(String::new(), |at| lower(&name[at..]))
}

/// A file of a task, and how much of it can be read.
#[derive(Debug, Serialize)]
struct Shown<'a> {
    index: i64,
    path: &'a str,
    size: i64,
    /// From the beginning.
    contiguous: i64,
    downloaded: i64,
    #[serde(rename = "type")]
    sort: &'static str,
    playable: bool,
}

/// The files of a task in their order, padding included.
async fn files(own: &Backend, task: &Task) -> Result<Arc<[FileRow]>, Error> {
    let files = own.handle().files(&task.hash).await?;
    if !files.is_empty() || task.kind == Kind::Bt {
        return Ok(files);
    }
    let name = Path::new(&task.data_path).file_name();
    Ok(Arc::new([FileRow {
        index: 0,
        path: name.map_or(task.name.clone(), |name| name.to_string_lossy().into()),
        size: task.size,
        done: task.done,
        priority: 1,
    }]))
}

/// The same as they are shown.
fn shown<'a>(task: &'a Task, files: &'a [FileRow]) -> impl Iterator<Item = Shown<'a>> {
    let is_complete = matches!(task.state, State::Done | State::Seeding);
    let pieces = Pieces::of(task);
    let mut begin = 0;
    files.iter().map(move |file| {
        let size = file.size;
        let there = is_complete || file.done >= size;
        let contiguous = match there {
            true => size,
            false => pieces.contiguous(begin, size),
        };
        begin += size;
        let (sort, playable) = sort_of(&ending(clean_name(&file.path)));
        Shown {
            index: file.index,
            path: &file.path,
            size,
            contiguous,
            downloaded: if there { size } else { file.done },
            sort,
            playable,
        }
    })
}

/// Which pieces of a task are there.
struct Pieces<'a> {
    /// The bits in hexadecimal digits, the first piece first.
    bits: &'a [u8],
    count: i64,
    length: i64,
}

impl Pieces<'_> {
    fn of(task: &Task) -> Pieces<'_> {
        let bits = task.live.bitfield.as_bytes();
        let of_digits = bits.len() as i64 * 4;
        let is_known = bits.iter().all(u8::is_ascii_hexdigit) && task.live.piece_length > 0;
        Pieces {
            bits,
            count: match task.live.pieces {
                _ if !is_known => 0,
                count @ 1.. => count.min(of_digits),
                _ => of_digits,
            },
            length: task.live.piece_length,
        }
    }

    fn has(&self, piece: i64) -> bool {
        let digit = usize::try_from(piece / 4).ok();
        let digit = digit.and_then(|at| char::from(*self.bits.get(at)?).to_digit(16));
        piece < self.count && digit.is_some_and(|digit| digit & (8 >> (piece % 4)) != 0)
    }

    /// How much of `size` bytes from `begin` on is there without a gap.
    fn contiguous(&self, begin: i64, size: i64) -> i64 {
        if size <= 0 || self.count == 0 {
            return 0;
        }
        let end = begin.saturating_add(size);
        let mut piece = begin / self.length;
        while piece * self.length < end && self.has(piece) {
            piece += 1;
        }
        (piece * self.length).min(end).saturating_sub(begin).max(0)
    }
}

async fn info(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let task = own.task(by, call.param("id"))?;
    own.handle().look();
    let snapshot = own.snapshot();
    let mut engines = snapshot.engines.iter().filter(|engine| engine.torrents);
    let in_order = task.kind == Kind::Bt && engines.any(|engine| engine.caps.sequential);
    let mut object = Object::default();
    let files = files(own, &task).await?;
    object.set("files", &Vec::from_iter(shown(&task, &files)));
    object.set("sequential", &task.options.sequential);
    object.set("sequential_supported", &in_order);
    Ok(object.into())
}

/// The file a preview is about.
struct Wanted {
    file: File,
    path: String,
    size: i64,
    contiguous: i64,
}

/// Opens it: only one of the task's own folders, and not behind a link.
async fn wanted(own: &Backend, by: &Principal, call: &Call) -> Result<Wanted, Error> {
    let task = own.task(by, call.param("id"))?;
    let index = number(&call.query("file"));
    let files = files(own, &task).await?;
    let found = shown(&task, &files).find(|file| file.index == index);
    let found = found.ok_or_else(|| Error::not_found("File not found"))?;
    let (path, size, contiguous) = (found.path.to_owned(), found.size, found.contiguous);
    let (from, of_admin) = (own.files().clone(), own.qts.is_admin(&task.owner));
    let open = move || {
        let file = from.open_file(&task, of_admin, &path)?;
        Ok(Wanted {
            file,
            path,
            size,
            contiguous,
        })
    };
    match looking(open).await? {
        Ok(wanted) => Ok(wanted),
        Err(NotOpened::NotFound) => Err(Error::not_found("The file does not exist yet")),
        Err(NotOpened::Foreign) => {
            let message = "Only files in this task's folder can be previewed";
            Err(Error::new(403, "forbidden", message))
        }
    }
}

async fn preview(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let wanted = wanted(own, by, call).await?;
    if wanted.contiguous <= 0 {
        let message = "The beginning of this file has not been downloaded yet";
        return Err(Error::new(409, "not_ready", message));
    }
    let mut size = u64::try_from(wanted.contiguous).unwrap_or(0);
    if let Ok(st) = wanted.file.metadata() {
        size = size.min(st.len());
    }
    let name = clean_name(&wanted.path);
    let inline = inline_type(&ending(name)).filter(|_| call.query("download") != "1");
    let kind = if inline.is_some() {
        "inline"
    } else {
        "attachment"
    };
    let content = Content {
        file: wanted.file,
        size,
        // The file may still change
        modified: UNIX_EPOCH,
        content_type: inline.unwrap_or("application/octet-stream").to_owned(),
    };
    let headers = [
        (CACHE_CONTROL, "no-store"),
        // Nothing in it may act in the name of the page
        (CONTENT_SECURITY_POLICY, "sandbox"),
        (CONTENT_DISPOSITION, &disposition(kind, name)),
        (
            HeaderName::from_static("x-dc-contiguous"),
            &size.to_string(),
        ),
        (
            HeaderName::from_static("x-dc-size"),
            &wanted.size.to_string(),
        ),
    ];
    Ok(content.answer(call.headers(), &headers))
}

/// The entries of an archive, as far as they are there.
async fn archive(own: &Backend, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
    let wanted = wanted(own, by, call).await?;
    // The NAS knows a type only for the first
    let (read, mime): (fn(&_, _) -> _, _) = match &*ending(clean_name(&wanted.path)) {
        ".zip" => (of_zip, "application/zip"),
        ".cbz" => (of_zip, ""),
        ".tar" => (of_tar, ""),
        _ => {
            let message = "This type of archive cannot be previewed while downloading";
            return Err(Error::new(400, "unsupported", message));
        }
    };
    let length = u64::try_from(wanted.contiguous).unwrap_or(0);
    let make = move || {
        let contents = read(&wanted.file, length);
        let mut object = Object::default();
        object.set("entries", &contents.entries);
        object.set(
            "complete",
            &(wanted.contiguous >= wanted.size && !contents.cut),
        );
        object.set("readable", &wanted.contiguous);
        object.set("type", mime);
        object
    };
    Ok(looking(make).await?.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_there_up_to_the_first_gap() {
        // Pieces 0, 1, 2 and 4 of six
        let pieces = Pieces {
            bits: b"e8",
            count: 6,
            length: 100,
        };
        assert_eq!(pieces.contiguous(0, 550), 300);
        assert_eq!(pieces.contiguous(50, 200), 200);
        assert_eq!(pieces.contiguous(250, 300), 50);
        assert_eq!(pieces.contiguous(320, 100), 0);
        assert_eq!(pieces.contiguous(410, 140), 90);
        assert_eq!(pieces.contiguous(0, 0), 0);
        // More digits than pieces: the last bits mean nothing
        let two = Pieces {
            bits: b"ff",
            count: 2,
            length: 100,
        };
        assert_eq!(two.contiguous(0, 550), 200);
    }

    #[test]
    fn unfinished_files_of_the_official_package_have_their_own_name() {
        assert_eq!(clean_name("a/film.mp4.DSdownload"), "film.mp4");
        assert_eq!(ending(clean_name("a.b/film")), "");
        assert_eq!(ending(".Hidden"), ".hidden");
        assert_eq!(clean_name("下載"), "下載");
    }
}
