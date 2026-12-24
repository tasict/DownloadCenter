//! Whole plugins of both formats, with the PHP of QTS: what they expect, and
//! that their results arrive.

use dcd_phpbox::{Account, Format, Found, Plugin, Query, Run, RunError, Runner, Sandbox};

use crate::world::{Folder, Site, ok};

crate::cases!(module, addon, accounts, failures, ordinary);

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

/// Prepares a request with an account, and gives results from JSON, from RSS
/// and by itself.
const MODULE: &str = r#"<?php
class TestSearch
{
    private $query = '';

    public function prepare($curl, $query, $username = '', $password = '')
    {
        $this->query = $query;
        curl_setopt($curl, CURLOPT_URL, 'http://site.example/json?q=' . urlencode($query) . '&u=' . urlencode($username));
    }

    public function parse($plugin, $response)
    {
        $n = $plugin->addJsonResults($response, 'data.items', array('title' => 'name', 'download' => 'magnet',
            'size' => 'bytes', 'seeds' => 'seeders', 'leechs' => 'leechers', 'date' => 'added', 'page' => 'url',
            'hash' => 'ih', 'category' => 'cat'));
        $plugin->addResult('Direct result', 'http://site.example/files/a.torrent', '1.5 MB', '2026-01-02 03:04:05',
            'http://site.example/a', '', 3, 4, 'Software');
        $ch = curl_init('http://site.example/rss?q=' . urlencode($this->query));
        curl_setopt($ch, CURLOPT_RETURNTRANSFER, true);
        $n += $plugin->addRSSResults(curl_exec($ch));
        echo str_repeat('noise that must not reach the answer ', 200000);
        return $n + 1;
    }

    public function VerifyAccount($username, $password)
    {
        $ch = curl_init('http://site.example/login');
        curl_setopt($ch, CURLOPT_POST, true);
        curl_setopt($ch, CURLOPT_POSTFIELDS, http_build_query(array('u' => $username, 'p' => $password)));
        curl_setopt($ch, CURLOPT_RETURNTRANSFER, true);
        return trim((string)curl_exec($ch)) === 'ok';
    }
}
"#;

/// Asks with a callback and without, and has an interface that is never used.
const ADDON: &str = r#"<?php
class TestAddon implements ISite, ISearch, IVerify, IDownload
{
    private $user;
    private $pass;

    public function __construct($url = null, $username = null, $password = null, $meta = null)
    {
        $this->user = $username;
        $this->pass = $password;
    }

    public function Verify()
    {
        $ajax = new Ajax();
        return $ajax->request(array('url' => 'http://site.example/login', 'post' => array('u' => $this->user, 'p' => $this->pass)),
            function ($request, $header, $cookie, $body, $url) {
                return trim($body) === 'ok' && isset($cookie['session']);
            });
    }

    public function Search($keyword, $limit, $category)
    {
        $ajax = new Ajax();
        $body = $ajax->get('http://site.example/addon', array('params' => array('q' => $keyword, 'limit' => $limit, 'cat' => $category)));
        $out = array();
        foreach (json_decode($body, true) as $row) {
            $l = new SearchLink();
            $l->name = $row['name'];
            $l->link = $row['link'];
            $l->src = $row['page'];
            $l->size = $row['size'];
            $l->time = new DateTime($row['time']);
            $l->seeds = $row['seeds'];
            $l->peers = $row['peers'];
            $l->category = $row['cat'];
            $out[] = $l;
        }
        return $out;
    }

    public function Download()
    {
        throw new Exception('the download interface was called');
    }
}
"#;

const JSON: &str = r#"{"data":{"items":[
    {"name":"Ubuntu JSON","magnet":"magnet:?xt=urn:btih:HASH","bytes":123456,"seeders":5,"leechers":"6",
     "added":"2026-01-01","url":"http://site.example/1","ih":"HASH","cat":"Linux"},
    {"name":"Second","magnet":"http://site.example/2.torrent","bytes":"2 GB","seeders":"x"}]}}"#;

const RSS: &str = r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:t="http://xmlns.ezrss.it/0.1/"><channel>
<item><title>RSS one</title><link>http://site.example/r1</link>
<enclosure url="http://site.example/r1.torrent" length="777" type="application/x-bittorrent"/>
<pubDate>Tue, 03 Feb 2026 04:05:06 +0000</pubDate>
<t:infoHash>HASH</t:infoHash><t:seeds>9</t:seeds><t:peers>2</t:peers></item>
<item><title>RSS two</title><link>http://site.example/r2</link>
<t:magnetURI>magnet:?xt=urn:btih:HASH</t:magnetURI></item>
</channel></rss>"#;

