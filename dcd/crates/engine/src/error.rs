use std::fmt;

/// Why an engine did not do what it was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// There is no connection to the engine: it starts, restarts or is gone.
    /// This says nothing about the task, which waits until the engine is back.
    Unreachable,
    /// The engine does not have the task.
    NotFound,
    Unsupported,
    /// The folder is not private, and there is no finished data at the
    /// destination that could be seeded instead.
    FolderNotPrivate,
    /// It has other names for the files of the torrent than `dcd-torrent`, and
    /// there are files of the user in the folder.
    Names,
    Other(String),
}

/// The texts of the 1.x daemon: they are stored with failed tasks and looked
/// up for translation.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Unreachable => "engine: not connected",
            Error::NotFound => "engine: task not found",
            Error::Unsupported => "engine: not supported",
            Error::FolderNotPrivate => {
                "The torrent engine does not use folders that users can change; this torrent cannot continue from where its data is"
            }
            Error::Names => {
                "The torrent engine has other names for the files of this torrent, so it cannot use the files that are there"
            }
            Error::Other(text) => text,
        })
    }
}

impl std::error::Error for Error {}
