//! What all commands need: where they print, errors with a text for the person
//! who reads them, and files whose errors have their name.

use std::error::Error;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Where a command prints.
pub struct Console<'a> {
    pub out: &'a mut dyn Write,
    pub errors: &'a mut dyn Write,
}

/// Why a command did not do what it was asked for. Nothing looks at the
/// reason, it is only printed.
#[derive(Debug)]
pub struct Failure(String);

pub type Result<T> = std::result::Result<T, Failure>;

impl Failure {
    pub fn new(text: impl Into<String>) -> Failure {
        Failure(text.into())
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<E: Error> From<E> for Failure {
    fn from(error: E) -> Failure {
        Failure(error.to_string())
    }
}

/// An error about a file: what was done, its name and the reason, without the
/// number of the error.
pub fn file_error(what: &str, path: &Path, error: &io::Error) -> Failure {
    let text = error.to_string();
    let reason = text.split(" (os error").next().unwrap_or_default();
    let (first, rest) = reason.split_at(reason.chars().next().map_or(0, char::len_utf8));
    let reason = first.to_lowercase() + rest;
    Failure(format!("{what} {}: {reason}", path.display()))
}

pub fn open(path: &Path) -> Result<File> {
    File::open(path).map_err(|error| file_error("open", path, &error))
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    let mut content = Vec::new();
    let read = open(path)?.read_to_end(&mut content);
    read.map_err(|error| file_error("read", path, &error))?;
    Ok(content)
}

/// Writes a file, over the one that is there.
pub fn write(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    write_with(
        OpenOptions::new().create(true).truncate(true),
        path,
        content,
    )
}

/// Writes a file that nobody has made yet, with these permissions.
pub fn write_new(path: &Path, content: impl AsRef<[u8]>, mode: u32) -> Result<()> {
    write_with(
        OpenOptions::new().create_new(true).mode(mode),
        path,
        content,
    )
}

fn write_with(options: &mut OpenOptions, path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    let file = options.write(true).open(path);
    let mut file = file.map_err(|error| file_error("open", path, &error))?;
    let written = file.write_all(content.as_ref());
    written.map_err(|error| file_error("write", path, &error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_file() {
        let folder = std::env::temp_dir().join(format!("dctool-files-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let name = folder.display();
        let missing = read(&folder.join("a")).unwrap_err().to_string();
        assert_eq!(missing, format!("open {name}/a: no such file or directory"));
        let error = read(&folder).unwrap_err().to_string();
        assert_eq!(error, format!("read {name}: is a directory"));

        write_new(&folder.join("b"), "secret", 0o600).unwrap();
        let error = write_new(&folder.join("b"), "", 0o600).unwrap_err();
        assert_eq!(error.to_string(), format!("open {name}/b: file exists"));
        assert_eq!(read(&folder.join("b")).unwrap(), b"secret");
        write(&folder.join("b"), "new").unwrap();
        assert_eq!(read(&folder.join("b")).unwrap(), b"new");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
