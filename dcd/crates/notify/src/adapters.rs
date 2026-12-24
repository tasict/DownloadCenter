//! Services an administrator described: one request for each message, filled in
//! from a manifest. Nothing in a manifest is run.

use std::collections::{BTreeMap, HashSet};

use dcd_compat::json::{Any, AnyRef, decode, string};
use dcd_compat::text::lower;
use dcd_store::AdapterRow;
use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use crate::escape::is_web_address;
use crate::outgoing::{Config, Failure, Outgoing};
use crate::services::{Field, FieldKind, built_in};
use crate::template::Vars;

/// As it is kept in the database.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Adapter {
    #[serde(rename = "adapter")]
    pub id: String,
    pub title: String,
    pub request: Template,
    /// `None` when there are none.
    pub fields: Option<Vec<Field<String>>>,
}

/// The request, with placeholders in it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Template {
    pub method: String,
    url: String,
    headers: Option<BTreeMap<String, String>>,
    /// A text is sent as it is, anything else as JSON.
    body: Value,
}

#[derive(Default)]
struct Manifest {
    adapter: String,
    title: String,
    fields: Vec<ManifestField>,
    request: ManifestRequest,
}

#[derive(Default)]
struct ManifestField {
    key: String,
    label: String,
    kind: String,
    secret: bool,
    required: Option<bool>,
    help: String,
}

#[derive(Default)]
struct ManifestRequest {
    method: String,
    url: String,
    headers: Option<BTreeMap<String, String>>,
    body: Any,
}

dcd_compat::json_fields!(Manifest {
    adapter,
    title,
    fields,
    request
});
dcd_compat::json_fields!(ManifestField { key, label, kind => "type", secret, required, help });
dcd_compat::json_fields!(ManifestRequest {
    method,
    url,
    headers,
    body
});

impl Adapter {
    /// What a channel says whose adapter is not there any more.
    pub const GONE: &str = "This adapter has been removed";

    /// Reads and checks a manifest. The error is for the administrator.
    pub fn parse(manifest: &[u8]) -> Result<Adapter, String> {
        const NOT_JSON: &str = "The manifest is not valid JSON";
        let mut given = Manifest::default();
        decode(manifest, &mut given).map_err(|_| NOT_JSON)?;
        if !is_name(&given.adapter) {
            return Err("Adapter names can only use lowercase letters, digits, - and _".into());
        }
        if built_in(&given.adapter).is_some() {
            return Err("The adapter name duplicates a built-in service".into());
        }
        let title = given.title.trim();
        if title.is_empty() {
            return Err("title is missing".into());
        }
        Ok(Adapter {
            title: title.to_owned(),
            fields: read_fields(given.fields)?,
            request: Template {
                body: value(given.request.body.value(), 0).ok_or(NOT_JSON)?,
                ..read_request(given.request)?
            },
            id: given.adapter,
        })
    }

    pub fn from_row(row: &AdapterRow) -> Option<Adapter> {
        serde_json::from_str(&row.manifest).ok()
    }

    pub fn row(&self, created_at: i64) -> serde_json::Result<AdapterRow> {
        Ok(AdapterRow {
            id: self.id.clone(),
            title: self.title.clone(),
            manifest: string(self)?,
            created_at,
        })
    }

    pub fn fields(&self) -> &[Field<String>] {
        self.fields.as_deref().unwrap_or_default()
    }

    /// The request for a message.
    pub fn compose(&self, vars: &Vars, config: &Config) -> Result<Outgoing, Failure> {
        let mut vars = vars.clone();
        for (key, value) in config.iter() {
            vars.set(format!("fields.{key}"), value);
        }
        let Template {
            method,
            url,
            headers,
            body,
        } = &self.request;
        let url = vars.fill_url(url);
        if !is_web_address(&url) {
            return Err(Failure::new("Invalid URL format"));
        }
        let method = Method::from_bytes(method.as_bytes()).unwrap_or(Method::POST);
        let body = match body {
            _ if method == Method::GET => None,
            Value::Null => None,
            Value::String(text) => Some(vars.fill(text)),
            body => string(&vars.fill_json(body)).ok(),
        };
        let mut outgoing = Outgoing::new(method, url).named();
        if let Some(body) = body {
            outgoing = outgoing
                .body(body)
                .header("Content-Type", "application/json");
        }
        for (name, value) in headers.iter().flatten() {
            outgoing = outgoing.header(name, vars.fill_header(value));
        }
        Ok(outgoing)
    }
}

fn is_name(id: &str) -> bool {
    let letter = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=32).contains(&id.len())
        && letter(id.as_bytes()[0])
        && id.bytes().all(|c| letter(c) || matches!(c, b'-' | b'_'))
}

fn read_fields(given: Vec<ManifestField>) -> Result<Option<Vec<Field<String>>>, String> {
    let mut seen = HashSet::new();
    let mut fields = Vec::with_capacity(given.len());
    for field in given {
        let letter = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_';
        let is_key = (1..=32).contains(&field.key.len()) && field.key.bytes().all(letter);
        if !is_key || !seen.insert(field.key.clone()) {
            return Err(format!("Invalid field name: {}", field.key));
        }
        let kind = match field.kind.as_str() {
            _ if field.secret => FieldKind::Secret,
            "url" => FieldKind::Url,
            "number" => FieldKind::Number,
            _ => FieldKind::Text,
        };
        fields.push(Field {
            label: if field.label.is_empty() {
                field.key.clone()
            } else {
                field.label
            },
            key: field.key,
            kind,
            required: field.required.unwrap_or(true),
            help: field.help,
            default: String::new(),
        });
    }
    Ok((!fields.is_empty()).then_some(fields))
}

/// All but the body.
fn read_request(given: ManifestRequest) -> Result<Template, String> {
    let method = match given.method.trim().to_uppercase() {
        method if method.is_empty() => "POST".to_owned(),
        method => method,
    };
    if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH") {
        return Err("request.method must be GET, POST, PUT or PATCH".into());
    }
    if given.url.is_empty() {
        return Err("request.url is missing".into());
    }
    let starts = ["{{fields.", "https://", "http://"];
    if !starts.iter().any(|start| given.url.starts_with(start)) {
        return Err("request.url must start with http(s):// or {{fields.…}}".into());
    }
    for name in given.headers.iter().flatten().map(|(name, _)| name) {
        let is_ours = matches!(&*lower(name), "host" | "content-length");
        if is_ours || name.contains(['\r', '\n', ':']) {
            return Err(format!("This header cannot be set: {name}"));
        }
    }
    Ok(Template {
        method,
        url: given.url,
        headers: given.headers,
        body: Value::Null,
    })
}

/// `None` when it cannot be read from the database again: it is nested too deep,
/// or a number is too large.
fn value(given: AnyRef<'_>, depth: usize) -> Option<Value> {
    const DEEPEST: usize = 100;
    if depth > DEEPEST {
        return None;
    }
    if let Some(items) = given.items() {
        let items = items.map(|item| value(item, depth + 1));
        return items.collect::<Option<Vec<_>>>().map(Value::Array);
    }
    if let Some(members) = given.members() {
        let members = members.map(|(name, item)| Some((name.into(), value(item, depth + 1)?)));
        return members.collect::<Option<Map<_, _>>>().map(Value::Object);
    }
    if let Some(text) = given.as_str() {
        return Some(Value::String(text.into_owned()));
    }
    if let Some(number) = given.as_f64() {
        return Number::from_f64(number).map(Value::Number);
    }
    Some(given.as_bool().map_or(Value::Null, Value::Bool))
}
