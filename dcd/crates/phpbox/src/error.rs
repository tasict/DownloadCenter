use std::fmt;

/// Why a package cannot be installed. The sentences are translated by their
/// words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageError {
    TooLarge,
    /// It is neither of the two formats, or not a whole file.
    NotPlugin,
    /// It is a package for something else.
    OnlySearch,
    TooLargeUnpacked,
    TooManyFiles,
    /// Something else than files and folders with plain names.
    Unsafe,
    /// A file or a field that is not there.
    Missing(String),
    Field(&'static str),
    /// The signature does not fit.
    Damaged,
    NoSearch,
}

impl fmt::Display for PackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PackageError::TooLarge => "The file is larger than 2 MiB",
            PackageError::NotPlugin => "This is not a search module or add-on file",
            PackageError::OnlySearch => "Only search modules can be installed",
            PackageError::TooLargeUnpacked => "The package is too large when unpacked",
            PackageError::TooManyFiles => "The package has too many files",
            PackageError::Unsafe => "The package contains a link, a device or an unsafe file name",
            PackageError::Missing(what) => return write!(f, "The package lacks {what}"),
            PackageError::Field(name) => {
                return write!(f, "The field {name} of the package is not valid");
            }
            PackageError::Damaged => "The add-on is damaged or was modified",
            PackageError::NoSearch => "The add-on does not offer search",
        })
    }
}

impl std::error::Error for PackageError {}
