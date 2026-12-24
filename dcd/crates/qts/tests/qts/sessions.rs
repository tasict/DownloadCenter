use std::time::Duration;

use dcd_qts::{Login, Place, Qts, SessionId};

use crate::nas::{Nas, Server, Who, http, login, sign_in, until};

fn sid(text: &str) -> SessionId {
    SessionId::new(text).unwrap()
}

/// A NAS whose server for sessions is `server`, of root unless said otherwise.
fn nas_with(server: &Server) -> (Nas, Qts) {
    let nas = Nas::default();
    nas.listens(server.port, Who::Root);
    // Nobody is at the second port
    nas.setting("Stunnel", "Port", "1");
    let qts = Qts::new(nas.place(server.port));
    (nas, qts)
}

#[tokio::test]
async fn whose_session_it_is() {
    let server = Server::start(sign_in).await;
    let (nas, qts) = nas_with(&server);
    let check = async |id| qts.check_session(&sid(id), "192.0.2.1", "a browser").await;
    let of = |user: &str, admin| {
        Ok(Some(Login {
            user: user.into(),
            admin,
        }))
    };
    assert_eq!(check("carol-1/+=").await, of("carol", true));
    let asked = server.asked().remove(0);
    assert_eq!(asked.line, "POST /cgi-bin/authLogin.cgi HTTP/1.1");
    assert_eq!(asked.body, "service=1&sid=carol-1%2F%2B%3D");
    let header = |name: &str| asked.headers[name].as_str();
    assert_eq!(header("host"), format!("127.0.0.1:{}", server.port));
    assert_eq!(header("content-type"), "application/x-www-form-urlencoded");
    assert_eq!(header("x-forwarded-for"), "192.0.2.1");
    assert_eq!(header("user-agent"), "a browser");
    // Nobody's browser
    assert!(qts.check_session(&sid("carol-1"), "", "").await.is_ok());
    let asked = server.asked().remove(0);
    assert_eq!(asked.headers["user-agent"], "DownloadCenter");
    assert!(!asked.headers.contains_key("x-forwarded-for"));

    assert_eq!(check("alice-1").await, of("alice", false));
    assert_eq!(check("mallory-1").await, Ok(None));
    // The second port is not even asked for
    assert_eq!(nas.calls(), [""; 0]);
}

#[tokio::test]
async fn no_answer_is_no_sign_out() {
    for (answer, why) in [
        (
            http("200 OK", b"<html><body>Please wait</body></html>"),
            "neither yes nor no",
        ),
        (http("200 OK", b""), "neither yes nor no"),
        (
            http("503 Service Unavailable", b"<authPassed>0</authPassed>"),
            "HTTP 503",
        ),
        (http("302 Found", b"<authPassed>0</authPassed>"), "HTTP 302"),
        (Vec::new(), "port"),
        // It breaks off before it says who is no administrator
        (
            [
                "HTTP/1.1 200 OK\r\nContent-Length: 900\r\n\r\n",
                "<QDocRoot><authPassed>1</authPassed><username>carol</username>",
            ]
            .concat()
            .into_bytes(),
            "broke off",
        ),
    ] {
        let server = Server::start(move |_| answer.clone()).await;
        let (_nas, qts) = nas_with(&server);
        let said = qts.check_session(&sid("carol-1"), "", "").await;
        let said = said.unwrap_err().to_string();
        assert!(said.contains(why), "{said}");
        assert!(!said.contains("carol"), "{said}");
    }
}

#[tokio::test]
async fn an_answer_that_is_whole_counts_even_if_the_server_miscounted() {
    let text = "HTTP/1.1 200 OK\r\nContent-Length: 900\r\n\r\n<QDocRoot><authPassed>0</authPassed></QDocRoot>";
    let server = Server::start(|_| text.into()).await;
    let (_nas, qts) = nas_with(&server);
    assert_eq!(qts.check_session(&sid("a"), "", "").await, Ok(None));
    // And one of a server that does not count
    let text = "HTTP/1.0 200 OK\r\nX: y\r\n\r\n<QDocRoot><authPassed>0</authPassed></QDocRoot>";
    let server = Server::start(|_| text.into()).await;
    let (_nas, qts) = nas_with(&server);
    assert_eq!(qts.check_session(&sid("a"), "", "").await, Ok(None));
}

#[tokio::test]
async fn a_server_that_hangs_is_given_up() {
    let server = Server::start(sign_in).await;
    server.wait();
    let nas = Nas::default();
    nas.listens(server.port, Who::Root);
    let qts = Qts::new(Place {
        answer_limit: Duration::from_millis(300),
        ..nas.place(server.port)
    });
    nas.setting("Stunnel", "Port", "1");
    let said = qts.check_session(&sid("carol-1"), "", "").await;
    assert!(said.unwrap_err().to_string().contains("no answer in time"));
    until(|| server.waiting() == 0).await;
}

