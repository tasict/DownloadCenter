//! The requests of a task: to the server and, through redirects, to whatever
//! server really has the file.

use std::net::IpAddr;

use dcd_compat::text::lossy;
use dcd_compat::url::Url;
use dcd_engine::code;
use dcd_net::ProxyKind;

use crate::answer::{Info, as_asked, content_range, http_date, is_page, response_name, url_name};
use crate::failure::{Failure, Remedy};
use crate::hosts::Host;
use crate::issuers::MAX_LEVELS;
use crate::redirect::{self, MAX_REDIRECTS};
use crate::route::Route;
use crate::session::Transfer;
use crate::task::Task;
use crate::wire::{Ask, Connect, Head, Login, Span};

pub(crate) fn scheme(url: &str) -> String {
    url.split("://").next().unwrap_or_default().to_lowercase()
}

pub(crate) fn is_http(url: &str) -> bool {
    matches!(scheme(url).as_str(), "http" | "https")
}

pub(crate) fn is_ssh(url: &str) -> bool {
    matches!(scheme(url).as_str(), "sftp" | "scp")
}

impl Task {
    /// Asks what the file is. For HTTP, and for SCP, which knows no ranges, the
    /// answer goes on with the file from its beginning.
    pub(crate) async fn probe(&self) -> Result<(Option<Transfer>, Info), Failure> {
        let url = self.url();
        match scheme(url).as_str() {
            "http" | "https" => {
                let (transfer, info) = self.whole().await?;
                Ok((Some(transfer), info))
            }
            "scp" => {
                let transfer = self.send(None, false, "").await?;
                let info = Info {
                    name: url_name(url),
                    size: transfer.head.length,
                    ..Info::default()
                };
                Ok((Some(transfer), info))
            }
            _ => {
                let head = self.send(None, true, "").await?.head;
                let mut info = Info {
                    name: url_name(url),
                    size: head.length,
                    ..Info::default()
                };
                // libcurl says the size and the date of an FTP file in lines
                // that look like headers
                if let Ok(size) = head.header("Content-Length").parse() {
                    info.size = Some(size);
                }
                head.header("Last-Modified").clone_into(&mut info.modified);
                if info.modified.is_empty()
                    && let Some(time) = head.time.filter(|time| *time > 0)
                {
                    info.modified = http_date(time);
                }
                // Nearly every server can start in the middle of a file. One
                // that cannot answers with an error, and the file is begun again
                // without
                info.ranges = info.size.is_some_and(|n| n > 0);
                Ok((None, info))
            }
        }
    }

    /// The whole file over HTTP, from a server that may or may not send parts.
    async fn whole(&self) -> Result<(Transfer, Info), Failure> {
        let all = Span { from: 0, to: None };
        let transfer = self.send(Some(all), false, "").await?;
        let head = &transfer.head;
        self.check_head(head)?;
        let mut info = Info {
            name: response_name(head, &as_asked(&transfer.url)),
            size: head.length,
            ranges: head.header("Accept-Ranges").eq_ignore_ascii_case("bytes"),
            etag: head.header("ETag").to_owned(),
            modified: head.header("Last-Modified").to_owned(),
        };
        if let Some((start, total)) = content_range(head) {
            if start != 0 {
                // Another part than the one asked for
                return Err(changed_size());
            }
            info.size = total.try_into().ok();
            info.ranges = total > 0;
        }
        Ok((transfer, info))
    }

    /// Fetches the part from `from` to before `to` of the file that is known
    /// already.
    pub(crate) async fn part(&self, from: u64, to: Option<u64>) -> Result<Transfer, Failure> {
        let (known, size, ranges) = self.expected();
        if !ranges {
            return self.again(&known, size).await;
        }
        let range = Some(Span { from, to });
        if !is_http(self.url()) {
            let range = range.filter(|_| from > 0 || to.is_some());
            return self.send(range, false, "").await;
        }
        let validator = known.validator();
        let transfer = self.send(range, false, validator).await?;
        let head = &transfer.head;
        if head.status == 416 {
            return Err(Failure::start_over(code::BAD_RESPONSE, "status=416", false));
        }
        self.check_head(head)?;
        let Some((start, total)) = content_range(head) else {
            // With a condition this means that the file is another one now,
            // without that the server sends no parts
            return Err(Failure::start_over(
                code::NO_RESUME,
                "the server sent the whole file",
                validator.is_empty(),
            ));
        };
        let same = |n: i64, expected: Option<u64>| u64::try_from(n).ok() == expected;
        if !same(start, Some(from)) || total > 0 && !same(total, size) {
            return Err(changed_size());
        }
        Ok(transfer)
    }

