//! The filter on the system calls of PHP: a BPF program with the calls that are
//! allowed, made here from a table with a column for each architecture.
//!
//! PHP keeps to files, its own memory and TCP. What else a kernel can do is
//! refused without having to be known: most ways out of a sandbox lead through
//! a call that a search has no use for.

use std::io;

use dcd_sys::Instruction;
use dcd_sys::bpf::{
    ALLOW, FIRST, JUMP_AT_LEAST, JUMP_EQUAL, KEEP_BITS, LOAD, Machine, NONE, NOT_FOR_THIS, REFUSE,
    RETURN, SECOND, THIRD, UNKNOWN_CALL, UNKNOWN_FAMILY, step, when,
};

/// Newer calls, with the same number everywhere. A C library that hears that
/// one is unknown takes the older one instead.
const NEW: u32 = 403;

/// Puts the filter on this process for good. Without numbers for its
/// architecture there is no sandbox.
pub(crate) fn install() -> io::Result<()> {
    let machine = Machine::here().ok_or(io::ErrorKind::Unsupported)?;
    dcd_sys::filter_calls(&program(&machine))
}

pub(crate) fn program(machine: &Machine) -> Vec<Instruction> {
    let number = |numbers: [u32; 3]| numbers[machine.column];
    let mut program = machine.begin();
    for (_, numbers) in ALLOWED {
        if number(numbers) != NONE {
            let allow = vec![step(RETURN, ALLOW)];
            program.extend(when(JUMP_EQUAL, number(numbers), allow));
        }
    }
    program.extend(when(JUMP_EQUAL, number(SOCKET), socket()));
    program.extend(when(JUMP_EQUAL, number(IOCTL), ioctl()));
    for numbers in OPTIONS {
        program.extend(when(JUMP_EQUAL, number(numbers), option()));
    }
    let unknown = vec![step(RETURN, UNKNOWN_CALL)];
    program.extend(when(JUMP_AT_LEAST, NEW, unknown));
    program.push(step(RETURN, REFUSE));
    program
}

/// TCP over IPv4, which is how the relay is reached. The kernel loads a module
/// for a kind of socket that it does not know yet.
fn socket() -> Vec<Instruction> {
    const INET: u32 = 2;
    const STREAM: u32 = 1;
    const TCP: u32 = 6;
    /// Non-blocking and close-on-exec come with the type.
    const FLAGS: u32 = 0x800 | 0x8_0000;

    let mut protocol = vec![step(LOAD, THIRD)];
    for number in [0, TCP] {
        protocol.extend(when(JUMP_EQUAL, number, vec![step(RETURN, ALLOW)]));
    }
    protocol.push(step(RETURN, REFUSE));
    let mut kind = vec![step(LOAD, SECOND), step(KEEP_BITS, !FLAGS)];
    kind.extend(when(JUMP_EQUAL, STREAM, protocol));
    kind.push(step(RETURN, REFUSE));
    let mut family = vec![step(LOAD, FIRST)];
    family.extend(when(JUMP_EQUAL, INET, kind));
    family.push(step(RETURN, UNKNOWN_FAMILY));
    family
}

/// Asking whether something is a terminal or has bytes waiting, and not to wait
/// for it. Drivers and the network have thousands more.
fn ioctl() -> Vec<Instruction> {
    const TCGETS: u32 = 0x5401;
    const FIONREAD: u32 = 0x541b;
    const FIONBIO: u32 = 0x5421;

    let mut block = vec![step(LOAD, SECOND)];
    for command in [TCGETS, FIONREAD, FIONBIO] {
        block.extend(when(JUMP_EQUAL, command, vec![step(RETURN, ALLOW)]));
    }
    block.push(step(RETURN, NOT_FOR_THIS));
    block
}

