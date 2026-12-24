use std::path::Path;
use std::time::{Duration, Instant};

use dcd_qts::{Flights, Grant, Kind, Package, PrivilegeError, Qts, RunError, run};

use crate::nas::{Nas, until};

const LONG: Duration = Duration::from_secs(20);

fn grant(name: &str, kind: Kind) -> Grant {
    Grant {
        name: name.into(),
        kind,
    }
}

#[tokio::test]
async fn a_program_is_run_and_heard() {
    let sh = Path::new("/bin/sh");
    let said = run(sh, &["-c", "echo out; echo err >&2; exit 3"], LONG).await;
    let said = said.unwrap();
    assert_eq!((said.status, said.success()), (Some(3), false));
    assert_eq!(said.text(), "out\nerr\n");
    // Its input is empty, so that it cannot wait for one
    let said = run(sh, &["-c", "cat; kill -9 $$"], LONG).await.unwrap();
    assert_eq!(said.status, None);

    let missing = run(Path::new("/nowhere/program"), &[], LONG).await;
    assert!(matches!(
        missing,
        Err(RunError::Start(std::io::ErrorKind::NotFound, _))
    ));
}

#[tokio::test]
async fn a_program_that_hangs_is_stopped() {
    let nas = Nas::default();
    let file = nas.path("alive");
    let script = "echo $$ > \"$0\"; exec sleep 60";
    let start = Instant::now();
    let limit = Duration::from_millis(500);
    let args = ["-c", script, file.to_str().unwrap()];
    let said = run(Path::new("/bin/sh"), &args, limit).await;
    assert_eq!(said, Err(RunError::Time));
    assert!(start.elapsed() < Duration::from_secs(10));
    let pid = std::fs::read_to_string(&file).unwrap();
    until(|| !alive(pid.trim())).await;
}

/// Whether there is a process that has not ended.
fn alive(pid: &str) -> bool {
    if cfg!(target_os = "linux") {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
        return stat.is_ok_and(|stat| !stat.contains(") Z "));
    }
    let args = ["-o", "stat=", "-p", pid];
    let said = std::process::Command::new("ps").args(args).output();
    let state = String::from_utf8(said.unwrap().stdout).unwrap();
    !state.is_empty() && !state.starts_with('Z')
}

#[tokio::test]
async fn an_answer_that_takes_too_long_is_none() {
    let nas = Nas::default();
    nas.setting("System", "Version", "5.2.10");
    nas.register("DownloadCenter");
    nas.wait();
    let qts = Qts::new(dcd_qts::Place {
        program_limit: Duration::from_millis(300),
        ..nas.place(1)
    });
    assert_eq!(qts.registered().await, Err(RunError::Time));
    assert_eq!(qts.may_use("joe").await, Err(RunError::Time));
    assert_eq!(
        qts.register().await,
        Err(PrivilegeError::Run(RunError::Time))
    );
    assert_eq!(
        qts.grants(Kind::LOCAL_USER).await,
        Err(PrivilegeError::Run(RunError::Time))
    );
    assert_eq!(qts.firmware().await, "0.0.0");
    // What could not be read is not remembered
    nas.go();
    assert_eq!(qts.firmware().await, "5.2.10");
    assert_eq!(qts.registered().await, Ok(true));
}

#[tokio::test]
async fn equal_questions_are_asked_once() {
    let nas = Nas::default();
    let qts = nas.qts();
    nas.allow(&["joe"]);
    nas.wait();
    let ask = |user: &'static str| {
        let qts = qts.clone();
        tokio::spawn(async move { qts.may_use(user).await })
    };
    let first = ask("joe");
    let path = nas.path("state/calls");
    let calls = || std::fs::read_to_string(&path).unwrap().lines().count();
    until(|| calls() == 1).await;
    let others: Vec<_> = (0..49).map(|_| ask("joe")).collect();
    // On this one thread it runs after all of those have asked
    let alice = ask("alice");
    until(|| calls() == 2).await;
    // The first one leaves; the question goes on without it
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    nas.go();
    for other in others {
        assert_eq!(other.await.unwrap(), Ok(true));
    }
    assert_eq!(alice.await.unwrap(), Ok(false));
    let mut calls = nas.calls();
    calls.sort();
    assert_eq!(
        calls,
        [
            "-C -n alice --app_name DownloadCenter",
            "-C -n joe --app_name DownloadCenter"
        ]
    );
    // Afterwards it is a new question
    assert_eq!(qts.may_use("joe").await, Ok(true));
    assert_eq!(nas.calls().len(), 1);
}

