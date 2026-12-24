//! What Telegram is sent and what it answers.

use std::time::Duration;

use dcd_compat::json::{Any, Decode, decode};
use serde_json::{Value, json};

use crate::Notifications;
use crate::format::truncate;
use crate::message::Button;
use crate::outgoing::{Config, Failure, Outgoing};

/// Where the bots are.
pub const BASE: &str = "https://api.telegram.org";

/// How much of an answer is read.
const ANSWER: u64 = 8 << 20;

pub const NO_RECIPIENT: &str = "No recipient: enter a chat id, or link a chat account first";

#[derive(Default)]
struct Reply {
    ok: bool,
    description: String,
    result: Any,
}

dcd_compat::json_fields!(Reply {
    ok,
    description,
    result
});

/// Calls a method of a bot. The address holds its key.
pub fn call(base: &str, config: &Config, method: &str, body: &Value) -> Result<Outgoing, Failure> {
    let token = config.get("bot_token");
    if token.is_empty() {
        return Err(Failure::new("No bot token set"));
    }
    Ok(Outgoing::json(format!("{base}/bot{token}/{method}"), body))
}

/// The result of a call.
pub fn result(status: u16, body: &[u8]) -> Result<Any, Failure> {
    let mut reply = Reply::default();
    if decode(body, &mut reply).is_err() {
        return Err(Failure::new(format!("HTTP {status}")));
    }
    if !reply.ok {
        return Err(Failure::new(format!("Telegram: {}", reply.description)));
    }
    Ok(reply.result)
}

/// Takes a result for what it should be.
pub fn read<T: Decode + Default>(result: &Any) -> Result<T, Failure> {
    let mut value = T::default();
    match decode(result.value().to_string().as_bytes(), &mut value) {
        Ok(()) => Ok(value),
        Err(error) => Err(Failure::new(error.to_string())),
    }
}

pub fn text_message(chat: &str, text: &str, buttons: &[Button]) -> Value {
    let mut body = json!({
        "chat_id": chat,
        "text": truncate(text, 4000),
        "disable_web_page_preview": true,
    });
    if let Some(keyboard) = keyboard(buttons) {
        body["reply_markup"] = keyboard;
    }
    body
}

/// One row of buttons. Telegram takes no command longer than this.
pub fn keyboard(buttons: &[Button]) -> Option<Value> {
    let fits = buttons.iter().filter(|button| button.command.len() <= 64);
    let row: Vec<_> = fits
        .map(|button| json!({ "text": button.label, "callback_data": button.command }))
        .collect();
    (!row.is_empty()).then(|| json!({ "inline_keyboard": [row] }))
}

impl Notifications {
    pub(crate) async fn call_telegram(
        &self,
        config: &Config,
        admin: bool,
        method: &str,
        body: &Value,
        patience: Duration,
    ) -> Result<Any, Failure> {
        let outgoing = call(&self.0.places.telegram, config, method, body)?;
        let client = &self.0.client;
        let answer = client.ask(&outgoing, admin, patience, ANSWER).await?;
        result(answer.status.as_u16(), &answer.body)
    }
}
