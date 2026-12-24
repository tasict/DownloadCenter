//! Asks the plugins of another NAS. They are programs and run closed off, see
//! `phpbox`; what comes back is checked like the answer of any other source.

use dcd_logs::log;
use dcd_phpbox::{
    Account, Found, Plugin as Program, Query, Report, Run, RunError, Runner, Unavailable,
};

use crate::category::Category;
use crate::failure::{Failure, Reason};
use crate::hit::{MAX_RESULTS, is_magnet};
use crate::mapping::Raw;
use crate::source::Source;
use crate::store::Store;

pub(crate) async fn search(
    runner: Option<&dyn Runner>,
    store: &Store,
    source: &Source,
    keyword: &str,
    category: Option<Category>,
) -> Result<Vec<Found>, Failure> {
    let (runner, program) = program(runner, store, source)?;
    let query = Query {
        keyword: keyword.to_owned(),
        category: category.map_or("all", Category::name),
        limit: MAX_RESULTS,
        account: account(source).filter(|account| !account.username.is_empty()),
    };
    let run = runner.search(program, query).await;
    finished(source, run, Vec::len)
}

/// Whether the site of the program takes the account it has here; `None` when it
/// has no accounts.
pub(crate) async fn verify(
    runner: Option<&dyn Runner>,
    store: &Store,
    source: &Source,
) -> Option<Result<bool, Failure>> {
    let account = account(source)?;
    let (runner, program) = match program(runner, store, source) {
        Ok(run) => run,
        Err(failure) => return Some(Err(failure)),
    };
    let run = runner.verify(program, account).await;
    Some(finished(source, run, |_| 0))
}

fn program<'a>(
    runner: Option<&'a dyn Runner>,
    store: &Store,
    source: &Source,
) -> Result<(&'a dyn Runner, Program), Failure> {
    let cannot = || Failure::new(Reason::CannotRun(Unavailable::NoIsolation));
    let program = source.plugin.program().ok_or_else(cannot)?;
    let runner = runner.ok_or_else(cannot)?;
    let program = Program {
        format: program.format(),
        folder: store.program_folder(source.id()),
        entry: program.entry.clone(),
        class: program.class.clone(),
        account: program.account,
    };
    Ok((runner, program))
}

/// Goes to the program it was given to and to nobody else.
fn account(source: &Source) -> Option<Account> {
    let program = source.plugin.program()?;
    let value = |id: &str| source.values.get(id).cloned().unwrap_or_default();
    program.account.then(|| Account {
        username: value("username"),
        password: value("password"),
    })
}

/// Only numbers get into the log. What a program writes can have the keyword or
/// the account in it, in any form.
fn finished<T>(source: &Source, run: Run<T>, results: impl Fn(&T) -> usize) -> Result<T, Failure> {
    if let Some(report) = run.report {
        let Report {
            duration,
            connections,
            refused,
            bytes,
        } = report;
        let results = run.outcome.as_ref().map_or(0, results);
        log!(
            "search: plugin {} ran {} ms: {results} results, {connections} connections ({refused} refused), {bytes} bytes",
            source.id(),
            duration.as_millis(),
        );
    }
    run.outcome.map_err(|error| match error {
        RunError::Unavailable(why) => Failure::with(Reason::CannotRun(why), why.code()),
        RunError::TimedOut => Failure::new(Reason::PluginTimedOut),
        RunError::Failed => Failure::new(Reason::PluginFailed),
    })
}

/// What a program has found, as the texts of any other source.
pub(crate) fn raw(found: Found) -> Raw {
    let number = |number: Option<u64>| number.map(|n| n.to_string()).unwrap_or_default();
    let (magnet, torrent) = if is_magnet(&found.download) {
        (found.download, String::new())
    } else {
        (String::new(), found.download)
    };
    // What many plugins say when they do not know
    let unknown = found.seeders == Some(0) && found.leechers == Some(0);
    let people = |people| {
        if unknown {
            String::new()
        } else {
            number(people)
        }
    };
    Raw {
        title: found.title,
        size: number(found.size),
        infohash: found.hash,
        magnet,
        torrent,
        page: found.page,
        date: found.date,
        seeders: people(found.seeders),
        leechers: people(found.leechers),
        peers: String::new(),
        category: guess(&found.category),
    }
}

/// Our category for the words of a plugin.
fn guess(category: &str) -> Option<Category> {
    const WORDS: [(Category, &[&str]); 5] = [
        (
            Category::Books,
            &["book", "comic", "manga", "magazine", "text"],
        ),
        (
            Category::Audio,
            &["audio", "music", "mp3", "flac", "lossless", "album"],
        ),
        (
            Category::Video,
            &[
                "movie",
                "film",
                "video",
                "tv",
                "series",
                "show",
                "anime",
                "documentar",
            ],
        ),
        (
            Category::Software,
            &[
                "software", "app", "game", "linux", "windows", "mac", "os", "iso", "program",
            ],
        ),
        (Category::Other, &["other", "misc"]),
    ];
    let category = dcd_compat::text::lower(category);
    let fits = |words: &[&str]| words.iter().any(|word| category.contains(word));
    let found = WORDS.iter().find(|(_, words)| fits(words));
    found.map(|(category, _)| *category)
}
