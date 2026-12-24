//! The request that adds a task to its engine.

use dcd_engine::{Add, Folder};

use crate::plan::lower;
use crate::priority::by_index;
use crate::selection::union;
use crate::state::Kind;
use crate::task::Task;

/// What the request needs besides the task. The folder of the task has been
/// prepared ([`Job::Prepare`](crate::Job::Prepare)).
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    /// The owner is an administrator.
    pub admin: bool,
    /// The content of its `.torrent` file; empty when there is none.
    pub torrent: Vec<u8>,
    /// When seeding ends: the ratio, and the time in minutes.
    pub seeding: (f64, i64),
    pub max_peers: i64,
    /// The upload limit of each torrent, in KiB per second.
    pub torrent_up: i64,
    /// The login for the site, from the accounts or typed in.
    pub login: Option<(String, String)>,
    /// The URL of the proxy, empty for a direct connection.
    pub proxy: String,
    /// The private folder of a torrent.
    pub folder: Option<Folder>,
}

impl Task {
    /// Whether the data is at its destination, and the engine seeds a copy: it
    /// was handed over, or taken over when the task was added.
    pub fn has_arrived(&self) -> bool {
        self.kind == Kind::Bt
            && !self.data_path.is_empty()
            && (self.finished_at > 0 || self.options.adopted)
    }

    /// The request for its engine. The error is the text for the user.
    pub fn request(&self, inputs: Inputs) -> Result<Add, String> {
        match self.kind {
            Kind::Bt => self.torrent_request(inputs),
            Kind::Http | Kind::Ftp => Ok(self.url_request(inputs)),
        }
    }

    /// Whether the engine refuses the addresses of the NAS itself: for regular
    /// users, for what a program added, and when the names of trackers come
    /// from strangers or a program: only the engine sees where a name leads at
    /// the moment it is used.
    pub fn is_guarded(&self, admin: bool) -> bool {
        let options = &self.options;
        let has_own_only =
            options.public_trackers.is_empty() && options.guarded_trackers.is_empty();
        !admin || options.guarded || !has_own_only
    }

    /// The trackers it was given besides its own: those the engine may ask
    /// wherever they are, unless the torrent has a guard, and those it may not.
    pub(crate) fn given_trackers(&self) -> (Vec<String>, Vec<String>) {
        let options = &self.options;
        let all = union([&options.trackers[..], &options.public_trackers]);
        all.into_iter()
            .partition(|tracker| !options.guarded_trackers.contains(tracker))
    }

    fn torrent_request(&self, inputs: Inputs) -> Result<Add, String> {
        let options = &self.options;
        let magnet = match self.magnet_link() {
            _ if !inputs.torrent.is_empty() => String::new(),
            _ if self.is_magnet() => self.source.clone(),
            Some(link) => link.to_owned(),
            None => return Err("The .torrent file of this task cannot be found".to_owned()),
        };
        Ok(Add {
            hash: self.hash.clone(),
            torrent: inputs.torrent,
            magnet,
            folder: inputs.folder,
            select: (!options.select.is_empty()).then(|| options.select.clone()),
            priorities: by_index(&options.priorities),
            check: options.check,
            // The others follow: a request says it of the torrent only
            trackers: self.given_trackers().0,
            max_down: options.max_down,
            max_up: lower(options.max_up, inputs.torrent_up.saturating_mul(1024)),
            seed_ratio: inputs.seeding.0,
            seed_time: inputs.seeding.1,
            max_peers: inputs.max_peers,
            sequential: options.sequential,
            guard: self.is_guarded(inputs.admin),
            // The data has to be checked against it, or nothing says it fits
            official_resume: if options.check {
                options.resume_file.clone()
            } else {
                String::new()
            },
            ..Add::default()
        })
    }

    fn url_request(&self, inputs: Inputs) -> Add {
        let options = &self.options;
        let mut headers = options.headers.clone();
        let (url, login) = if options.hoster.is_empty() {
            (&self.source, inputs.login.unwrap_or_default())
        } else {
            headers.extend_from_slice(&options.direct_headers);
            (&options.direct, Default::default())
        };
        Add {
            hash: self.hash.clone(),
            urls: vec![url.clone()],
            dir: self.work_dir.clone(),
            out: options.out.clone(),
            headers,
            user: login.0,
            password: login.1,
            max_down: options.max_down,
            max_up: options.max_up,
            proxy: inputs.proxy,
            guard: self.is_guarded(inputs.admin),
            no_pages: !options.hoster.is_empty() && options.no_pages,
            skip_cert_check: options.skip_cert_check,
            ..Add::default()
        }
    }
}
