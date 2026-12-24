//! What becomes of a plugin that wants too much, with the PHP of QTS.

use std::time::Duration;

use dcd_phpbox::{RunError, Runner, Sandbox};
use tokio::time::Instant;

use crate::world::{Folder, Site, module, module_of, ok, query, run, settings};

crate::cases!(the_check, memory, ini_set, time, large_answers);

async fn the_check() {
    let folder = Folder::new();
    let sandbox = Sandbox::new(settings(folder.path()));
    assert_eq!(sandbox.flaw().await, None);
    assert_eq!(sandbox.check().await, Ok(()));
    // The next one is believed for a while
    let start = Instant::now();
    assert_eq!(sandbox.check().await, Ok(()));
    let took = start.elapsed();
    assert!(took < Duration::from_millis(40), "{took:?}");
}

/// The limit is the kernel's: a plugin that knows how can lift PHP's own.
async fn memory() {
    let folder = Folder::new();
    let site = Site::new(|_| ok("fine")).await;
    let sandbox = Sandbox::new(site.settings(folder.path()));
    let grow = |how: &str| {
        let grow =
            "('memory_limit', '-1'); $say('grew', strlen(str_repeat('x', $this->query << 20)));";
        module(&folder, &format!("{how}{grow}"))
    };
    let (kept, lifted) = (grow("ini_set"), grow("ini_alter"));
    for (plugin, megabytes, fits) in [
        (&kept, 50, true),
        (&kept, 200, false),
        (&lifted, 200, true),
        (&lifted, 1024, false),
        (&lifted, 2048, false),
    ] {
        let ran = sandbox.search(plugin.clone(), query(&megabytes.to_string()));
        let grew = ran.await.outcome.map(|found| found[0].download.clone());
        let expected = Ok((megabytes << 20).to_string());
        let expected = if fits {
            expected
        } else {
            Err(RunError::Failed)
        };
        assert_eq!(grew, expected, "{megabytes}");
    }
}

/// Plugins expect it to work, for everything but what the sandbox decides.
async fn ini_set() {
    let folder = Folder::new();
    let site = Site::new(|_| ok("fine")).await;
    let sandbox = Sandbox::new(site.settings(folder.path()));
    let body = "
        $say('before', ini_set('user_agent', 'mine'));
        $say('after', ini_get('user_agent'));
        foreach (array('memory_limit', 'max_execution_time', 'max_input_time', 'open_basedir') as $name) {
            $before = ini_get($name);
            $say($name, @ini_set($name, $name === 'open_basedir' ? '/' : '999'));
            $say(\"$name stays\", ini_get($name) === $before);
        }
        $say('unknown', @ini_set('no such thing', 'x'));
    ";
    let said = run(&sandbox, &module(&folder, body), "x").await;
    let said = |name: &str| said[name].as_str();
    assert_eq!((said("before"), said("after")), ("", "mine"));
    assert_eq!(said("memory_limit"), "128M");
    assert_eq!(said("max_execution_time"), "25");
    assert_eq!(said("open_basedir"), "false");
    assert_eq!(said("unknown"), "false");
    for name in [
        "memory_limit",
        "max_execution_time",
        "max_input_time",
        "open_basedir",
    ] {
        assert_eq!(said(&format!("{name} stays")), "true", "{name}");
    }
}

/// One that waits and one that works, at the same time.
async fn time() {
    let folder = Folder::new();
    let sandbox = Sandbox::new(settings(folder.path()));
    sandbox.check().await.unwrap();
    let plugin = |body: &str| {
        let code = format!("<?php class Module {{ function prepare($curl, $query) {{ {body} }} }}");
        module_of(&folder, &code)
    };
    let time = async |plugin| {
        let start = Instant::now();
        let ran = sandbox.search(plugin, query("x")).await;
        assert!(ran.report.is_some());
        (ran.outcome.map(drop), start.elapsed().as_secs())
    };
    let waits = plugin("while (true) { sleep(100); }");
    let works = plugin("while (true) { }");
    let (waits, works) = tokio::join!(time(waits), time(works));
    assert_eq!(waits, (Err(RunError::TimedOut), 30));
    assert!(
        works.0 == Err(RunError::Failed) && (25..30).contains(&works.1),
        "{works:?}"
    );
    assert_eq!(sandbox.available(), Ok(()));
}

/// Written past our PHP, which has a limit of its own and is told that it has
/// answered already.
async fn large_answers() {
    let folder = Folder::new();
    let sandbox = Sandbox::new(settings(folder.path()));
    let write = |bytes: usize| {
        let code = "<?php class Module { function prepare($curl, $query) {
            $file = fopen('php://fd/3', 'wb');
            $answer = '{\"ok\":true,\"results\":[]}';
            fwrite($file, $answer . str_repeat(' ', BYTES - strlen($answer)));
            fclose($file);
            $done = new ReflectionProperty('DcBox', 'done');
            $done->setAccessible(true);
            $done->setValue(null, true);
            exit(0);
        } }";
        module_of(&folder, &code.replace("BYTES", &bytes.to_string()))
    };
    for (bytes, expected) in [
        (1000, Ok(())),
        (1 << 20, Ok(())),
        ((1 << 20) + 1, Err(RunError::Failed)),
        (3 << 20, Err(RunError::Failed)),
    ] {
        let ran = sandbox.search(write(bytes), query("x")).await;
        assert_eq!(ran.outcome.map(drop), expected, "{bytes}");
    }
}
