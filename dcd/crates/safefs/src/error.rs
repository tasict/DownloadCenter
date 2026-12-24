use std::{fmt, io};

use rustix::io::Errno;

pub type Result<T> = std::result::Result<T, Error>;

/// Why something was not done. The texts name no path.
#[derive(Debug)]
pub enum Error {
    /// A component of the path is a link, or not a folder where a folder is
    /// expected.
    Link,
    /// A folder only root may change belongs to someone else, or can be
    /// changed by others.
    Owner,
    /// Not a regular file.
    NotRegular,
    /// A file that was to be written is also known by another name.
    OtherNames,
    /// Not a single path component, or not an absolute path.
    Name,
    /// Folders nested too deeply.
    Depth,
    /// More bytes than the caller allows.
    TooLarge,
    /// The caller asked to stop.
    Stopped,
    /// Something else is there by now.
    Changed,
    Io(io::Error),
}

impl Error {
    pub fn is_not_found(&self) -> bool {
        self.errno() == Some(Errno::NOENT)
    }

    /// The name is taken.
    pub fn is_taken(&self) -> bool {
        matches!(
            self.errno(),
            Some(Errno::EXIST | Errno::NOTEMPTY | Errno::NOTDIR | Errno::ISDIR)
        )
    }

    /// The two places are on different file systems.
    pub fn is_other_volume(&self) -> bool {
        self.errno() == Some(Errno::XDEV)
    }

    pub(crate) fn errno(&self) -> Option<Errno> {
        match self {
            Error::Io(e) => Errno::from_io_error(e),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Link => "a link or a file is in the place of a folder",
            Error::Owner => "folder not owned by root",
            Error::NotRegular => "not a regular file",
            Error::OtherNames => "the file is also known by another name",
            Error::Name => "invalid file name",
            Error::Depth => "folders nested too deeply",
            Error::TooLarge => "file too large",
            Error::Stopped => "stopped",
            Error::Changed => "something else is in its place",
            Error::Io(e) => return e.fmt(f),
        })
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<Errno> for Error {
    fn from(e: Errno) -> Error {
        Error::Io(e.into())
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}