const ROWS: &str = r#"[
    {"name":"Add-on one","link":"magnet:?xt=urn:btih:HASH","page":"http://site.example/a1","size":1000,
     "time":"2026-03-04T05:06:07Z","seeds":7,"peers":8,"cat":"Software"},
    {"name":"Add-on two","link":"http://site.example/a2.torrent","page":"","size":"5 MB",
     "time":"2026-03-05","seeds":0,"peers":1,"cat":"Software"}]"#;

fn answer(request: &str) -> Vec<u8> {
    let text = |text: &str| ok(text.replace("HASH", HASH));
    match request.lines().next().unwrap() {
        "GET /json?q=ubuntu+linux&u=alice HTTP/1.1" => text(JSON),
        "GET /rss?q=ubuntu+linux HTTP/1.1" => text(RSS),
        "GET /addon?q=ubuntu+linux&limit=100&cat=software HTTP/1.1" => text(ROWS),
        "POST /login HTTP/1.1" if request.ends_with("\r\n\r\nu=alice&p=secret") => {
            let head = "HTTP/1.1 200 OK\r\nSet-Cookie: session=1\r\nContent-Length: 2\r\n\r\nok";
            head.as_bytes().to_vec()
        }
        "POST /login HTTP/1.1" => ok("no"),
        _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
    }
}

struct Scene {
    folder: Folder,
    sandbox: Sandbox,
}

impl Scene {
    async fn new() -> Scene {
        let (folder, site) = (Folder::new(), Site::new(answer).await);
        let sandbox = Sandbox::new(site.settings(folder.path()));
        Scene { folder, sandbox }
    }

    fn plugin(&self, format: Format, class: &str, code: &str) -> Plugin {
        let file = self.folder.file(&format!("{class}/main.php"), code);
        Plugin {
            format,
            folder: file.parent().unwrap().to_owned(),
            entry: "main.php".to_owned(),
            class: class.to_owned(),
            account: true,
        }
    }

    async fn search(&self, plugin: &Plugin, account: Account) -> Run<Vec<Found>> {
        let query = Query {
            keyword: "ubuntu linux".to_owned(),
            category: "software",
            limit: 100,
            account: Some(account),
        };
        self.sandbox.search(plugin.clone(), query).await
    }
}

fn alice(password: &str) -> Account {
    Account {
        username: "alice".to_owned(),
        password: password.to_owned(),
    }
}

fn magnet() -> String {
    format!("magnet:?xt=urn:btih:{HASH}")
}

async fn module() {
    let scene = Scene::new().await;
    let plugin = scene.plugin(Format::Dlm, "TestSearch", MODULE);
    let ran = scene.search(&plugin, alice("secret")).await;
    assert_eq!(
        ran.outcome.unwrap(),
        [
            Found {
                title: "Ubuntu JSON".into(),
                download: magnet(),
                page: "http://site.example/1".into(),
                hash: HASH.into(),
                category: "Linux".into(),
                date: "2026-01-01".into(),
                size: Some(123_456),
                seeders: Some(5),
                leechers: Some(6),
            },
            Found {
                title: "Second".into(),
                download: "http://site.example/2.torrent".into(),
                size: Some(2 << 30),
                ..Found::default()
            },
            Found {
                title: "Direct result".into(),
                download: "http://site.example/files/a.torrent".into(),
                page: "http://site.example/a".into(),
                category: "Software".into(),
                date: "2026-01-02 03:04:05".into(),
                size: Some(3 << 19),
                seeders: Some(3),
                leechers: Some(4),
                ..Found::default()
            },
            Found {
                title: "RSS one".into(),
                download: "http://site.example/r1.torrent".into(),
                page: "http://site.example/r1".into(),
                hash: HASH.into(),
                date: "Tue, 03 Feb 2026 04:05:06 +0000".into(),
                size: Some(777),
                seeders: Some(9),
                leechers: Some(2),
                ..Found::default()
            },
            Found {
                title: "RSS two".into(),
                download: magnet(),
                ..Found::default()
            },
        ]
    );
}

