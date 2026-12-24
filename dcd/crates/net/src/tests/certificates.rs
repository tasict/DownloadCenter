//! What is trusted, and what is said about the rest.

use std::process::Command;

use super::pki::*;
use super::world::*;
use crate::{CertificateProblem, ErrorKind, Net, Roots};

pub async fn kind_of(net: &Net, url: &str) -> Result<(), ErrorKind> {
    match net.send(&get(url, OPEN)).await {
        Ok(answer) => {
            assert_eq!(answer.bytes().await.unwrap(), b"hello");
            Ok(())
        }
        Err(e) => Err(e.kind().clone()),
    }
}

#[tokio::test]
async fn certificates_are_checked() {
    let (ca, other) = (Authority::new("ours"), Authority::new("other"));
    let ours = ["public.example", "127.0.0.1"];
    let good = https_server("127.0.0.1:0", ca.server(&ours, VALID)).await;
    let expired = https_server("127.0.0.1:0", ca.server(&ours, EXPIRED)).await;
    let later = https_server("127.0.0.1:0", ca.server(&ours, LATER)).await;
    let foreign = https_server("127.0.0.1:0", other.server(&ours, VALID)).await;
    let local: &[&str] = &["127.0.0.1"];
    let (net, _) = net_with(
        trusting(&ca),
        &[
            ("public.example", local),
            ("else.example", local),
            ("public.example.", local),
        ],
    );
    let url = |host: &str, at: std::net::SocketAddr| format!("https://{host}:{}/", at.port());
    assert_eq!(kind_of(&net, &url("public.example", good)).await, Ok(()));
    assert_eq!(kind_of(&net, &url("PUBLIC.example", good)).await, Ok(()));
    assert_eq!(kind_of(&net, &url("public.example.", good)).await, Ok(()));
    assert_eq!(kind_of(&net, &url("127.0.0.1", good)).await, Ok(()));
    use CertificateProblem as C;
    for (host, at, problem) in [
        ("else.example", good, C::OtherName),
        // The same address in a spelling no certificate has
        ("127.1", good, C::OtherName),
        ("public.example", expired, C::Expired),
        ("public.example", later, C::NotYetValid),
        ("public.example", foreign, C::UnknownIssuer),
    ] {
        let got = kind_of(&net, &url(host, at)).await;
        assert_eq!(got, Err(ErrorKind::Certificate(problem)), "{host}");
    }
    // Not TLS at all
    let plain = Server::start(|mut visit| async move { visit.say(HELLO).await }).await;
    let got = kind_of(&net, &format!("https://127.0.0.1:{}/", plain.at.port())).await;
    assert_eq!(got, Err(ErrorKind::Tls));
}

/// The part of the next test that needs a system store of its own, in a process
/// of its own.
#[tokio::test]
async fn roots_child() {
    let Some(targets) = std::env::var_os("DCD_NET_TARGETS") else {
        return;
    };
    let list = std::env::var_os("DCD_NET_LIST").unwrap();
    let roots = Roots::load(list.as_ref());
    println!("ROOTS {roots}");
    println!("LIST {}", roots.list().map_or(0, <[u8]>::len));
    for target in targets.to_str().unwrap().split_whitespace() {
        let [id, url, proxy, guard] = *target.split('|').collect::<Vec<_>>() else {
            panic!("{target}")
        };
        let (net, _) = net_with(roots.clone(), &[("public.example", &["93.184.216.34"])]);
        if !proxy.is_empty() {
            net.set_proxies(all_through(profile(proxy).unwrap()));
        }
        let caller = if guard == "1" { GUARDED } else { OPEN };
        println!(
            "RESULT {id}={}",
            if net.send(&get(url, caller)).await.is_ok() {
                "ok"
            } else {
                "fail"
            }
        );
    }
}

