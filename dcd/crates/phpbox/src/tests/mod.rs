#![allow(clippy::unwrap_used)]

pub mod packages;

#[path = "../../tests/sandbox/site.rs"]
mod site;

mod authorities;
mod filter;
mod foreign;
mod head;
mod inspect;
mod layout;
mod package;
mod probe;
mod relay;
mod request;
mod starting;

use std::fs;
use std::path::{Path, PathBuf};

/// A folder of a test, gone when the test ends.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Folder {
        let folder = std::env::temp_dir().join(format!("dcd-phpbox-{}-{name}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        Folder(folder)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
