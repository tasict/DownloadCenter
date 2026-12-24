//! QTS's own event log. Its Notification Center passes on what is in it, by
//! the rules the administrator made there.

use std::path::Path;
use std::time::Duration;

use dcd_qts::run;

use crate::format::truncate;
use crate::message::Message;
use crate::outgoing::Failure;

/// The program that writes into it.
pub const PROGRAM: &str = "/sbin/log_tool";
const PATIENCE: Duration = Duration::from_secs(10);

pub async fn write(program: &Path, message: &Message) -> Result<(), Failure> {
    let arguments = arguments(message);
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let output = run(program, &arguments, PATIENCE).await;
    let output = output.map_err(|error| Failure::new(error.to_string()))?;
    if !output.success() {
        return Err(Failure::new("QTS did not take the event"));
    }
    Ok(())
}

/// What the program is told, a warning or just information.
pub fn arguments(message: &Message) -> [String; 6] {
    let is_warning = matches!(
        message.kind(),
        "task.failed"
            | "task.likely_dead"
            | "disk.low"
            | "engine.down"
            | "notify.disabled"
            | "security.token_rejected"
    );
    let mut text = message.title.clone();
    if !message.body.is_empty() {
        text = format!("{text}（{}）", message.body.replace('\n', "，"));
    }
    [
        format!("-t{}", u8::from(is_warning)),
        "-uSystem".to_owned(),
        "-p127.0.0.1".to_owned(),
        "-mlocalhost".to_owned(),
        "-a".to_owned(),
        format!("[Download Center] {}", truncate(&text, 400)),
    ]
}
