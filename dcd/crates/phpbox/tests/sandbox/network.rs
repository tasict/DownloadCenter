//! Where a plugin gets with the network, with the PHP of QTS.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use dcd_phpbox::{Runner, Sandbox};
use tokio::net::TcpListener;

use crate::world::{Folder, PUBLIC, Site, module, ok, query, run, said};

crate::cases!(
    through_the_relay,
    refused,
    past_the_relay,
    many_connections,
    many_bytes,
);

/// Requests as plugins send them, with what they must not carry left out.
async fn through_the_relay() {
    let folder = Folder::new();
    let site = Site::new(|request| ok(request.lines().next().unwrap())).await;
    let sandbox = Sandbox::new(site.settings(folder.path()));
    let body = "
        $say('answer', $response);
        $say('own', $ask('http://other.example:80/a?b=c#d', array(
            CURLOPT_HTTPHEADER => array('X-Own: 1', 'Proxy-Own: 1', 'X-Near: 1', 'Connection: X-Near'),
            CURLOPT_PROXYUSERPWD => 'user:password',
        )));
        $say('post', $ask('http://other.example/', array(CURLOPT_POSTFIELDS => array('a' => 'b'))));
    ";
    let ran = sandbox
        .search(module(&folder, body), query("ubuntu linux"))
        .await;
    let report = ran.report.unwrap();
    assert_eq!((report.connections, report.refused), (3, 0));
    assert!(report.bytes > 500, "{report:?}");
    let said = said(ran);
    assert_eq!(said["answer"], "GET /ubuntu%20linux HTTP/1.1");
    assert_eq!(said["own"], r#"[200,"GET \/a?b=c HTTP\/1.1",""]"#);
    assert!(said["post"].starts_with("[200,"), "{}", said["post"]);

    let asked = site.asked();
    assert!(
        asked.iter().all(|(to, _)| to == &format!("{PUBLIC}:80")),
        "{asked:?}"
    );
    let [(_, first), (_, own), (_, post)] = &asked[..] else {
        panic!("{asked:?}");
    };
    assert!(first.contains("\r\nHost: site.example\r\n"), "{first}");
    assert!(
        first.contains("\r\nUser-Agent: DownloadCenter/test (+https://"),
        "{first}"
    );
    assert!(own.contains("\r\nHost: other.example\r\n"), "{own}");
    assert!(own.contains("\r\nX-Own: 1\r\n"), "{own}");
    let lower = own.to_lowercase();
    assert!(!lower.contains("proxy") && !lower.contains("near"), "{own}");
    assert!(
        post.contains("name=\"a\"") && post.contains("\r\n\r\nb\r\n"),
        "{post}"
    );
}

/// The NAS, its network, and everything that is not the web.
async fn refused() {
    let folder = Folder::new();
    let site = Site::new(|_| ok("fine")).await;
    let sandbox = Sandbox::new(site.settings(folder.path()));
    let body = "
        $targets = array('127.0.0.1', '127.0.0.1:8080', '2130706433', '0x7f.1', '0.0.0.0', 'localhost',
            '10.0.0.1', '172.16.5.4', '192.168.1.1', '100.64.1.1', '169.254.169.254', '224.0.0.1',
            '[::1]', '[fd00::1]', '[fe80::1]', '[::ffff:127.0.0.1]', 'nas.example', 'loop.example',
            'unknown.test', 'site.example:22', 'site.example:8080', 'site.example:25');
        foreach (array_slice($targets, 11 * $this->query, 11) as $target) {
            foreach (array(false, true) as $tunnel) {
                $options = array(CURLOPT_HTTPPROXYTUNNEL => $tunnel, CURLOPT_NOPROXY => '');
                list($status, , $error) = $ask(\"http://$target/\", $options);
                $say(\"$target \" . ($tunnel ? 'tunnel' : 'plain'), \"$status $error\");
            }
        }
    ";
    let plugin = module(&folder, body);
    let mut all = 0;
    for part in ["0", "1"] {
        let ran = sandbox.search(plugin.clone(), query(part)).await;
        assert_eq!(ran.report.unwrap().refused, 22);
        for (target, came) in said(ran) {
            assert!(came.contains("403"), "{target}: {came}");
            all += 1;
        }
    }
    assert_eq!(all, 44);
    assert_eq!(site.asked().len(), 2, "{:?}", site.asked());
}

/// Without the relay there is nothing: no route, and no name.
async fn past_the_relay() {
    let folder = Folder::new();
    let site = Site::new(|_| ok("fine")).await;
    let sandbox = Sandbox::new(site.settings(folder.path()));
    let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let visits = Arc::new(AtomicU32::new(0));
    let count = visits.clone();
    tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            count.fetch_add(1, Ordering::Relaxed);
        }
    });
    let body = "
        $direct = array(CURLOPT_PROXY => '', CURLOPT_NOPROXY => '*', CURLOPT_CONNECTTIMEOUT => 3);
        foreach (array('127.0.0.1', '172.17.0.1', '192.168.1.1', '1.1.1.1', '[::1]', 'site.example') as $host) {
            foreach (array(80, 443, 8080, PORT) as $port) {
                $say(\"$host:$port\", $ask(\"http://$host:$port/\", $direct)[1]);
            }
        }
        $say('name', $ask('http://site.example/', $direct)[2]);
        foreach (array('fsockopen', 'stream_socket_client', 'exec', 'system', 'proc_open', 'popen', 'mail',
            'putenv', 'dl', 'passthru', 'shell_exec', 'posix_kill', 'symlink') as $name) {
            $say($name, function_exists($name));
        }
    ";
    let plugin = module(&folder, &body.replace("PORT", &port.to_string()));
    let mut said = run(&sandbox, &plugin, "x").await;
    // A name takes a thread, and there cannot be one
    let name = said.remove("name").unwrap();
    assert!(name.contains("thread"), "{name}");
    assert_eq!(said.len(), 24 + 13);
    assert!(said.values().all(|value| value == "false"), "{said:?}");
    assert_eq!(visits.load(Ordering::Relaxed), 0);
}

async fn many_connections() {
    let folder = Folder::new();
    let site = Site::new(|_| ok("fine")).await;
    let sandbox = Sandbox::new(site.settings(folder.path()));
    let body = "
        for ($i = 1; $i < 40; $i++) {
            $say(\"request $i\", $ask('http://site.example/')[0]);
        }
    ";
    let ran = sandbox.search(module(&folder, body), query("x")).await;
    let report = ran.report.unwrap();
    assert_eq!((report.connections, report.refused), (40, 10));
    let said = said(ran);
    assert_eq!(said.values().filter(|status| *status == "200").count(), 29);
    assert_eq!(site.asked().len(), 30);
}

async fn many_bytes() {
    let folder = Folder::new();
    let site = Site::new(|request| match request.contains("GET /big") {
        true => ok(vec![b'x'; 10 << 20]),
        false => ok("fine"),
    });
    let sandbox = Sandbox::new(site.await.settings(folder.path()));
    let body = "
        $say('first', strlen($ask('http://site.example/big')[1]));
        $say('second', $ask('http://site.example/big')[1]);
        $say('small', $ask('http://site.example/small')[1]);
    ";
    let ran = sandbox.search(module(&folder, body), query("x")).await;
    let report = ran.report.unwrap();
    let limit = 16 << 20;
    assert!(
        (limit..limit + (1 << 20)).contains(&report.bytes),
        "{report:?}"
    );
    let said = said(ran);
    assert_eq!(said["first"], (10 << 20).to_string());
    assert_eq!(
        (said["second"].as_str(), said["small"].as_str()),
        ("false", "false")
    );
}
