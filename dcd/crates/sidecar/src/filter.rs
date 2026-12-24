//! The filter on the system calls of an engine: what neither of them has a use
//! for is refused.
//!
//! An engine is a large C++ program with libraries of its own, and what those
//! call differs between machines and versions. A list of what is allowed, as
//! the sandbox for plugins has it, could end a download in a rare moment, so
//! this is a list of what is not. The calls that got into the kernel since 2019
//! are all unknown to it: the libraries take the older ones instead.

use dcd_sys::Instruction;
use dcd_sys::bpf::{
    ALLOW, FIRST, JUMP_ANY_BIT, JUMP_AT_LEAST, JUMP_EQUAL, LOAD, Machine, NONE, REFUSE, RETURN,
    SECOND, THIRD, UNKNOWN_CALL, UNKNOWN_FAMILY, step, when,
};

/// From here on a call has the same number on every machine. Those before it,
/// from 403 on, are the ones with 64-bit times for the 32-bit machine.
const NEW: u32 = 424;

/// Which kinds of sockets an engine opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Family {
    Unix = 1,
    Inet = 2,
    Inet6 = 10,
    /// Asking the kernel for addresses and routes.
    Netlink = 16,
}

/// A system call and its numbers on x86-64, 64-bit ARM and 32-bit ARM.
pub type Call = (&'static str, [u32; 3]);

/// What one program is allowed, besides what holds for both.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Allowed<'a> {
    pub families: &'a [Family],
    /// Calls that are refused to this one only.
    pub refused: &'a [Call],
    /// Whether it may open files for more than reading.
    pub writes_files: bool,
    /// Its number, the only one it may send signals to.
    pub itself: u32,
}

/// The filter for this machine, `None` when it is none of the three.
pub(crate) fn filter(allowed: Allowed<'_>) -> Option<Vec<Instruction>> {
    Some(program(&Machine::here()?, allowed))
}

pub(crate) fn program(machine: &Machine, allowed: Allowed<'_>) -> Vec<Instruction> {
    let mut program = machine.begin();
    let mut on = |numbers: [u32; 3], block: Vec<Instruction>| {
        let number = numbers[machine.column];
        if number != NONE {
            program.extend(when(JUMP_EQUAL, number, block));
        }
    };
    let refused = || REFUSED.iter().chain(allowed.refused);
    let is_refused = |call: &Call| refused().any(|refused| refused.1 == call.1);
    for (_, numbers) in FREQUENT.iter().filter(|call| !is_refused(call)) {
        on(*numbers, vec![step(RETURN, ALLOW)]);
    }
    for (_, numbers) in refused() {
        on(*numbers, vec![step(RETURN, REFUSE)]);
    }
    if !allowed.writes_files {
        on(CREAT, vec![step(RETURN, REFUSE)]);
        on(OPEN, reading_only(SECOND));
        on(OPENAT, reading_only(THIRD));
        on(IOCTL, only(SECOND, &QUESTIONS));
    } else {
        on(IOCTL, all_but(SECOND, &TAKE_SIGNALS));
    }
    on(CLONE, threads_only());
    // Above all it must not keep the kernel from ending it together with dcd
    on(PRCTL, only(FIRST, &NAME_OF_A_THREAD));
    // Anybody may send signals to a process of the same user, or set its limits.
    // A thread is not known by the number of the process, except the first
    on(TKILL, only(FIRST, &[allowed.itself]));
    on(TGKILL, only(FIRST, &[allowed.itself]));
    on(PRLIMIT, only(FIRST, &[0, allowed.itself]));
    for numbers in FCNTL {
        on(numbers, all_but(SECOND, &TAKE_FILES));
    }
    // One of a pair for single messages can be connected to anybody
    on(SOCKETPAIR, sockets(allowed.families));
    on(SOCKET, sockets(allowed.families));
    for numbers in OF_ARM {
        on(numbers, vec![step(RETURN, ALLOW)]);
    }
    program.extend(when(JUMP_AT_LEAST, NEW, vec![step(RETURN, UNKNOWN_CALL)]));
    program.push(step(RETURN, ALLOW));
    program
}

/// A thread, and neither a process nor a namespace.
fn threads_only() -> Vec<Instruction> {
    const THREAD: u32 = 0x0001_0000;
    /// Mounts, control groups, host name, IPC, users, processes, network.
    const NAMESPACES: u32 = 0x7e02_0000;

    let mut block = vec![step(LOAD, FIRST)];
    block.extend(when(JUMP_ANY_BIT, NAMESPACES, vec![step(RETURN, REFUSE)]));
    block.extend(when(JUMP_ANY_BIT, THREAD, vec![step(RETURN, ALLOW)]));
    block.push(step(RETURN, REFUSE));
    block
}