async fn addon() {
    let scene = Scene::new().await;
    let plugin = scene.plugin(Format::Addon, "TestAddon", ADDON);
    let ran = scene.search(&plugin, alice("secret")).await;
    assert_eq!(
        ran.outcome.unwrap(),
        [
            Found {
                title: "Add-on one".into(),
                download: magnet(),
                page: "http://site.example/a1".into(),
                category: "Software".into(),
                date: "2026-03-04T05:06:07+00:00".into(),
                size: Some(1000),
                seeders: Some(7),
                leechers: Some(8),
                ..Found::default()
            },
            Found {
                title: "Add-on two".into(),
                download: "http://site.example/a2.torrent".into(),
                category: "Software".into(),
                date: "2026-03-05T00:00:00+00:00".into(),
                size: Some(5 << 20),
                seeders: Some(0),
                leechers: Some(1),
                ..Found::default()
            },
        ]
    );
    // An add-on that says no to the account is not asked
    let ran = scene.search(&plugin, alice("wrong")).await;
    assert_eq!(ran.outcome, Err(RunError::Failed));
}

async fn accounts() {
    let scene = Scene::new().await;
    for plugin in [
        scene.plugin(Format::Dlm, "TestSearch", MODULE),
        scene.plugin(Format::Addon, "TestAddon", ADDON),
    ] {
        for (password, right) in [("secret", true), ("wrong", false)] {
            let ran = scene.sandbox.verify(plugin.clone(), alice(password)).await;
            assert_eq!(ran.outcome, Ok(right), "{:?} {password}", plugin.format);
        }
    }
}

/// Plugins that are not what they say, or give up.
async fn failures() {
    let scene = Scene::new().await;
    for code in [
        "",
        "<?php",
        "<?php class Broken {",
        "<?php class Broken { }",
        "<?php class Broken { function prepare($c, $q) { throw new Exception('no'); } }",
        "<?php class Broken { function prepare($c, $q) { exit(0); } }",
        "<?php class Broken { function prepare($c, $q) { curl_setopt($c, CURLOPT_URL, 'http://nas.example/'); } }",
        "<?php require '/etc/passwd'; class Broken { }",
    ] {
        for format in [Format::Dlm, Format::Addon] {
            let plugin = scene.plugin(format, "Broken", code);
            let ran = scene.search(&plugin, alice("secret")).await;
            assert_eq!(ran.outcome, Err(RunError::Failed), "{format:?} {code}");
        }
    }
    let mut plugin = scene.plugin(Format::Dlm, "TestSearch", MODULE);
    for (entry, class) in [
        ("../main.php", "TestSearch"),
        ("/host/common.php", "TestSearch"),
        ("missing.php", "TestSearch"),
        ("main.php", "phpinfo();//"),
        ("main.php", "Missing"),
    ] {
        (plugin.entry, plugin.class) = (entry.to_owned(), class.to_owned());
        let ran = scene.search(&plugin, alice("secret")).await;
        assert_eq!(ran.outcome, Err(RunError::Failed), "{entry} {class}");
    }
    assert_eq!(scene.sandbox.available(), Ok(()));
}

