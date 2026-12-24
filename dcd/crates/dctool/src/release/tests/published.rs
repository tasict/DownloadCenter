use std::io::{self, Read};
use std::path::Path;

use dcd_net::{Caller, Purpose, Request};
use dcd_release::{PublicKey, Release, check_release};

use super::super::github::{connect, send};

/// What `dctool release verify` would say about every release there is. This
/// reads more than a gigabyte from GitHub, so it only runs when it is asked for.
#[test]
#[ignore = "downloads all releases"]
fn published_releases() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let key = std::fs::read(root.join("tools/release-key.pub")).unwrap();
    let key = PublicKey::parse(&key).unwrap();
    let (runtime, net) = connect().unwrap();
    let get = |url: &str, limit: u64| {
        let request = Request::get(url, Caller::System, Purpose::Project).unwrap();
        let request = request.header("User-Agent", "dctool").unwrap().limit(limit);
        let request = request.timeout(std::time::Duration::from_secs(600));
        runtime.block_on(async {
            let answer = send(&net, request).await.unwrap();
            assert!(answer.status.is_success(), "{url}: {}", answer.status);
            answer.bytes().await.unwrap()
        })
    };
    let list = "https://api.github.com/repos/tasict/DownloadCenter/releases?per_page=100";
    let releases: Vec<Release> = serde_json::from_slice(&get(list, 8 << 20)).unwrap();
    assert!(releases.len() >= 21);
    for release in releases {
        let version = release.tag_name.strip_prefix('v').unwrap();
        let checked = check_release(&release, version, &key, &mut |asset| {
            let content = get(&asset.browser_download_url, 256 << 20);
            Ok(Box::new(io::Cursor::new(content)) as Box<dyn Read>)
        });
        println!(
            "{version}: {} files, key {}",
            checked.unwrap().len(),
            key.id()
        );
    }
}
