//! What dc-bt is started with, and kept from.

use std::path::Path;

use dcd_sidecar::{Account, Call, CapabilitySet, Family, Limit, Program, Resource, Signal};

/// The user dc-bt runs as, and the one for a development instance: programs of
/// the same user can reach each other.
pub const USER: u32 = 59996;
pub const DEVELOPER: u32 = 59992;

/// Descriptors: a folder for each torrent, and the connections of all of them.
const DESCRIPTORS: u64 = 65536;

/// `data` is the folder with all of the daemon's data. `below_1024`: it is to
/// listen on such a port.
pub fn program(path: &Path, data: &Path, user: Account, below_1024: bool) -> Program {
    Program {
        name: "dc-bt",
        path: path.to_owned(),
        arguments: Vec::new(),
        log: data.join("logs/dc-bt.log"),
        user,
        keep: if below_1024 {
            CapabilitySet::NET_BIND_SERVICE
        } else {
            CapabilitySet::empty()
        },
        limits: vec![(Resource::OpenFiles, Limit::both(DESCRIPTORS))],
        // It notices by itself, and has nothing to save then
        at_the_end: Signal::KILL,
        // The C library looks up the names of interfaces with a Unix socket, and
        // addresses and routes come over netlink
        families: vec![Family::Unix, Family::Inet, Family::Inet6, Family::Netlink],
        refused: &REFUSED,
        writes_files: true,
        view: Some(data.join("run/dc-bt.view")),
    }
}

/// What the kernel lets an owner do and dc-bt has no use for, in the folders it
/// is given: it does not see any others. It makes folders
/// and files, sets their size, and renames and deletes in its state folder;
/// other names and other owners are dcd's to give. The numbers are those of
/// x86-64, 64-bit ARM and 32-bit ARM.
const REFUSED: [Call; 50] = [
    ("link", [86, NONE, 9]),
    ("linkat", [265, 37, 330]),
    ("symlink", [88, NONE, 83]),
    ("symlinkat", [266, 36, 331]),
    ("chmod", [90, NONE, 15]),
    ("fchmod", [91, 52, 94]),
    ("fchmodat", [268, 53, 333]),
    ("chown", [92, NONE, 182]),
    ("chown32", [NONE, NONE, 212]),
    ("lchown", [94, NONE, 16]),
    ("lchown32", [NONE, NONE, 198]),
    ("fchown", [93, 55, 95]),
    ("fchown32", [NONE, NONE, 207]),
    ("fchownat", [260, 54, 325]),
    ("utime", [132, NONE, NONE]),
    ("utimes", [235, NONE, 269]),
    ("futimesat", [261, NONE, 326]),
    ("utimensat", [280, 88, 348]),
    ("utimensat_time64", [NONE, NONE, 412]),
    ("setxattr", [188, 5, 226]),
    ("lsetxattr", [189, 6, 227]),
    ("fsetxattr", [190, 7, 228]),
    ("removexattr", [197, 14, 235]),
    ("lremovexattr", [198, 15, 236]),
    ("fremovexattr", [199, 16, 237]),
    // Processes: when they run, and where their memory is
    ("setpriority", [141, 140, 97]),
    ("ioprio_set", [251, 30, 314]),
    ("sched_setparam", [142, 118, 154]),
    ("sched_setscheduler", [144, 119, 156]),
    ("sched_setaffinity", [203, 122, 241]),
    ("sched_setattr", [314, 274, 380]),
    ("migrate_pages", [256, 238, 400]),
    ("move_pages", [279, 239, 344]),
    // What processes share by a number or a name
    ("shmget", [29, 194, 307]),
    ("shmat", [30, 196, 305]),
    ("shmctl", [31, 195, 308]),
    ("shmdt", [67, 197, 306]),
    ("semget", [64, 190, 299]),
    ("semop", [65, 193, 298]),
    ("semctl", [66, 191, 300]),
    ("semtimedop", [220, 192, 312]),
    ("semtimedop_time64", [NONE, NONE, 420]),
    ("msgget", [68, 186, 303]),
    ("msgsnd", [69, 189, 301]),
    ("msgrcv", [70, 188, 302]),
    ("msgctl", [71, 187, 304]),
    ("mq_open", [240, 180, 274]),
    ("mq_unlink", [241, 181, 275]),
    ("mq_notify", [244, 184, 278]),
    ("mq_getsetattr", [245, 185, 279]),
];

/// There is no such call.
const NONE: u32 = u32::MAX;