/// What plugins use of PHP beside the network. Every line is a check with its
/// name, and none may be missed because of the sandbox.
const ORDINARY: &str = r#"
    $tmp = '/tmp/a';
    $checks = array(
        'write' => file_put_contents($tmp, "one\ntwo\n") === 8,
        'append' => file_put_contents($tmp, 'three', FILE_APPEND | LOCK_EX) === 5,
        'read' => count(file($tmp)) === 3 && filesize($tmp) === 13,
        'copy' => copy($tmp, '/tmp/b') && copy('/plugin/search.php', '/tmp/c'),
        'rename' => rename('/tmp/b', '/tmp/d') && !file_exists('/tmp/b'),
        'touch' => touch('/tmp/d', 1000) && filemtime('/tmp/d') === 1000,
        'chmod' => chmod('/tmp/d', 0600) && clearstatcache() === null && (fileperms('/tmp/d') & 0777) === 0600,
        'folder' => mkdir('/tmp/e/f', 0700, true) && is_dir('/tmp/e/f') && rmdir('/tmp/e/f'),
        'list' => count(scandir('/tmp/e')) === 2 && glob('/tmp/[ad]') === array('/tmp/a', '/tmp/d'),
        'unlink' => unlink('/tmp/d'),
        'truncate' => ($f = fopen($tmp, 'c+')) && flock($f, LOCK_EX) && ftruncate($f, 3) && fseek($f, 1) === 0
            && fread($f, 9) === 'ne' && fflush($f) && flock($f, LOCK_UN) && fclose($f),
        'temporary' => is_resource(tmpfile()) && strpos(tempnam('/tmp', 'x'), '/tmp/x') === 0,
        'memory file' => ($f = fopen('php://temp/maxmemory:10', 'w+')) && fwrite($f, str_repeat('x', 99)) === 99,
        'path' => realpath('/plugin/./search.php') === '/plugin/search.php' && getcwd() === '/plugin',
        'include' => (include '/plugin/more.php') === 'more',
        'time' => time() > 1700000000 && microtime(true) > 1700000000 && hrtime(true) > 0,
        'date' => date('Y-m-d', 0) === '1970-01-01' && strtotime('2026-01-02 UTC') === 1767312000,
        'zone' => (new DateTime('@0'))->setTimezone(new DateTimeZone('Asia/Taipei'))->format('H') === '08',
        'sleep' => usleep(1000) === null && sleep(0) === 0 && time_nanosleep(0, 1000),
        'random' => strlen(random_bytes(8)) === 8 && random_int(1, 1) === 1 && mt_rand(1, 1) === 1 && uniqid() !== '',
        'hash' => md5('a') === '0cc175b9c0f1b6a831c399e269772661' && strlen(hash('sha256', 'a')) === 64,
        'password' => password_verify('a', password_hash('a', PASSWORD_BCRYPT, array('cost' => 4))),
        'expression' => preg_match_all('/(\w+)\s(?=\d)/u', str_repeat('wort 1 ', 5000)) === 5000,
        'json' => json_decode('{"a":[1]}', true) === array('a' => array(1)),
        'characters' => mb_strtoupper("\u{e4}") === "\u{c4}" && iconv('ISO-8859-1', 'UTF-8', "\xe4") === "\u{e4}",
        'packed' => gzdecode(gzencode('a')) === 'a' && gzuncompress(gzcompress('b')) === 'b',
        'xml' => (string)simplexml_load_string('<a><b>c</b></a>')->b === 'c',
        'html' => ($d = new DOMDocument()) && @$d->loadHTML('<p>a<p>b') && $d->getElementsByTagName('p')->length === 2,
        'encrypted' => openssl_decrypt(openssl_encrypt('a', 'aes-128-cbc', 'k', 0, str_repeat('i', 16)), 'aes-128-cbc', 'k', 0, str_repeat('i', 16)) === 'a',
        'system' => php_uname('s') === 'Linux' && getmypid() === 1 && gethostname() === 'sandbox',
        'usage' => is_array(getrusage()) && memory_get_peak_usage() > 0,
        'output' => ob_start() && print('x') && ob_get_clean() === 'x',
        'sorted' => (function () { $a = range(3000, 1); sort($a); return $a[0] === 1; })(),
        'generator' => iterator_to_array((function () { yield 1; })()) === array(1),
    );
    $jar = '/tmp/jar';
    $handles = array();
    $all = curl_multi_init();
    foreach (array('json', 'rss') as $name) {
        $handles[$name] = curl_init("http://site.example/$name?q=ubuntu+linux" . ($name === 'json' ? '&u=alice' : ''));
        curl_setopt_array($handles[$name], array(CURLOPT_RETURNTRANSFER => true, CURLOPT_COOKIEJAR => $jar, CURLOPT_COOKIEFILE => $jar));
        curl_multi_add_handle($all, $handles[$name]);
    }
    do {
        $state = curl_multi_exec($all, $running);
        curl_multi_select($all, 1);
    } while ($running && $state === CURLM_OK);
    $checks['at the same time'] = strlen(curl_multi_getcontent($handles['json'])) > 100
        && strlen(curl_multi_getcontent($handles['rss'])) > 100;
    unset($handles, $all);
    foreach ($checks as $name => $holds) {
        $say($name, $holds === true);
    }
"#;

async fn ordinary() {
    let scene = Scene::new().await;
    let plugin = crate::world::module(&scene.folder, ORDINARY);
    std::fs::write(plugin.folder.join("more.php"), "<?php return 'more';").unwrap();
    let said = crate::world::run(&scene.sandbox, &plugin, "x").await;
    let missed: Vec<_> = said.iter().filter(|(_, holds)| *holds != "true").collect();
    assert!(missed.is_empty(), "{missed:?}");
    assert_eq!(said.len(), 35);
}
