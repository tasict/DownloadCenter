//! Text with variables in braces, as plugin files have it:
//! `https://example.org/?q={query}`.

/// The text between the variables, and the variables. A name is everything
/// between the braces; there is no way to write a brace itself, and they
/// cannot be put into each other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Template<V = String>(Vec<Part<V>>);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part<V> {
    Text(String),
    Variable(V),
}

impl Template {
    pub(crate) fn parse(mut text: &str) -> Option<Template> {
        let mut parts = Vec::new();
        while !text.is_empty() {
            let (before, rest) = match text.split_once('{') {
                Some((before, rest)) => (before, Some(rest)),
                None => (text, None),
            };
            if before.contains('}') {
                return None;
            }
            if !before.is_empty() {
                parts.push(Part::Text(before.to_owned()));
            }
            let Some(rest) = rest else { break };
            let (name, rest) = rest.split_once('}')?;
            if name.is_empty() || name.contains('{') {
                return None;
            }
            parts.push(Part::Variable(name.to_owned()));
            text = rest;
        }
        Some(Template(parts))
    }
}

impl<V> Template<V> {
    pub(crate) fn variables(&self) -> impl Iterator<Item = &V> {
        self.0.iter().filter_map(|part| match part {
            Part::Text(_) => None,
            Part::Variable(variable) => Some(variable),
        })
    }

    /// The same text with other variables.
    pub(crate) fn map<W>(self, mut change: impl FnMut(V) -> W) -> Template<W> {
        let parts = self.0.into_iter().map(|part| match part {
            Part::Text(text) => Part::Text(text),
            Part::Variable(variable) => Part::Variable(change(variable)),
        });
        Template(parts.collect())
    }

    /// Puts a value in the place of every variable.
    pub(crate) fn fill(&self, mut value: impl FnMut(&V) -> String) -> String {
        let mut out = String::new();
        for part in &self.0 {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Variable(variable) => out.push_str(&value(variable)),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Template;

    #[test]
    fn braces_have_to_fit() {
        for wrong in ["{", "}", "a}b{", "{}", "{a{b}}", "x{a", "{a}}", "{{a}}"] {
            assert_eq!(Template::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn variables_are_replaced() {
        for (text, filled) in [
            ("", ""),
            ("plain", "plain"),
            ("{a}", "<a>"),
            ("x{a}{b c}y", "x<a><b c>y"),
        ] {
            let template = Template::parse(text).unwrap();
            assert_eq!(template.fill(|name| format!("<{name}>")), filled);
        }
    }
}
