//! The logs for a bug report, and the task behind a code in them.

use std::io::{self, Write};
use std::sync::Arc;

use bytes::Bytes;
use dcd_api::{AdminSession, Answer, Api, Call, Daemon, EngineKind, Error, routes};
use dcd_core::MemoryProfile;
use dcd_diag::{Diagnostics, Export, Facts};
use dcd_logs::log;
use http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use tokio::sync::mpsc;
use tokio::task::spawn_blocking;

use crate::VERSION;

pub struct Logs {
    pub diagnostics: Diagnostics,
    pub daemon: Arc<dyn Daemon>,
    pub memory: MemoryProfile,
}

pub fn serve(api: &mut Api, logs: &Arc<Logs>) {
    api.serve(routes::DIAGNOSTICS, logs, export);
    api.serve(routes::DIAGNOSTICS_CODE, logs, find);
}

/// Neither the tools of the page for an AI agent nor a window that a link
/// opened gets the logs.
pub(super) fn in_person(caller: AdminSession<'_>) -> Result<(), Error> {
    let message = "This endpoint is available to the web UI only";
    match caller.admin_in_person() {
        Some(_) => Ok(()),
        None => Err(Error::new(403, "session_required", message)),
    }
}

async fn find(own: &Logs, caller: AdminSession<'_>, call: &mut Call) -> Result<Answer, Error> {
    in_person(caller)?;
    let found = own.diagnostics.find(call.param("code")).await?;
    let found = found.ok_or_else(|| Error::not_found("Task not found"))?;
    Ok(Answer::json(&found))
}

async fn export(own: &Logs, caller: AdminSession<'_>, _: &mut Call) -> Result<Answer, Error> {
    in_person(caller)?;
    let settings = own.daemon.settings();
    let engines = own.daemon.engines();
    let state = |kind| match engines.iter().find(|engine| engine.kind == kind) {
        Some(engine) if engine.up => "running",
        Some(_) => "not running",
        None => "not installed",
    };
    let facts = Facts {
        version: VERSION,
        memory_profile: own.memory.name(),
        history_days: settings.history_days,
        engines: vec![
            ("dc-dl", state(EngineKind::Urls)),
            ("dc-bt", state(EngineKind::Torrents)),
        ],
        proxy: settings.proxy.clone(),
    };
    let Some(export) = own.diagnostics.export(facts).await? else {
        return Err(Error::new(429, "rate_limited", "Too many requests"));
    };
    let (chunks, received) = mpsc::channel(4);
    // Ends when the one who asked is gone too: then nobody takes the chunks
    drop(spawn_blocking(move || {
        let to = io::BufWriter::with_capacity(32 << 10, Chunks(chunks));
        match export.write(to) {
            Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
                log!("diagnostic export: {error}");
            }
            _ => {}
        }
    }));
    let name = Export::file_name(VERSION);
    Ok(Answer::stream(received)
        .with_header(CONTENT_TYPE, "application/zip")
        .with_header(
            CONTENT_DISPOSITION,
            &format!("attachment; filename=\"{name}\""),
        )
        .with_header(CACHE_CONTROL, "no-store")
        .with_header(X_CONTENT_TYPE_OPTIONS, "nosniff"))
}

struct Chunks(mpsc::Sender<Bytes>);

impl Write for Chunks {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let chunk = Bytes::copy_from_slice(data);
        let sent = self.0.blocking_send(chunk);
        sent.map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