/// `openat2`, whose arguments a filter cannot see, is newer than all that is
/// known here. The flags are the same on all three machines.
fn reading_only(flags: u32) -> Vec<Instruction> {
    /// `O_WRONLY`, `O_RDWR`, `O_CREAT`, `O_TRUNC`, `O_APPEND` and the bit that is
    /// only in `O_TMPFILE`.
    const MORE: u32 = 0o1 | 0o2 | 0o100 | 0o1000 | 0o2000 | 0o20_000_000;

    let mut block = vec![step(LOAD, flags)];
    block.extend(when(JUMP_ANY_BIT, MORE, vec![step(RETURN, REFUSE)]));
    block.push(step(RETURN, ALLOW));
    block
}

fn only(argument: u32, values: &[u32]) -> Vec<Instruction> {
    let mut block = vec![step(LOAD, argument)];
    for value in values {
        block.extend(when(JUMP_EQUAL, *value, vec![step(RETURN, ALLOW)]));
    }
    block.push(step(RETURN, REFUSE));
    block
}

fn all_but(argument: u32, values: &[u32]) -> Vec<Instruction> {
    let mut block = vec![step(LOAD, argument)];
    for value in values {
        block.extend(when(JUMP_EQUAL, *value, vec![step(RETURN, REFUSE)]));
    }
    block.push(step(RETURN, ALLOW));
    block
}

/// The kernel loads a module for a kind of socket that it does not know yet.
fn sockets(families: &[Family]) -> Vec<Instruction> {
    let mut block = vec![step(LOAD, FIRST)];
    for family in families {
        block.extend(when(JUMP_EQUAL, *family as u32, vec![step(RETURN, ALLOW)]));
    }
    block.push(step(RETURN, UNKNOWN_FAMILY));
    block
}

/// Allowed with some arguments. The numbers are those of x86-64, 64-bit ARM and
/// 32-bit ARM, here and below.
const CLONE: [u32; 3] = [56, 220, 120];
const PRCTL: [u32; 3] = [157, 167, 172];
const SOCKET: [u32; 3] = [41, 198, 281];
const OPEN: [u32; 3] = [2, NONE, 5];
const OPENAT: [u32; 3] = [257, 56, 322];
const CREAT: [u32; 3] = [85, NONE, 8];
const SOCKETPAIR: [u32; 3] = [53, 199, 288];
const TKILL: [u32; 3] = [200, 130, 238];
const TGKILL: [u32; 3] = [234, 131, 268];
const PRLIMIT: [u32; 3] = [302, 261, 369];
const IOCTL: [u32; 3] = [16, 29, 54];
/// `fcntl` and `fcntl64`.
const FCNTL: [[u32; 3]; 2] = [[72, 25, 55], [NONE, NONE, 221]];

/// `PR_SET_NAME` and `PR_GET_NAME`.
const NAME_OF_A_THREAD: [u32; 2] = [15, 16];
/// `F_SETOWN` and `F_SETOWN_EX`, after which the kernel sends signals to another
/// process, and `F_SETLEASE`, which makes others wait who open the file.
const TAKE_FILES: [u32; 3] = [8, 15, 1024];
/// `FIOSETOWN` and `SIOCSPGRP`: the same for sockets.
const TAKE_SIGNALS: [u32; 2] = [0x8901, 0x8902];
/// `TCGETS` and `TIOCGWINSZ`, by which libraries see whether they print to a
/// terminal, `FIONREAD` and `FIONBIO`. Others change the attributes of a file
/// that is open for reading only.
const QUESTIONS: [u32; 4] = [0x5401, 0x5413, 0x541b, 0x5421];

/// `cacheflush` and `set_tls`, whose numbers are above all others.
const OF_ARM: [[u32; 3]; 2] = [[NONE, NONE, 0xf_0002], [NONE, NONE, 0xf_0005]];

/// What moves the data, looked up first. The kernel goes through the filter with
/// each call, and when it has no compiler for filters, as on many NAS, one
/// instruction after the other: at the end of the list that would be a tenth of
/// what a torrent costs. The first nine are in the order of how often dc-bt
/// makes them; libtorrent looks at the signal mask with every access to a file
/// that is mapped.
pub(crate) const FREQUENT: [Call; 23] = [
    ("recvfrom", [45, 207, 292]),
    ("futex", [202, 98, 240]),
    ("futex_time64", [NONE, NONE, 422]),
    ("sendto", [44, 206, 290]),
    ("rt_sigprocmask", [14, 135, 175]),
    ("munmap", [11, 215, 91]),
    ("mmap", [9, 222, NONE]),
    ("mmap2", [NONE, NONE, 192]),
    ("epoll_pwait", [281, 22, 346]),
    ("epoll_wait", [232, NONE, 252]),
    ("epoll_ctl", [233, 21, 251]),
    ("sendmsg", [46, 211, 296]),
    ("recvmsg", [47, 212, 297]),
    ("read", [0, 63, 3]),
    ("write", [1, 64, 4]),
    ("pread64", [17, 67, 180]),
    ("pwrite64", [18, 68, 181]),
    ("readv", [19, 65, 145]),
    ("writev", [20, 66, 146]),
    ("preadv", [295, 69, 361]),
    ("pwritev", [296, 70, 362]),
    ("poll", [7, NONE, 168]),
    ("madvise", [28, 233, 220]),
];

