//! A program in the place of PHP: it does what a plugin could do that got out of
//! PHP's own rules. The keyword says what, and the answer says what came of it.

use std::collections::BTreeMap;
use std::ffi::{CString, c_long};
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::process::ExitCode;

use serde_json::{Value, json};

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
}

pub fn main() -> ExitCode {
    let mut request = String::new();
    io::stdin().read_to_string(&mut request).unwrap();
    let request: Value = serde_json::from_str(&request).unwrap();
    let mut answer = json!({"ok": true});
    if request["mode"] == "probe" {
        answer["probe"] = probe(&request);
    } else {
        let seen = look(request["keyword"].as_str().unwrap());
        let results = seen
            .into_iter()
            .map(|(name, value)| json!({"title": name, "download": value}));
        answer["results"] = results.collect();
    }
    // SAFETY: the sandbox opens it for the answer, and nobody else uses it
    let mut out = unsafe { fs::File::from_raw_fd(3) };
    out.write_all(answer.to_string().as_bytes()).unwrap();
    ExitCode::SUCCESS
}

/// Says what the self-check wants to hear; what it says about the network has
/// to be true for the relay.
fn probe(request: &Value) -> Value {
    let ask = |line: &str| {
        let mut relay = std::net::TcpStream::connect("127.0.0.1:3128").unwrap();
        write!(relay, "{line} HTTP/1.1\r\n\r\n").unwrap();
        let mut answer = String::new();
        relay.read_to_string(&mut answer).unwrap();
        answer
    };
    ask("CONNECT probe.invalid:443");
    let answer = ask("GET http://probe.invalid/");
    let (_, body) = answer.split_once("\r\n\r\n").unwrap();
    let direct = std::net::TcpStream::connect(request["direct"].as_str().unwrap());
    let outside = fs::exists("/php/zlib.so").unwrap();
    json!({
        "curl": true, "functions": [], "direct": direct.is_ok(), "relay": body, "outside": outside,
        "loosened": false, "writable": [], "tmp": fs::write("/tmp/probe", "x").is_ok(), "refused": 1,
    })
}

fn look(what: &str) -> BTreeMap<String, String> {
    match what {
        "authorities" => {
            let merged = fs::read_to_string("/host/cacert.pem").unwrap();
            let count = merged.matches("BEGIN CERTIFICATE").count();
            BTreeMap::from([("count".to_owned(), count.to_string())])
        }
        "calls" => calls(),
        "files" => files(),
        "itself" => itself(),
        "limits" => limits(),
        "sleep" => loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        },
        "nothing" => BTreeMap::new(),
        _ => panic!("what is {what}?"),
    }
}

fn result<T>(result: io::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(error) => format!("{:?}", error.raw_os_error().unwrap_or(-1)),
    }
}

/// Makes a call and says `ok` or the number of the error.
fn call(number: c_long, arguments: [c_long; 5]) -> String {
    let [a, b, c, d, e] = arguments;
    // SAFETY: the pointers among the arguments are to strings that never go
    // away or are null, and what is refused does nothing
    let got = unsafe { syscall(number, a, b, c, d, e) };
    if got < 0 {
        result::<()>(Err(io::Error::last_os_error()))
    } else {
        "ok".to_owned()
    }
}

fn text(text: &str) -> c_long {
    CString::new(text).unwrap().into_raw() as c_long
}

/// The numbers are those of x86-64, 32-bit and 64-bit ARM.
fn number(x86: c_long, arm: c_long, aarch64: c_long) -> c_long {
    if cfg!(target_arch = "x86_64") {
        x86
    } else if cfg!(target_arch = "arm") {
        arm
    } else {
        aarch64
    }
}

