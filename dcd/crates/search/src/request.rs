//! The request a search sends to a source.

use dcd_compat::url::{Part, Query, Url, escape};

use crate::category::Category;
use crate::check::MAX_URL;
use crate::error::Invalid;
use crate::hit::MAX_RESULTS;
use crate::messages;
use crate::plugin::{Kind, Plugin, Values};

/// The address and the headers of the source's own. Both can have a key in
/// them.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Call {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

impl Plugin {
    /// What to ask the source for these words; `None` when nothing is left of
    /// them that it could look for. Values in the address are escaped.
    pub(crate) fn call(
        &self,
        keyword: &str,
        category: Option<Category>,
        values: &Values,
    ) -> Result<Option<Call>, Invalid> {
        let value = |id: &str| values.get(id).map(String::as_str).unwrap_or_default();
        let strip = self.file().request.as_ref().map(|r| r.strip.as_str());
        let keyword = keyword.replace(|c| strip.is_some_and(|strip| strip.contains(c)), " ");
        let keyword = Vec::from_iter(keyword.split_whitespace()).join(" ");

        let Some(declared) = self.declared() else {
            if self.kind() != Kind::Torznab {
                return Ok(None);
            }
            let url = torznab_server(value("url"))?;
            let url = torznab_call(url, &keyword, category, value("apikey"));
            return Ok((!keyword.is_empty()).then_some(url));
        };
        // In the path of an address the dots would lead to another one
        let is_nothing = matches!(&*keyword, "" | "." | "..");
        if is_nothing && !self.is_local() {
            return Ok(None);
        }
        let of_category = category.and_then(|c| self.categories().get(c.name()));
        let setting = |name: &str| value(name.strip_prefix("setting:").unwrap_or(name));
        let mut leads_elsewhere = false;
        let mut fitting = |text: &str| {
            leads_elsewhere |= matches!(text, "." | "..");
            escape(text, Part::Query)
        };
        let url = declared.url.fill(|name| match name.as_str() {
            "query" => escape(&keyword, Part::Query),
            "limit" => MAX_RESULTS.to_string(),
            "page" => "1".to_owned(),
            "category" => fitting(of_category.map_or("", String::as_str)),
            name => fitting(setting(name)),
        });
        if leads_elsewhere {
            return Ok(None);
        }
        let headers = declared.headers.iter();
        let headers = headers.map(|(name, template)| {
            let value = template.fill(|name| setting(name).to_owned());
            (name.clone(), value)
        });
        Ok(Some(Call {
            url,
            headers: headers.collect(),
        }))
    }
}

/// The address of a Torznab server as the administrator has written it. The
/// address is no secret and is shown, so there cannot be a key in it.
pub(crate) fn torznab_server(text: &str) -> Result<Url, Invalid> {
    let bad = || Invalid::new(messages::BAD_SERVER);
    let url = Url::parse(text.trim()).map_err(|_| bad())?;
    if !matches!(url.scheme.as_str(), "http" | "https")
        || url.hostname().is_empty()
        || !url.opaque.is_empty()
        || url.user.is_some()
        || !url.fragment().is_empty()
        || text.len() > MAX_URL
    {
        return Err(bad());
    }
    let is_key = |name: &[u8]| name.eq_ignore_ascii_case(b"apikey");
    if url.query().iter().any(|(name, _)| is_key(name)) {
        return Err(Invalid::new(messages::KEY_IN_ADDRESS));
    }
    Ok(url)
}

/// What the address has behind its `?` already is kept, unless it is one of
/// the names of a search.
fn torznab_call(mut url: Url, keyword: &str, category: Option<Category>, key: &str) -> Call {
    let limit = MAX_RESULTS.to_string();
    let mut ours = vec![("t", "search"), ("q", keyword), ("limit", &limit)];
    if !key.is_empty() {
        ours.push(("apikey", key));
    }
    ours.extend(category.map(|category| ("cat", category.torznab())));
    let mut query = Query::default();
    for (name, value) in url.query().iter() {
        let replaced = [&b"t"[..], b"q", b"limit", b"cat"].contains(&name);
        if !replaced {
            query.add(name, value);
        }
    }
    for (name, value) in ours {
        query.add(name, value);
    }
    url.raw_query = query.encode().into_bytes();
    Call {
        url: url.to_string(),
        headers: Vec::new(),
    }
}