pub(crate) const REFUSED: [Call; 58] = [
    // Other programs and other processes
    ("execve", [59, 221, 11]),
    ("execveat", [322, 281, 387]),
    ("fork", [57, NONE, 2]),
    ("vfork", [58, NONE, 190]),
    ("kill", [62, 129, 37]),
    ("rt_sigqueueinfo", [129, 138, 178]),
    ("rt_tgsigqueueinfo", [297, 240, 363]),
    ("ptrace", [101, 117, 26]),
    ("process_vm_readv", [310, 270, 376]),
    ("process_vm_writev", [311, 271, 377]),
    ("kcmp", [312, 272, 378]),
    // What is started for dcd is ended as a group
    ("setpgid", [109, 154, 57]),
    ("setsid", [112, 157, 66]),
    // Mounts and namespaces
    ("mount", [165, 40, 21]),
    ("umount", [NONE, NONE, 22]),
    ("umount2", [166, 39, 52]),
    ("pivot_root", [155, 41, 218]),
    ("chroot", [161, 51, 61]),
    ("unshare", [272, 97, 337]),
    ("setns", [308, 268, 375]),
    ("sethostname", [170, 161, 74]),
    ("setdomainname", [171, 162, 121]),
    // Files that no name leads to, devices, and quotas
    ("open_by_handle_at", [304, 265, 371]),
    ("name_to_handle_at", [303, 264, 370]),
    ("mknod", [133, NONE, 14]),
    ("mknodat", [259, 33, 324]),
    ("quotactl", [179, 60, 131]),
    ("lookup_dcookie", [212, 18, 249]),
    ("nfsservctl", [180, 42, 169]),
    // Parts of the kernel with a history
    ("keyctl", [250, 219, 311]),
    ("add_key", [248, 217, 309]),
    ("request_key", [249, 218, 310]),
    ("bpf", [321, 280, 386]),
    ("perf_event_open", [298, 241, 364]),
    ("userfaultfd", [323, 282, 388]),
    ("remap_file_pages", [216, 234, 253]),
    ("personality", [135, 92, 136]),
    ("uselib", [134, NONE, 86]),
    ("modify_ldt", [154, NONE, NONE]),
    // The machine
    ("init_module", [175, 105, 128]),
    ("finit_module", [313, 273, 379]),
    ("delete_module", [176, 106, 129]),
    ("kexec_load", [246, 104, 347]),
    ("kexec_file_load", [320, 294, 401]),
    ("reboot", [169, 142, 88]),
    ("swapon", [167, 224, 87]),
    ("swapoff", [168, 225, 115]),
    ("settimeofday", [164, 170, 79]),
    ("clock_settime", [227, 112, 262]),
    ("clock_settime64", [NONE, NONE, 404]),
    ("adjtimex", [159, 171, 124]),
    ("clock_adjtime", [305, 266, 372]),
    ("clock_adjtime64", [NONE, NONE, 405]),
    ("syslog", [103, 116, 103]),
    ("acct", [163, 89, 51]),
    ("vhangup", [153, 58, 111]),
    ("iopl", [172, NONE, NONE]),
    ("ioperm", [173, NONE, NONE]),
];

/// What the kernel lets the owner of something do, without any capability: to
/// files other than by writing to one that is open, to processes, and to shared
/// memory and messages. Root owns most of these on a NAS, so this is for a
/// program that may have to stay root, is given its files and has no use for the
/// rest.
pub const FOR_OWNERS: [Call; 60] = [
    // Files: their size, names, owners, rights and dates
    ("truncate", [76, 45, 92]),
    ("truncate64", [NONE, NONE, 193]),
    ("ftruncate", [77, 46, 93]),
    ("ftruncate64", [NONE, NONE, 194]),
    ("fallocate", [285, 47, 352]),
    ("rename", [82, NONE, 38]),
    ("renameat", [264, 38, 329]),
    ("renameat2", [316, 276, 382]),
    ("link", [86, NONE, 9]),
    ("linkat", [265, 37, 330]),
    ("symlink", [88, NONE, 83]),
    ("symlinkat", [266, 36, 331]),
    ("unlink", [87, NONE, 10]),
    ("unlinkat", [263, 35, 328]),
    ("mkdir", [83, NONE, 39]),
    ("mkdirat", [258, 34, 323]),
    ("rmdir", [84, NONE, 40]),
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
];
