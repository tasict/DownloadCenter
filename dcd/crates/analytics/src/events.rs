//! Counting what happens to tasks.

use dcd_core::{EventRecord, EventTask, Task};
use serde_json::Value;

use crate::{Analytics, names};

impl Analytics {
    pub(crate) async fn happened(&self, event: &EventRecord) {
        let Some(task) = &event.task else { return };
        let data = |key| event.data.as_ref().and_then(|data| data.get(key));
        match event.kind.as_str() {
            "task.added" => {
                let source = data("source").and_then(Value::as_str);
                self.added(task, source.unwrap_or_default()).await;
            }
            "task.merged" => self.add("add_merged", 1),
            "task.completed" => {
                self.add("res_done", 1);
                let of_kind = match task.kind.as_str() {
                    "url" => "res_done_url",
                    _ => "res_done_bt",
                };
                self.add(of_kind, 1);
                self.add("res_mb", task.size >> 20);
            }
            "task.failed" => {
                self.add("res_failed", 1);
                let code = data("error").and_then(|error| error.get("code")?.as_str());
                if let Some(code) = code.filter(|code| names::is_code(code)) {
                    self.add(&format!("res_err_{code}"), 1);
                }
            }
            "task.seeding_finished" => self.add("res_seeded", 1),
            "task.likely_dead" => self.add("res_likely_dead", 1),
            _ => {}
        }
    }

    async fn added(&self, task: &EventTask, source: &str) {
        if matches!(source, "magnet" | "torrent" | "import") {
            self.add(&format!("add_{source}"), 1);
        }
        if source == "import" || !self.choice().enabled {
            return;
        }
        let id = task.id.clone();
        let row = self.0.setup.store.read(move |db| db.task(&id)).await;
        let Ok(Some(row)) = row else { return };
        let task = Task::from_row(row, None);
        if source == "url" {
            self.add(&format!("add_{}", names::scheme(&task.source)), 1);
            let hoster = &task.options.hoster;
            if !hoster.is_empty() {
                let hoster = names::hoster(hoster, self.0.setup.hosters);
                self.add(&format!("add_hoster_{hoster}"), 1);
            }
        }
        self.add(&format!("add_via_{}", names::way(&task.caller)), 1);
    }
}
