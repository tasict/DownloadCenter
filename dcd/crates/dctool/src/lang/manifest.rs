//! The manifest that tells Deskpane about the widgets. The template has every
//! text in English. In the shipped file a text is an object: `en`, and the
//! codes of QTS for the languages that have a translation. Deskpane looks for
//! the BCP 47 tag of the user's language, then for the code, then for `en`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Dictionary, read_json};
use crate::console::Result;
use crate::json;

pub const TEMPLATE: &str = "i18n/widgets.json";
pub const OUTPUT: &str = "shared/deskpane/widgets.json";

/// The members in the order of Deskpane's guide; `Text` is how a text is
/// written.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest<Text> {
    pub v: i64,
    pub widgets: Vec<Widget<Text>>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Widget<Text> {
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element: Option<String>,
    pub title: Text,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<Text>,
    /// A list for all shells, or an object with one for each.
    pub sizes: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shells: Option<Vec<String>>,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admin: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<WidgetOption<Text>>>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetOption<Text> {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub label: Text,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<Choice<Text>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Choice<Text> {
    pub value: String,
    pub label: Text,
}

impl Manifest<String> {
    pub fn template(root: &Path) -> Result<Manifest<String>> {
        read_json(&root.join(TEMPLATE))
    }

    /// The same manifest with other texts.
    pub fn map<Text>(self, mut text: impl FnMut(String) -> Text) -> Manifest<Text> {
        let widgets = self.widgets.into_iter();
        let widgets = widgets.map(|widget| Widget {
            title: text(widget.title),
            description: widget.description.map(&mut text),
            options: widget.options.map(|options| {
                let options = options.into_iter();
                let options = options.map(|option| WidgetOption {
                    label: text(option.label),
                    choices: option.choices.map(|choices| {
                        let choices = choices.into_iter();
                        let choices = choices.map(|choice| Choice {
                            value: choice.value,
                            label: text(choice.label),
                        });
                        choices.collect()
                    }),
                    id: option.id,
                    kind: option.kind,
                    default: option.default,
                    max: option.max,
                });
                options.collect()
            }),
            id: widget.id,
            kind: widget.kind,
            element: widget.element,
            sizes: widget.sizes,
            shells: widget.shells,
            url: widget.url,
            refresh: widget.refresh,
            admin: widget.admin,
        });
        Manifest {
            v: self.v,
            widgets: widgets.collect(),
        }
    }
}

/// The English texts of the manifest.
pub fn texts(root: &Path) -> Result<BTreeSet<String>> {
    let mut texts = BTreeSet::new();
    Manifest::template(root)?.map(|text| texts.insert(text));
    Ok(texts)
}

/// The shipped manifest.
pub fn file(root: &Path, dictionaries: &BTreeMap<String, Dictionary>) -> Result<String> {
    let manifest = Manifest::template(root)?.map(|text| {
        let translations = dictionaries.iter().filter_map(|(code, dictionary)| {
            let translation = dictionary.get(&text).filter(|text| !text.is_empty())?;
            Some((code.clone(), translation.clone()))
        });
        let mut all: BTreeMap<String, String> = translations.collect();
        all.insert("en".to_owned(), text);
        all
    });
    json::plain_lines(&manifest, "\t")
}
