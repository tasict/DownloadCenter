use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::Once;

use dcd_compat::text::trim;
use dcd_logs::log;
use http::HeaderMap;
use ring::rand::{SecureRandom, SystemRandom};

use crate::Address;

/// The file in the data folder with what the NAS's web server sends along to
/// be believed: 32 hexadecimal digits and a line end, for root only.
pub const PROXY_AUTH_FILE: &str = "proxy_auth";

/// What proves that a request came through the NAS's web server. Any program
/// on the NAS can reach the daemon's port, so without it nothing that such a
/// request says about its sender is believed.
#[derive(Default)]
pub struct ProxySecret {
    value: String,
    noticed: Once,
}

impl ProxySecret {
    /// Reads it from the data folder, or makes one when there is none that can
    /// be used.
    pub fn load(data: &Path) -> io::Result<ProxySecret> {
        let path = data.join(PROXY_AUTH_FILE);
        let secret = match ProxySecret::parse(&fs::read(&path).unwrap_or_default()) {
            Some(secret) => secret,
            None => {
                let mut bytes = [0; 16];
                let random = SystemRandom::new().fill(&mut bytes);
                random.map_err(|_| io::Error::other("the system gives no random numbers"))?;
                let value = dcd_compat::encoding::hex(&bytes);
                // Whole or not at all: the web server's settings are made from it
                let new = data.join(format!("{PROXY_AUTH_FILE}.new"));
                let _ = fs::remove_file(&new);
                let mut options = OpenOptions::new();
                let mut file = options
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&new)?;
                file.write_all(format!("{value}\n").as_bytes())?;
                file.sync_all()?;
                fs::rename(&new, &path)?;
                ProxySecret {
                    value,
                    noticed: Once::new(),
                }
            }
        };
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(secret)
    }

    fn parse(file: &[u8]) -> Option<ProxySecret> {
        let value = std::str::from_utf8(trim(file)).ok()?;
        let fine = value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit());
        fine.then(|| ProxySecret {
            value: value.to_owned(),
            noticed: Once::new(),
        })
    }

    /// Whether a request came through the web server.
    pub(crate) fn vouches_for(&self, headers: &HeaderMap) -> bool {
        let said = header(headers, "x-dc-auth");
        !self.value.is_empty() && crate::same_secret(self.value.as_bytes(), said)
    }

    /// Where a request came from.
    pub(crate) fn client(&self, headers: &HeaderMap, peer: SocketAddr) -> Address {
        let remote = header(headers, "x-dc-remote");
        let forwarded = header(headers, "x-forwarded-for");
        let said = if self.vouches_for(headers) {
            // The last one is what our web server added
            let last = forwarded.rsplit(|byte| *byte == b',').next();
            Address::parse(trim(remote)).or_else(|| Address::parse(trim(last.unwrap_or_default())))
        } else {
            if !remote.is_empty() || !forwarded.is_empty() {
                self.noticed.call_once(|| {
                    log!(
                        "api: a request carries proxy headers (X-DC-Remote or X-Forwarded-For) without a valid X-DC-Auth: they are not believed; check that the Apache configuration of Download Center is current"
                    );
                });
            }
            None
        };
        said.unwrap_or_else(|| peer.ip().into())
    }
}

/// The first header of this name, empty when there is none.
pub(crate) fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a [u8] {
    headers.get(name).map_or(b"", |value| value.as_bytes())
}