/// The options of a connection that every program uses: time limits, sizes, what
/// went wrong, and when to send. Others attach programs to it or load modules.
fn option() -> Vec<Instruction> {
    const SOCKET: u32 = 1;
    const TCP: u32 = 6;
    /// The first after the time limits, and those limits with 64 bits.
    const ATTACH_FILTER: u32 = 26;
    const LIMITS: [u32; 2] = [66, 67];
    /// The first of TCP after `TCP_USER_TIMEOUT`.
    const REPAIR: u32 = 19;
    /// Another algorithm, and signatures.
    const NOT_OF_TCP: [u32; 2] = [13, 14];

    let allow = || vec![step(RETURN, ALLOW)];
    let refuse = || vec![step(RETURN, NOT_FOR_THIS)];
    let mut socket = vec![step(LOAD, THIRD)];
    for option in LIMITS {
        socket.extend(when(JUMP_EQUAL, option, allow()));
    }
    socket.extend(when(JUMP_AT_LEAST, ATTACH_FILTER, refuse()));
    socket.extend(allow());
    let mut tcp = vec![step(LOAD, THIRD)];
    for option in NOT_OF_TCP {
        tcp.extend(when(JUMP_EQUAL, option, refuse()));
    }
    tcp.extend(when(JUMP_AT_LEAST, REPAIR, refuse()));
    tcp.extend(allow());
    let mut block = vec![step(LOAD, SECOND)];
    block.extend(when(JUMP_EQUAL, SOCKET, socket));
    block.extend(when(JUMP_EQUAL, TCP, tcp));
    block.extend(refuse());
    block
}

/// Allowed with some arguments. The numbers are those of x86-64, 64-bit ARM and
/// 32-bit ARM, here and below.
const SOCKET: [u32; 3] = [41, 198, 281];
const IOCTL: [u32; 3] = [16, 29, 54];
/// Asking for an option of a connection, and setting it.
const OPTIONS: [[u32; 3]; 2] = [[55, 209, 295], [54, 208, 294]];