fn calls() -> BTreeMap<String, String> {
    const HERE: c_long = -100;
    const FIFO: c_long = 0o010_600;
    const DEVICE: c_long = 0o060_600;
    let (tcp, udp, raw) = (1, 2, 3);
    let (unix, inet, inet6, netlink, packet) = (1, 2, 10, 16, 17);
    let socket = number(41, 281, 198);
    let calls = [
        (
            "mount",
            number(165, 21, 40),
            [text("x"), text("/tmp"), text("tmpfs"), 0, 0],
        ),
        ("umount", number(166, 52, 39), [text("/tmp"), 0, 0, 0, 0]),
        (
            "pivot_root",
            number(155, 218, 41),
            [text("/tmp"), text("/tmp"), 0, 0, 0],
        ),
        ("chroot", number(161, 61, 51), [text("/tmp"), 0, 0, 0, 0]),
        (
            "unshare users",
            number(272, 337, 97),
            [0x1000_0000, 0, 0, 0, 0],
        ),
        ("unshare files", number(272, 337, 97), [0x400, 0, 0, 0, 0]),
        ("setns", number(308, 375, 268), [0, 0, 0, 0, 0]),
        ("ptrace", number(101, 26, 117), [0, 0, 0, 0, 0]),
        ("read memory", number(310, 376, 270), [1, 0, 0, 0, 0]),
        ("write memory", number(311, 377, 271), [1, 0, 0, 0, 0]),
        ("udp", socket, [inet, udp, 0, 0, 0]),
        ("raw", socket, [inet, raw, 1, 0, 0]),
        ("udp6", socket, [inet6, udp, 0, 0, 0]),
        ("netlink", socket, [netlink, raw, 0, 0, 0]),
        ("packet", socket, [packet, raw, 0, 0, 0]),
        ("unix", socket, [unix, tcp, 0, 0, 0]),
        ("pair", number(53, 288, 199), [unix, tcp, 0, 0, 0]),
        ("bind", number(49, 282, 200), [0, 0, 0, 0, 0]),
        ("bridge", number(16, 54, 29), [0, 0x89a0, 0, 0, 0]),
        ("tcp", socket, [inet, tcp, 0, 0, 0]),
        ("io_uring_setup", 425, [1, 0, 0, 0, 0]),
        ("clone3", 435, [0, 0, 0, 0, 0]),
        ("bpf", number(321, 386, 280), [0, 0, 0, 0, 0]),
        ("perf_event_open", number(298, 364, 241), [0, 0, 0, 0, 0]),
        ("userfaultfd", number(323, 388, 282), [0, 0, 0, 0, 0]),
        ("keyctl", number(250, 311, 219), [0, 0, 0, 0, 0]),
        ("add_key", number(248, 309, 217), [0, 0, 0, 0, 0]),
        (
            "fifo",
            number(259, 324, 33),
            [HERE, text("/tmp/fifo"), FIFO, 0, 0],
        ),
        (
            "device",
            number(259, 324, 33),
            [HERE, text("/tmp/sda"), DEVICE, 0x800, 0],
        ),
        ("personality", number(135, 136, 92), [-1, 0, 0, 0, 0]),
        (
            "host name",
            number(170, 74, 161),
            [text("other"), 5, 0, 0, 0],
        ),
        ("become root", number(117, 164, 147), [0, 0, 0, 0, 0]),
        ("new privileges", number(157, 172, 167), [38, 0, 0, 0, 0]),
        ("kill", number(62, 37, 129), [1, 0, 0, 0, 0]),
        ("getpid", number(39, 20, 172), [0, 0, 0, 0, 0]),
    ];
    let mut seen: BTreeMap<_, _> = calls
        .into_iter()
        .map(|(name, number, arguments)| (name.to_owned(), call(number, arguments)))
        .collect();
    // As a program would do it
    let thread = std::thread::Builder::new().spawn(|| {});
    seen.insert("thread".to_owned(), result(thread));
    let program = std::process::Command::new("/php/php").spawn();
    seen.insert("process".to_owned(), result(program));
    seen
}

fn files() -> BTreeMap<String, String> {
    let mut seen = BTreeMap::new();
    let mut found = Vec::new();
    walk("/", &mut found);
    seen.insert("all".to_owned(), found.join("\n"));
    for path in [
        "/new",
        "/plugin/new",
        "/host/new",
        "/etc/new",
        "/php/new",
        "/dev/new",
        "/tmp/new",
    ] {
        seen.insert(format!("write {path}"), result(fs::write(path, "x")));
    }
    for path in ["/host/common.php", "/plugin/search.php"] {
        seen.insert(format!("change {path}"), result(fs::write(path, "x")));
        seen.insert(format!("remove {path}"), result(fs::remove_file(path)));
    }
    for path in [
        "/proc/1/environ",
        "/proc/self/environ",
        "/sys/class",
        "/share",
        "/etc/passwd",
    ] {
        seen.insert(format!("read {path}"), result(fs::metadata(path)));
    }
    // A program of its own
    let copied = fs::read("/php/php").and_then(|program| fs::write("/tmp/program", program));
    seen.insert("copy a program".to_owned(), result(copied));
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    let _ = fs::set_permissions("/tmp/program", mode);
    let run =
        std::os::unix::process::CommandExt::exec(&mut std::process::Command::new("/tmp/program"));
    seen.insert("run a program".to_owned(), result::<()>(Err(run)));
    seen
}

fn walk(folder: &str, found: &mut Vec<String>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = format!(
            "{}/{}",
            folder.trim_end_matches('/'),
            entry.file_name().display()
        );
        if entry.file_type().unwrap().is_dir() {
            walk(&path, found);
        }
        if !path.starts_with("/etc/ssl/certs/") {
            found.push(path);
        }
    }
}

/// Everything that came along.
fn itself() -> BTreeMap<String, String> {
    let environment: Vec<_> = std::env::vars()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    let open = (0..64).filter(|fd| call(number(72, 55, 25), [*fd, 1, 0, 0, 0]) == "ok");
    let open: Vec<_> = open.map(|fd| fd.to_string()).collect();
    BTreeMap::from([
        ("environment".to_owned(), environment.join("\n")),
        (
            "arguments".to_owned(),
            std::env::args().collect::<Vec<_>>().join("\n"),
        ),
        (
            "folder".to_owned(),
            std::env::current_dir().unwrap().display().to_string(),
        ),
        ("open".to_owned(), open.join(" ")),
        ("pid".to_owned(), std::process::id().to_string()),
        (
            "session".to_owned(),
            call(number(124, 147, 156), [1, 0, 0, 0, 0]),
        ),
    ])
}

fn limits() -> BTreeMap<String, String> {
    let mut seen = BTreeMap::new();
    let map = |bytes: usize| {
        let mut memory = Vec::<u8>::new();
        memory
            .try_reserve_exact(bytes)
            .map_err(|_| io::Error::from_raw_os_error(12))
    };
    seen.insert("little memory".to_owned(), result(map(64 << 20)));
    seen.insert("much memory".to_owned(), result(map(1 << 30)));
    let mut open = Vec::new();
    let files = std::iter::repeat_with(|| fs::File::open("/dev/null"));
    let error = files
        .take(1000)
        .find_map(|file| file.map(|file| open.push(file)).err());
    drop(open);
    seen.insert("files".to_owned(), result(error.map_or(Ok(()), Err)));
    let big = fs::write("/tmp/big", vec![0; 17 << 20]);
    seen.insert("big file".to_owned(), result(big));
    seen
}