/// The heart of it: a session id is worth as much as the password.
#[tokio::test]
async fn nothing_is_sent_to_a_program_that_is_not_roots() {
    let server = Server::start(|_| login(Some(("admin", true)))).await;
    let nas = Nas::default();
    nas.setting("Stunnel", "Port", "1");
    let refused = async |who: Option<Who>, why: &str| {
        if let Some(who) = who {
            nas.listens(server.port, who);
        }
        let qts = Qts::new(nas.place(server.port));
        let said = qts.check_session(&sid("carol-1"), "", "").await;
        let said = said.unwrap_err().to_string();
        assert!(
            said.contains("nothing was sent") && said.contains(why),
            "{said}"
        );
        let picture = qts.portrait(&sid("carol-1")).await.unwrap_err();
        assert!(picture.to_string().contains("nothing was sent"));
        assert_eq!(server.asked(), []);
    };
    refused(None, "nobody listens").await;
    refused(Some(Who::User(33)), "user 33 listens on it, not root").await;
    refused(Some(Who::Container), "is not QTS's").await;
    refused(Some(Who::Ghost), "is not QTS's").await;
    nas.remove("proc/net/tcp");
    refused(None, "does not say").await;
}

#[tokio::test]
async fn another_program_that_takes_the_port_later_is_noticed() {
    let server = Server::start(sign_in).await;
    let (nas, qts) = nas_with(&server);
    let check = async || qts.check_session(&sid("carol-1"), "", "").await;
    assert!(check().await.is_ok());
    // The process is looked for once per socket, the user every time
    for who in [Who::User(33), Who::Container] {
        nas.listens(server.port, who);
        assert!(check().await.is_err());
    }
    nas.listens(server.port, Who::Root);
    assert!(check().await.is_ok());
    assert_eq!(server.asked().len(), 2);
}

#[tokio::test]
async fn the_second_port_is_looked_up_once_a_minute() {
    let nas = Nas::default();
    let qts = nas.qts();
    nas.setting("Stunnel", "Port", "1");
    for _ in 0..3 {
        assert!(qts.check_session(&sid("carol-1"), "", "").await.is_err());
    }
    assert_eq!(nas.calls(), ["getcfg Stunnel Port -d 443"]);
    nas.clock.advance(Duration::from_secs(61));
    assert!(qts.check_session(&sid("carol-1"), "", "").await.is_err());
    assert_eq!(nas.calls().len(), 1);
}

#[tokio::test]
async fn profile_pictures() {
    let picture = |head: &[u8], length: usize| {
        let mut picture = head.to_vec();
        picture.resize(length, 7);
        picture
    };
    let png = picture(b"\x89PNG\r\n\x1a\n", 64);
    for (status, body, kind) in [
        ("200 OK", png.clone(), Some("image/png")),
        (
            "200 OK",
            picture(b"\xff\xd8\xff\xe0", 100),
            Some("image/jpeg"),
        ),
        ("200 OK", picture(b"GIF89a", 100), Some("image/gif")),
        ("200 OK", picture(b"BM", 100), Some("image/bmp")),
        (
            "200 OK",
            picture(b"RIFF....WEBPVP8 ", 100),
            Some("image/webp"),
        ),
        ("200 OK", picture(b"\0\0\x01\0", 100), Some("image/x-icon")),
        (
            "200 OK",
            picture(b"<svg xmlns=\"http://www.w3.org/2000/svg\">", 100),
            None,
        ),
        ("200 OK", picture(b"<html>", 100), None),
        ("200 OK", png[..63].to_vec(), None),
        ("200 OK", Vec::new(), None),
        ("404 Not Found", png.clone(), None),
    ] {
        let sent = body.clone();
        let server = Server::start(move |_| http(status, &body)).await;
        let (_nas, qts) = nas_with(&server);
        let got = qts.portrait(&sid("carol-1")).await.unwrap();
        assert_eq!(got.as_ref().map(|picture| picture.kind), kind);
        assert!(got.is_none_or(|picture| picture.data == sent));
        let line = &server.asked()[0].line;
        assert_eq!(
            line,
            "GET /cgi-bin/userConfig.cgi?func=outputBgImgTh&imgbgName=portrait.jpg&sid=carol-1 HTTP/1.1"
        );
    }
}

/// The tables of the running system, which needs Linux and root to give the
/// port to somebody else.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_tables_of_the_system() {
    use std::net::TcpListener;

    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    if !status.contains("\nUid:\t0\t0") {
        eprintln!("left out: needs root");
        return;
    }
    let server = Server::start(sign_in).await;
    let here = |port| {
        Qts::new(Place {
            login_port: port,
            ..Place::default()
        })
    };
    let said = here(server.port)
        .check_session(&sid("carol-1"), "", "")
        .await;
    assert_eq!(said.unwrap().unwrap().user, "carol");

    // Somebody else listens, for this address and for all
    for address in ["127.0.0.1", "0.0.0.0"] {
        // What a thread opens belongs to the user this one thread is
        let open = move || {
            rustix::thread::set_thread_uid(rustix::thread::Uid::from_raw(65534)).unwrap();
            TcpListener::bind((address, 0)).unwrap()
        };
        let other = std::thread::spawn(open).join().unwrap();
        let port = other.local_addr().unwrap().port();
        let said = here(port).check_session(&sid("carol-1"), "", "").await;
        let said = said.unwrap_err().to_string();
        assert!(said.contains("user 65534 listens on it"), "{said}");
    }
}
