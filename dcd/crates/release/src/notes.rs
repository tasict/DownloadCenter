use std::fmt;

/// Why there are no notes for a version. It names the version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotesError {
    /// The changelog has no section for it.
    NoSection(String),
    /// There is nothing in its section.
    Empty(String),
}

impl fmt::Display for NotesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotesError::NoSection(version) => {
                write!(f, "CHANGELOG.md has no \"## {version}\" section")
            }
            NotesError::Empty(version) => {
                write!(f, "the CHANGELOG.md section for {version} is empty")
            }
        }
    }
}

impl std::error::Error for NotesError {}

/// The section of a version in `CHANGELOG.md`: the text under a heading
/// `## 1.0.0`, which can go on with a date, up to the next heading `## `.
pub fn notes(changelog: &str, version: &str) -> Result<String, NotesError> {
    let is_heading = |line: &&str| line.starts_with("## ");
    let is_version = |line: &str| {
        let heading = line[3..].trim();
        let heading = heading.strip_prefix('[').unwrap_or(heading);
        let heading = heading.strip_suffix(']').unwrap_or(heading);
        let heading = heading.strip_prefix('v').unwrap_or(heading);
        let rest = heading.strip_prefix(version);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', ']']))
    };
    let mut lines = changelog.split('\n');
    if !lines.any(|line| is_heading(&line) && is_version(line)) {
        return Err(NotesError::NoSection(version.to_owned()));
    }
    let section: Vec<_> = lines.take_while(|line| !is_heading(line)).collect();
    let text = section.join("\n");
    match text.trim() {
        "" => Err(NotesError::Empty(version.to_owned())),
        text => Ok(text.to_owned()),
    }
}