    /// Fetches the file again from its beginning, because its server sends no
    /// parts and the connection broke. It has to be the same file.
    async fn again(&self, known: &Info, size: Option<u64>) -> Result<Transfer, Failure> {
        if !is_http(self.url()) {
            let transfer = self.send(None, false, "").await?;
            let now = transfer.head.length;
            return if now.is_some() && size.is_some() && now != size {
                Err(changed_size())
            } else {
                Ok(transfer)
            };
        }
        let (transfer, info) = self.whole().await?;
        // While the size was not known, a stream that broke says nothing
        // about it
        if info.size != size || info.etag != known.etag || info.modified != known.modified {
            return Err(changed_size());
        }
        Ok(transfer)
    }

    fn check_head(&self, head: &Head) -> Result<(), Failure> {
        if !matches!(head.status, 200 | 206) {
            return Err(if head.status < 400 {
                Failure::new(code::BAD_RESPONSE, format!("status={}", head.status))
            } else {
                Failure::status(head.status)
            });
        }
        // Where an address never leads to a page, a page is an error message
        // (a quota, a sign-in page), and it would replace the file
        if self.add.no_pages && is_page(head.header("Content-Type")) {
            return Err(Failure::new(
                code::BAD_RESPONSE,
                "the server sent a web page instead of the file",
            ));
        }
        Ok(())
    }

    /// Sends a request and follows its redirects.
    async fn send(
        &self,
        range: Option<Span>,
        head: bool,
        validator: &str,
    ) -> Result<Transfer, Failure> {
        let add = &self.add;
        let mut ask = Ask::new(self.url());
        ask.range = range;
        ask.head = head;
        ask.skip_cert_check = add.skip_cert_check;
        let http = is_http(&ask.url);
        if http {
            // One with a line break in it would be several
            let is_line = |line: &&String| !line.contains(['\r', '\n', '\0']);
            ask.headers = add.headers.iter().filter(is_line).cloned().collect();
            // Compression would change what a range means
            ask.headers.push("Accept-Encoding: identity".to_owned());
            if !validator.is_empty() {
                ask.headers.push(format!("If-Range: {validator}"));
            }
        }
        let login = |user: String, password: String| Some(Login { user, password });
        if !add.user.is_empty() {
            ask.login = login(add.user.clone(), add.password.clone());
        } else if let Some(user) = Url::parse(&ask.url).ok().and_then(|url| url.user)
            && !user.name.is_empty()
        {
            let password = user.password.unwrap_or_default();
            ask.login = login(
                lossy(&user.name).into_owned(),
                lossy(&password).into_owned(),
            );
        }

        let (terms, router) = (&self.terms, &self.tools.router);
        // No name is looked up while nobody could use the answer
        let _work = self.tools.sidecar.ready(&self.share).await?;
        let mut route = router.first(terms, add.guard, &add.proxy, &ask.url).await?;
        let mut hops = 0;
        loop {
            let transfer = self.exchange(&ask, &route).await?;
            let location = transfer.head.header("Location");
            if !http || !redirect::is_redirect(transfer.head.status) || location.is_empty() {
                return Ok(transfer);
            }
            if hops >= MAX_REDIRECTS {
                return Err(Failure::new(
                    code::REDIRECTS,
                    "Maximum (10) redirects followed",
                ));
            }
            hops += 1;
            let next = redirect::target(&ask.url, location)?;
            // It ends before the next one begins
            drop(transfer);
            if !redirect::same_origin(&ask.url, &next) {
                redirect::keep_safe(&mut ask.headers);
                ask.login = None;
            }
            ask.url = next;
            route = router.next(terms, add.guard, route.proxy, &ask.url).await?;
        }
    }

