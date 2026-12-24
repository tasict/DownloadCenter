use serde::{Serialize, Serializer};

/// What a result is, in the order the categories are shown in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Category {
    Video,
    Audio,
    Software,
    Books,
    Other,
}

impl Category {
    pub(crate) const ALL: [Category; 5] = [
        Category::Video,
        Category::Audio,
        Category::Software,
        Category::Books,
        Category::Other,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Category::Video => "video",
            Category::Audio => "audio",
            Category::Software => "software",
            Category::Books => "books",
            Category::Other => "other",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Category> {
        Category::ALL.into_iter().find(|c| c.name() == name)
    }

    /// The categories a Torznab server is asked for.
    pub(crate) fn torznab(self) -> &'static str {
        match self {
            Category::Video => "2000,5000",
            Category::Audio => "3000",
            Category::Software => "4000",
            Category::Books => "7000",
            Category::Other => "8000",
        }
    }

    /// What a category of a Torznab server is; `None` for the numbers sites
    /// have made up themselves.
    pub(crate) fn of_torznab(number: i64) -> Option<Category> {
        Some(match number {
            1000..=1999 | 4000..=4999 => Category::Software,
            2000..=2999 | 5000..=5999 => Category::Video,
            3000..=3999 => Category::Audio,
            7000..=7999 => Category::Books,
            6000..=6999 | 8000..=8999 => Category::Other,
            _ => return None,
        })
    }
}

impl Serialize for Category {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_str(self.name())
    }
}
