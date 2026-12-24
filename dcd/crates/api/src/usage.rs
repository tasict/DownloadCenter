//! Names for the usage statistics. Every name is made of the code's own words;
//! what is in a request only picks one of them.

use dcd_auth::Token;

/// The sets of permissions the page offers for a token, as in `PRESETS` of
/// `shared/web/js/settings-more.js`.
const PRESETS: [(&str, &[&str]); 3] = [
    ("read", &["tasks:read", "stats:read", "events:read"]),
    (
        "add",
        &["tasks:read", "tasks:add", "stats:read", "events:read"],
    ),
    (
        "full",
        &[
            "tasks:read",
            "tasks:add",
            "tasks:control",
            "tasks:remove",
            "stats:read",
            "events:read",
        ],
    ),
];

/// What a token gets when nothing else is said.
const USUAL_RATE: i64 = 120;
const DAY: i64 = 86_400;

/// The name of a route: `GET /tasks/{id}/files` is `api_get_tasks_id_files`.
pub(crate) fn of_route(method: &str, path: &str) -> String {
    let pattern = format!("{method} {path}").to_ascii_lowercase();
    let words = pattern
        .split(|c: char| !matches!(c, 'a'..='z' | '0'..='9' | '{' | '}'))
        .map(|word| word.replace(['{', '}'], ""))
        .filter(|word| !word.is_empty());
    let name = Vec::from_iter(words).join("_");
    if name.is_empty() || name.len() > 36 {
        "api_other".to_owned()
    } else {
        format!("api_{name}")
    }
}

/// What kind of program sent a request.
pub(crate) fn of_client(agent: &str) -> &'static str {
    let agent = dcd_compat::text::lower(agent);
    let any = |starts: &[&str]| starts.iter().any(|start| agent.starts_with(start));
    match agent.as_str() {
        "" => "none",
        "node" => "node",
        _ if agent.contains("homeassistant") => "homeassistant",
        _ if agent.contains("powershell") => "powershell",
        _ if any(&["mozilla/"]) => "browser",
        _ if any(&["curl/"]) => "curl",
        _ if any(&["wget/"]) => "wget",
        _ if any(&["python", "aiohttp", "httpx"]) => "python",
        _ if any(&["node/", "node-fetch", "undici", "axios/"]) => "node",
        _ if any(&["go-http-client/"]) => "go",
        _ => "other",
    }
}

/// What a new token is like. Never its name or its owner.
pub(crate) fn of_token(token: &Token, admin: bool) -> Vec<String> {
    let mut names = vec![
        "tok_created".to_owned(),
        format!("tok_by_{}", if admin { "admin" } else { "user" }),
        format!("tok_preset_{}", preset(&token.scopes)),
    ];
    for scope in &token.scopes {
        names.push(format!("tok_scope_{}", scope.replace(':', "_")));
    }
    let days = (token.expires_at - token.created_at + DAY / 2) / DAY;
    let expires = match days {
        _ if token.expires_at <= 0 => "never",
        30 => "30",
        90 => "90",
        365 => "365",
        _ => "other",
    };
    names.push(format!("tok_exp_{expires}"));
    let some = |list: &Option<Vec<String>>| list.as_ref().is_some_and(|list| !list.is_empty());
    for (name, is_so) in [
        ("tok_all_tasks", token.tasks == "all"),
        ("tok_folders", some(&token.folders)),
        ("tok_sources", some(&token.sources)),
        ("tok_ip_allow", some(&token.ip_allow)),
        ("tok_rate_custom", token.rate_limit != USUAL_RATE),
    ] {
        if is_so {
            names.push(name.to_owned());
        }
    }
    names
}

fn preset(scopes: &[String]) -> &'static str {
    let sorted = |scopes: &mut dyn Iterator<Item = &str>| {
        let mut scopes = Vec::from_iter(scopes.map(str::to_owned));
        scopes.sort();
        scopes
    };
    let given = sorted(&mut scopes.iter().map(String::as_str));
    PRESETS
        .iter()
        .find(|(_, scopes)| sorted(&mut scopes.iter().copied()) == given)
        .map_or("custom", |(name, _)| name)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::vectors;

    fn list(value: &Value) -> Option<Vec<String>> {
        let list = value.as_array()?;
        Some(
            list.iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect(),
        )
    }

    #[test]
    fn names_are_those_of_1_x() {
        for case in vectors::cases("usage-names") {
            let input = &case.input;
            let output = case.output.unwrap();
            if let Some(route) = input.get("route") {
                let (method, path) = route.as_str().unwrap().split_once(' ').unwrap_or_default();
                assert_eq!(of_route(method, path), output, "{}", case.name);
            } else if let Some(agent) = input.get("user_agent") {
                assert_eq!(of_client(agent.as_str().unwrap()), output, "{}", case.name);
            } else {
                let given = &input["token"];
                let number = |name: &str| given[name].as_i64().unwrap();
                let mut token = Token::default();
                token.created_at = number("created");
                token.expires_at = number("expires_at");
                token.rate_limit = number("rate_limit");
                token.tasks = given["tasks"].as_str().unwrap().to_owned();
                token.scopes = list(&given["scopes"]).unwrap_or_default();
                token.folders = list(&given["folders"]);
                token.sources = list(&given["sources"]);
                token.ip_allow = list(&given["ip_allow"]);
                let mut names = of_token(&token, input["admin"].as_bool().unwrap());
                names.sort();
                assert_eq!(
                    names,
                    list(&output["sorted_keys"]).unwrap(),
                    "{}",
                    case.name
                );
                assert_eq!(preset(&token.scopes), output["preset"], "{}", case.name);
            }
        }
    }

    /// The page says which sets there are.
    #[test]
    fn presets_are_those_of_the_page() {
        let page = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../shared/web/js/settings-more.js"
        );
        let page = std::fs::read_to_string(page).unwrap();
        let start = page.find("var PRESETS = {").unwrap();
        let presets = &page[start..start + page[start..].find("};").unwrap()];
        for (name, scopes) in PRESETS {
            let start = presets
                .find(&format!("{name}:["))
                .unwrap_or_else(|| panic!("no {name} in the page"));
            let list = &presets[start..start + presets[start..].find(']').unwrap()];
            let list: Vec<&str> = list.split('\'').skip(1).step_by(2).collect();
            assert_eq!(list, scopes, "{name}");
        }
    }
}