/// The first cookie of this name whose value may be one.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> &'a [u8] {
    let lines = headers.get_all("cookie").iter();
    let parts = lines.flat_map(|line| line.as_bytes().split(|byte| *byte == b';'));
    let mut values = parts.filter_map(|part| {
        let part = part.trim_ascii();
        let mut both = part.splitn(2, |byte| *byte == b'=');
        let (found, value) = (both.next()?, both.next().unwrap_or_default());
        if found.trim_ascii() != name.as_bytes() {
            return None;
        }
        let quoted = value
            .strip_prefix(b"\"")
            .and_then(|v| v.strip_suffix(b"\""));
        let value = quoted.unwrap_or(value);
        let fine = |b: &u8| matches!(b, b' '..=b'~') && !matches!(b, b'"' | b'\\');
        value.iter().all(fine).then_some(value)
    });
    values.next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;
    use serde_json::json;

    use super::*;

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in list {
            headers.append(*name, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn the_address_of_a_client() {
        let mut requests = 0;
        for case in crate::vectors::cases("client-address") {
            let said = |name: &str| case.input[name].as_str().unwrap_or_default();
            if case.input.get("secret_file").is_some() {
                let secret = ProxySecret::parse(said("secret_file").as_bytes());
                let secret = secret.unwrap_or_default().value;
                assert_eq!(secret, case.output.unwrap(), "{}", case.name);
                continue;
            }
            // Here the other side is always an address
            let Ok(peer) = said("peer").parse() else {
                continue;
            };
            let secret = ProxySecret {
                value: said("secret").into(),
                ..ProxySecret::default()
            };
            let named = [
                ("x-dc-auth", said("x_dc_auth")),
                ("x-dc-remote", said("x_dc_remote")),
                ("x-forwarded-for", said("x_forwarded_for")),
            ];
            let headers = headers(&named);
            let got = json!({
                "address": secret.client(&headers, peer).as_str(),
                "from_proxy": secret.vouches_for(&headers),
            });
            assert_eq!(got, case.output.unwrap(), "{}", case.name);
            requests += 1;
        }
        assert!(requests > 15);
    }

    /// Without a secret nobody is believed, not even who sends none either.
    #[test]
    fn no_secret_vouches_for_nobody() {
        let none = ProxySecret::default();
        let peer = "127.0.0.1:5000".parse().unwrap();
        for auth in ["", "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1"] {
            let headers = headers(&[("x-dc-auth", auth), ("x-dc-remote", "1.2.3.4")]);
            assert!(!none.vouches_for(&headers));
            assert_eq!(none.client(&headers, peer).as_str(), "127.0.0.1");
        }
    }

    #[test]
    fn the_file_is_made_once_and_kept() {
        let folder = std::env::temp_dir().join(format!("dcd-proxy-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join(PROXY_AUTH_FILE);
        let made = ProxySecret::load(&folder).unwrap().value;
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("{made}\n"));
        assert!(made.len() == 32 && made.bytes().all(|b| b.is_ascii_hexdigit()));
        let mode = || fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o600);
        // Kept across starts, and closed to others when it was not
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(ProxySecret::load(&folder).unwrap().value, made);
        assert_eq!(mode(), 0o600);
        // Replaced when it is damaged
        fs::write(&file, "x").unwrap();
        assert_ne!(ProxySecret::load(&folder).unwrap().value, made);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_session_cookie() {
        let value = |lines: &[&str]| {
            let lines: Vec<_> = lines.iter().map(|line| ("cookie", *line)).collect();
            String::from_utf8(cookie(&headers(&lines), "NAS_SID").to_vec()).unwrap()
        };
        assert_eq!(value(&["a=b; NAS_SID=abc; c=d"]), "abc");
        assert_eq!(value(&["a=b", "c=d;NAS_SID=abc"]), "abc");
        assert_eq!(value(&["NAS_SID=\"abc\""]), "abc");
        assert_eq!(value(&["NAS_SID=one; NAS_SID=two"]), "one");
        // One that cannot be a cookie is passed over
        assert_eq!(value(&["NAS_SID=a\"b; NAS_SID=two"]), "two");
        assert_eq!(value(&["NAS_SID=a=b"]), "a=b");
        assert_eq!(value(&["nas_sid=abc; XNAS_SID=x"]), "");
        assert_eq!(value(&["NAS_SID; NAS_SID=abc"]), "");
        assert_eq!(value(&[]), "");
    }
}