    /// Sends one request on its way. A proxy is given the address that was
    /// checked in place of the name: it could find another one for the name.
    async fn exchange(&self, ask: &Ask, route: &Route) -> Result<Transfer, Failure> {
        let mut ask = Ask {
            guard: route.guard,
            proxy: route.proxy.as_ref().map(|p| p.url()),
            ..ask.clone()
        };
        let kind = route.proxy.as_ref().map(|p| p.kind());
        let Some(address) = route.addresses.first() else {
            return self.completing_chains(&ask, route).await;
        };
        if kind != Some(ProxyKind::Http) {
            let addresses = route.addresses.iter().map(IpAddr::to_string);
            ask.connect = Connect::Addresses(addresses.collect());
            return self.completing_chains(&ask, route).await;
        }
        let url = Url::parse(&ask.url).map_err(|_| Failure::new(code::UNKNOWN, "bad URL"))?;
        let scheme = url.scheme.as_str();
        let port = match (url.port(), scheme) {
            ("", "https") => "443".to_owned(),
            ("", "ftp") => "21".to_owned(),
            ("", "ftps") => "990".to_owned(),
            ("", "sftp" | "scp") => "22".to_owned(),
            ("", _) => "80".to_owned(),
            (port, _) => port.to_owned(),
        };
        // A proxy fetches FTP itself: the second connection FTP makes goes to
        // ports for which hardly any proxy opens a tunnel
        if scheme != "ftp" && !(scheme == "http" && self.refuses_tunnels()) {
            ask.connect = Connect::Tunnel(join(address, &port));
            match self.completing_chains(&ask, route).await {
                Err(e)
                    if scheme == "http"
                        && matches!(e.remedy.as_deref(), Some(Remedy::NoTunnel)) =>
                {
                    self.note_no_tunnels();
                }
                result => return result,
            }
        }
        // Many proxies open tunnels to port 443 only. What is not encrypted
        // they fetch themselves, from the address in place of the name
        ask.connect = Connect::Any;
        let mut plain = url;
        let host = std::mem::take(&mut plain.host);
        let named = |line: &String| {
            line.split_once(':')
                .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("host"))
        };
        if plain.scheme == "http" && !ask.headers.iter().any(named) {
            ask.headers.push(format!("Host: {}", lossy(&host)));
        }
        plain.host = join(address, &port).into_bytes();
        ask.url = lossy(&plain.to_bytes()).into_owned();
        self.completing_chains(&ask, route).await
    }

    /// Hands a request to dc-dl. When the certificate of the server cannot be
    /// verified because it did not send the one of its issuer, that one is
    /// fetched and the request sent again.
    async fn completing_chains(&self, ask: &Ask, route: &Route) -> Result<Transfer, Failure> {
        if ask.skip_cert_check || is_ssh(&ask.url) {
            return self.hand_over(ask).await;
        }
        let host = Url::parse(&ask.url)
            .map(|url| url.hostname().into_owned())
            .unwrap_or_default();
        if host.is_empty() {
            return self.hand_over(ask).await;
        }
        let issuers = &self.tools.issuers;
        let mut ask = ask.clone();
        let mut asked: Vec<String> = Vec::new();
        loop {
            ask.chain = issuers.for_host(&host);
            let failure = match self.hand_over(&ask).await {
                Err(e) if asked.len() < MAX_LEVELS => e,
                result => return result,
            };
            let Some(Remedy::Issuer(missing)) = failure.remedy.as_deref() else {
                return Err(failure);
            };
            if asked.contains(&missing.cert)
                || !issuers.complete(&host, missing, route.proxy.as_ref()).await
            {
                return Err(failure);
            }
            asked.push(missing.cert.clone());
            self.note_chain(&host);
        }
    }

    /// Hands a request to dc-dl, for SFTP and SCP with the keys the server may
    /// show. When none is known, the one it showed is trusted from now on, and
    /// the request sent again: nothing but the key was exchanged.
    async fn hand_over(&self, ask: &Ask) -> Result<Transfer, Failure> {
        let (sidecar, share) = (&self.tools.sidecar, &self.share);
        if !is_ssh(&ask.url) {
            return sidecar.transfer(ask, share).await;
        }
        let bad = || Failure::new(code::UNKNOWN, "bad URL");
        let host = Host::of(&ask.url).ok_or_else(bad)?;
        let hosts = &self.tools.hosts;
        let mut ask = ask.clone();
        ask.host_keys = hosts.keys(&host).await;
        let failure = match sidecar.transfer(&ask, share).await {
            Err(failure) => failure,
            done => return done,
        };
        let keys = match failure.remedy.as_deref() {
            Some(Remedy::Key(shown)) => hosts.learn(&host, shown).await,
            Some(Remedy::NoHandshake) if !ask.host_keys.is_empty() => {
                self.keys_still_there(&ask, &failure).await?
            }
            _ => return Err(failure),
        };
        if keys == ask.host_keys {
            return Err(failure);
        }
        ask.host_keys = keys;
        sidecar.transfer(&ask, share).await
    }

    /// Those of the known keys that the server still has. dc-dl asks for the type
    /// of the first one only, so a server without that does not even show
    /// another. It does when it hears of none; then dc-dl ends the connection.
    async fn keys_still_there(&self, ask: &Ask, failure: &Failure) -> Result<Vec<String>, Failure> {
        let mut any = ask.clone();
        any.host_keys = Vec::new();
        let shown = match self.tools.sidecar.transfer(&any, &self.share).await {
            Err(other) => match other.remedy.as_deref() {
                Some(Remedy::Key(shown)) => shown.line(),
                // It was not about the key
                _ => return Err(failure.clone()),
            },
            Ok(_) => return Err(failure.clone()),
        };
        match ask.host_keys.contains(&shown) {
            true => Ok(vec![shown]),
            false => Err(Failure::changed_key()),
        }
    }
}

fn changed_size() -> Failure {
    Failure::start_over(code::NO_RESUME, "the file size changed", false)
}

fn join(address: &IpAddr, port: &str) -> String {
    match address {
        IpAddr::V4(ip) => format!("{ip}:{port}"),
        IpAddr::V6(ip) => format!("[{ip}]:{port}"),
    }
}