/// A server is trusted when its authority is in the system's store or in the
/// package's list; without a usable list the system's store counts alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn system_store_and_list() {
    let (list, system, other) = (
        Authority::new("list"),
        Authority::new("system"),
        Authority::new("other"),
    );
    let names = ["public.example", "127.0.0.1"];
    let mut urls = Vec::new();
    for ca in [&list, &system, &other] {
        urls.push(https_server("127.0.0.1:0", ca.server(&names, VALID)).await);
    }
    // One that is trusted itself, and no authority
    let key = Key::new();
    let itself = Says {
        authority: Some(false),
        ..Says::default()
    };
    let itself = itself.by_itself(&key);
    urls.push(https_server("127.0.0.1:0", server(vec![itself.clone()], &key)).await);
    let proxy = Server::http_proxy(Some(urls[0])).await.url("http");
    let targets = format!(
        "list|https://{0}/||0 system|https://{1}/||0 other|https://{2}/||0 itself|https://{3}/||0 \
         list_via_proxy|https://{0}/|{proxy}|0 checked_via_proxy|https://public.example/|{proxy}|1",
        urls[0], urls[1], urls[2], urls[3]
    );
    let system_file = Scratch::new(&system.pem());
    let folder = std::env::temp_dir().join(format!("dcd-net-certs-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("1234.0"), system.pem()).unwrap();
    let run = |list: &std::path::Path, file: &std::path::Path, folder: &std::path::Path| {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::certificates::roots_child", "--nocapture"])
            .env("DCD_NET_LIST", list)
            .env("DCD_NET_TARGETS", &targets)
            .env("SSL_CERT_FILE", file)
            .env("SSL_CERT_DIR", folder)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let results = |out: &str| {
        let lines = out
            .lines()
            .filter_map(|l| l.split_once("RESULT ").map(|(_, r)| r.to_owned()));
        lines.collect::<Vec<_>>().join(" ")
    };
    let nowhere = std::path::Path::new("/nonexistent");
    let good = Scratch::new(&format!(
        "# a CA list\n-----BEGIN CERTIFICATE-----\nAAAA\n{}\
         -----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
        list.pem()
    ));
    let all = "list=ok system=ok other=fail itself=fail list_via_proxy=ok checked_via_proxy=ok";
    let out = run(&good, &system_file, nowhere);
    assert_eq!(results(&out), all, "{out}");
    assert!(
        out.contains("trusting the system's 1 certificate authorities and 1 from"),
        "{out}"
    );
    // The same from a folder with a file for each certificate
    let out = run(&good, nowhere, &folder);
    assert_eq!(results(&out), all, "{out}");
    let empty = Scratch::new("no certificate here\n");
    for unusable in [nowhere, &empty] {
        let out = run(unusable, &system_file, nowhere);
        let want =
            "list=fail system=ok other=fail itself=fail list_via_proxy=fail checked_via_proxy=fail";
        assert_eq!(results(&out), want, "{out}");
        assert!(out.contains("trusting the system's 1 authorities only") && out.contains("LIST 0"));
    }
    std::fs::remove_dir_all(folder).unwrap();
    // Without a single authority nothing is believed, except what is trusted
    // itself
    let only = Scratch::new(&pem(&itself));
    for (list, trusted, said) in [
        (nowhere, "fail", "trusting the system's 0 authorities only"),
        (
            &only,
            "ok",
            "the system's 0 certificate authorities and 1 from",
        ),
    ] {
        let out = run(list, nowhere, nowhere);
        let want = format!(
            "list=fail system=fail other=fail itself={trusted} \
             list_via_proxy=fail checked_via_proxy=fail"
        );
        assert_eq!(results(&out), want, "{out}");
        assert!(out.contains(said), "{out}");
    }
}

/// The list that ships with the package can be read, all of it.
#[test]
fn packaged_list() {
    let pem = include_str!("../../../../../shared/certs/cacert.pem");
    let roots = Roots::load(&Scratch::new(pem));
    let in_file = pem.matches("-----BEGIN CERTIFICATE-----").count();
    assert!(in_file > 100);
    assert!(
        roots.to_string().contains(&format!("and {in_file} from")),
        "{roots}"
    );
    assert_eq!(roots.list(), Some(pem.as_bytes()));
}
