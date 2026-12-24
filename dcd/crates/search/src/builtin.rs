//! The sources that come with Download Center: sites whose content may be passed
//! on freely and that have a documented interface or feed. They are plugin files
//! like any other.

use std::sync::{Arc, LazyLock};

use crate::error::Error;
use crate::plugin::Plugin;

const FILES: [&str; 5] = [
    include_str!("builtin/archlinux.json"),
    include_str!("builtin/fedora.json"),
    include_str!("builtin/fosstorrents.json"),
    include_str!("builtin/internet-archive.json"),
    include_str!("builtin/kiwix.json"),
];

/// All of them, in the order they are shown.
pub(crate) fn all() -> &'static [Arc<Plugin>] {
    // A test makes sure that none of them is left out
    static ALL: LazyLock<Vec<Arc<Plugin>>> = LazyLock::new(|| {
        let read = FILES.iter().map(|file| Plugin::read(file.as_bytes()));
        read.flatten().map(Arc::new).collect()
    });
    &ALL
}

pub(crate) fn find(id: &str) -> Option<&'static Arc<Plugin>> {
    all().iter().find(|plugin| plugin.id() == id)
}

/// A plugin that somebody hands in cannot have the id of one of them.
pub(crate) fn not_one(plugin: Plugin) -> Result<Plugin, Error> {
    match find(plugin.id()) {
        Some(_) => Err(Error::Taken),
        None => Ok(plugin),
    }
}