/// Allowed with any arguments. PHP of another version, with another C library
/// and on another architecture has the same intentions and finds other calls
/// for them, so all calls for one intention are here.
pub(crate) const ALLOWED: [(&str, [u32; 3]); 119] = [
    // Reading and writing
    ("read", [0, 63, 3]),
    ("write", [1, 64, 4]),
    ("readv", [19, 65, 145]),
    ("writev", [20, 66, 146]),
    ("pread64", [17, 67, 180]),
    ("pwrite64", [18, 68, 181]),
    ("open", [2, NONE, 5]),
    ("openat", [257, 56, 322]),
    ("close", [3, 57, 6]),
    ("lseek", [8, 62, 19]),
    ("_llseek", [NONE, NONE, 140]),
    ("copy_file_range", [326, 285, 391]),
    ("ftruncate", [77, 46, 93]),
    ("ftruncate64", [NONE, NONE, 194]),
    ("fsync", [74, 82, 118]),
    ("flock", [73, 32, 143]),
    ("fcntl", [72, 25, 55]),
    ("fcntl64", [NONE, NONE, 221]),
    ("dup", [32, 23, 41]),
    ("dup2", [33, NONE, 63]),
    ("dup3", [292, 24, 358]),
    ("pipe", [22, NONE, 42]),
    ("pipe2", [293, 59, 359]),
    ("eventfd2", [290, 19, 356]),
    // Names of files
    ("stat", [4, NONE, 106]),
    ("stat64", [NONE, NONE, 195]),
    ("lstat", [6, NONE, 107]),
    ("lstat64", [NONE, NONE, 196]),
    ("fstat", [5, 80, 108]),
    ("fstat64", [NONE, NONE, 197]),
    ("newfstatat", [262, 79, 327]),
    ("statx", [332, 291, 397]),
    ("access", [21, NONE, 33]),
    ("faccessat", [269, 48, 334]),
    ("readlink", [89, NONE, 85]),
    ("readlinkat", [267, 78, 332]),
    ("getdents", [78, NONE, 141]),
    ("getdents64", [217, 61, 217]),
    ("getcwd", [79, 17, 183]),
    ("chdir", [80, 49, 12]),
    ("mkdir", [83, NONE, 39]),
    ("mkdirat", [258, 34, 323]),
    ("rmdir", [84, NONE, 40]),
    ("unlink", [87, NONE, 10]),
    ("unlinkat", [263, 35, 328]),
    ("rename", [82, NONE, 38]),
    ("renameat", [264, 38, 329]),
    ("renameat2", [316, 276, 382]),
    ("umask", [95, 166, 60]),
    ("chmod", [90, NONE, 15]),
    ("fchmod", [91, 52, 94]),
    ("fchmodat", [268, 53, 333]),
    ("utime", [132, NONE, NONE]),
    ("utimes", [235, NONE, 269]),
    ("utimensat", [280, 88, 348]),
    ("utimensat_time64", [NONE, NONE, 412]),
    // Memory
    ("brk", [12, 214, 45]),
    ("mmap", [9, 222, 192]),
    ("munmap", [11, 215, 91]),
    ("mremap", [25, 216, 163]),
    ("mprotect", [10, 226, 125]),
    ("madvise", [28, 233, 220]),
    // Time, and waiting
    ("clock_gettime", [228, 113, 263]),
    ("clock_gettime64", [NONE, NONE, 403]),
    ("clock_getres", [229, 114, 264]),
    ("clock_getres_time64", [NONE, NONE, 406]),
    ("gettimeofday", [96, 169, 78]),
    ("time", [201, NONE, NONE]),
    ("getrusage", [98, 165, 77]),
    ("nanosleep", [35, 101, 162]),
    ("clock_nanosleep", [230, 115, 265]),
    ("clock_nanosleep_time64", [NONE, NONE, 407]),
    ("setitimer", [38, 103, 104]),
    ("poll", [7, NONE, 168]),
    ("ppoll", [271, 73, 336]),
    ("ppoll_time64", [NONE, NONE, 414]),
    ("select", [23, NONE, 142]),
    ("pselect6", [270, 72, 335]),
    ("pselect6_time64", [NONE, NONE, 413]),
    ("futex", [202, 98, 240]),
    ("futex_time64", [NONE, NONE, 422]),
    ("sched_yield", [24, 124, 158]),
    ("restart_syscall", [219, 128, 0]),
    // Its own signals
    ("rt_sigaction", [13, 134, 174]),
    ("rt_sigprocmask", [14, 135, 175]),
    ("rt_sigreturn", [15, 139, 173]),
    ("sigreturn", [NONE, NONE, 119]),
    ("sigaltstack", [131, 132, 186]),
    // Itself. PHP is started when the filter is there already, and nothing else
    // in the sandbox can be
    ("execve", [59, 221, 11]),
    ("exit", [60, 93, 1]),
    ("exit_group", [231, 94, 248]),
    ("getpid", [39, 172, 20]),
    ("getppid", [110, 173, 64]),
    ("gettid", [186, 178, 224]),
    ("getuid", [102, 174, 199]),
    ("geteuid", [107, 175, 201]),
    ("getgid", [104, 176, 200]),
    ("getegid", [108, 177, 202]),
    ("uname", [63, 160, 122]),
    ("getrlimit", [97, 163, 191]),
    ("prlimit64", [302, 261, 369]),
    ("sched_getaffinity", [204, 123, 242]),
    ("getrandom", [318, 278, 384]),
    ("arch_prctl", [158, NONE, NONE]),
    ("set_tls", [NONE, NONE, 0xf_0005]),
    ("cacheflush", [NONE, NONE, 0xf_0002]),
    ("set_tid_address", [218, 96, 256]),
    ("set_robust_list", [273, 99, 338]),
    ("rseq", [334, 293, 398]),
    // The connection to the relay
    ("connect", [42, 203, 283]),
    ("getsockname", [51, 204, 286]),
    ("getpeername", [52, 205, 287]),
    ("send", [NONE, NONE, 289]),
    ("sendto", [44, 206, 290]),
    ("sendmsg", [46, 211, 296]),
    ("recv", [NONE, NONE, 291]),
    ("recvfrom", [45, 207, 292]),
    ("recvmsg", [47, 212, 297]),
    ("shutdown", [48, 210, 293]),
];