#[tokio::test]
async fn a_question_nobody_waits_for_is_given_up() {
    struct Ends(tokio::sync::mpsc::UnboundedSender<()>);
    impl Drop for Ends {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let flights: Flights<&str, u8> = Flights::default();
    let (ended, mut ends) = tokio::sync::mpsc::unbounded_channel();
    let ask = || {
        let ends = Ends(ended.clone());
        async move {
            std::future::pending::<()>().await;
            drop(ends);
            1
        }
    };
    let mut one = Box::pin(flights.ask("a", ask));
    let mut two = Box::pin(flights.ask("a", || async { panic!("asked again") }));
    assert!(futures_pending(&mut one).await);
    assert!(futures_pending(&mut two).await);
    drop(one);
    assert!(futures_pending(&mut two).await);
    assert!(ends.try_recv().is_err());
    drop(two);
    ends.recv().await.unwrap();
    assert_eq!(flights.ask("a", || async { 2 }).await, Some(2));
}

/// Lets everything else run and says whether this is still not done.
async fn futures_pending<F: Future + Unpin>(future: &mut F) -> bool {
    tokio::time::timeout(Duration::from_millis(30), future)
        .await
        .is_err()
}

#[tokio::test]
async fn a_question_that_panics_has_no_answer() {
    let flights: Flights<&str, u8> = Flights::default();
    let answer = flights
        .ask("a", || async { panic!("this panic is part of a test") })
        .await;
    assert_eq!(answer, None);
    assert_eq!(flights.ask("a", || async { 2 }).await, Some(2));
}

#[tokio::test]
async fn what_appriv_is_told() {
    let nas = Nas::default();
    let qts = nas.qts();
    nas.allow(&["alice"]);
    assert!(qts.has_privileges());
    assert_eq!(qts.may_use("alice").await, Ok(true));
    assert_eq!(qts.may_use("joe").await, Ok(false));
    assert_eq!(qts.may_use("").await, Ok(false));
    assert_eq!(qts.registered().await, Ok(false));
    assert_eq!(qts.register().await, Ok(()));
    assert_eq!(qts.registered().await, Ok(true));
    let family = grant("family", Kind::LOCAL_GROUP);
    assert_eq!(qts.grant(&family).await, Ok(()));
    assert_eq!(qts.grant(&grant("joe", Kind::LOCAL_USER)).await, Ok(()));
    assert_eq!(
        nas.calls(),
        [
            "-C -n alice --app_name DownloadCenter",
            "-C -n joe --app_name DownloadCenter",
            "--get_app DownloadCenter",
            "--register_app DownloadCenter --local 1 --domain 1",
            "--get_app DownloadCenter",
            "-A -n family --app_name DownloadCenter --is_group 1",
            "-A -n joe --app_name DownloadCenter",
        ]
    );
}

#[tokio::test]
async fn what_appriv_refuses() {
    let nas = Nas::default();
    let qts = nas.qts();
    nas.write("state/refused", "joe\n");
    let refused = qts.grant(&grant("joe", Kind::LOCAL_USER)).await;
    let refused = refused.unwrap_err().to_string();
    assert_eq!(refused, "appriv -A: exit 3: cannot add joe");
    nas.write("state/unlisted", "");
    let refused = qts.grants(Kind::LOCAL_USER).await;
    assert_eq!(refused.unwrap_err().to_string(), "appriv -l: exit 7");
    // A firmware without application privileges
    nas.remove("sbin/appriv");
    assert!(!qts.has_privileges());
    assert_eq!(qts.registered().await, Ok(false));
    assert_eq!(qts.may_use("joe").await, Ok(false));
}

#[tokio::test]
async fn who_may_use_the_official_package() {
    let nas = Nas::default();
    let qts = nas.qts();
    nas.rows("DownloadStation", 1, "joe:0:1:1\nalice:0:1:0\n");
    // Unregistered it would be everybody
    assert_eq!(qts.official_grants(Kind::LOCAL_USER).await, Ok(vec![]));
    nas.register("DownloadStation");
    nas.calls();
    let joe = grant("joe", Kind::LOCAL_USER);
    assert_eq!(qts.official_grants(Kind::LOCAL_USER).await, Ok(vec![joe]));
    assert_eq!(
        nas.calls(),
        [
            "--get_app DownloadStation",
            "-l --app_name DownloadStation --list_mode 2 --list_type 1"
        ]
    );
}

#[tokio::test]
async fn settings_and_packages() {
    let nas = Nas::default();
    let qts = nas.qts();
    assert_eq!(qts.firmware().await, "0.0.0");
    assert_eq!(qts.model().await, "");
    nas.setting("System", "Version", " 5.2.10 ");
    nas.calls();
    assert_eq!(qts.firmware().await, "5.2.10");
    assert_eq!(qts.firmware().await, "5.2.10");
    assert_eq!(nas.calls(), ["getcfg System Version -d 0.0.0"]);

    assert_eq!(qts.package("DownloadStation").await, Package::default());
    assert_eq!(
        nas.calls(),
        ["getcfg DownloadStation Install_Path -d  -f /etc/config/qpkg.conf"]
    );
    nas.setting("DownloadStation", "Install_Path", "/share/x");
    let package = |enabled| Package {
        installed: true,
        enabled,
    };
    assert_eq!(qts.package("DownloadStation").await, package(false));
    nas.setting("DownloadStation", "Enable", "True");
    assert_eq!(qts.package("DownloadStation").await, package(true));
    assert_eq!(qts.hostname(), "NAS");
}

/// A program that was killed, or could not be started for another reason than
/// that it is not there, has not said no.
#[tokio::test]
async fn no_answer_is_not_a_no() {
    let nas = Nas::default();
    for app in ["DownloadCenter", "DownloadStation"] {
        nas.register(app);
    }
    let qts = nas.qts();
    nas.write("state/killed", "");
    assert_eq!(qts.registered().await, Err(RunError::Killed));
    assert_eq!(qts.may_use("joe").await, Err(RunError::Killed));
    let list = qts.grants(Kind::LOCAL_USER).await;
    assert_eq!(list, Err(PrivilegeError::Run(RunError::Killed)));
    let list = qts.official_grants(Kind::LOCAL_USER).await;
    assert_eq!(list, Err(RunError::Killed));
    nas.remove("state/killed");
    // It says that it does not list them, today and tomorrow
    nas.write("state/unlisted", "");
    assert_eq!(qts.official_grants(Kind::LOCAL_USER).await, Ok(vec![]));

    let program = nas.path("sbin/appriv");
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o644);
    std::fs::set_permissions(&program, mode).unwrap();
    assert!(matches!(qts.registered().await, Err(RunError::Start(..))));
    assert!(matches!(qts.may_use("joe").await, Err(RunError::Start(..))));
    // A firmware without the program lets nobody in
    nas.remove("sbin/appriv");
    assert_eq!(qts.registered().await, Ok(false));
    assert_eq!(qts.may_use("joe").await, Ok(false));
}
