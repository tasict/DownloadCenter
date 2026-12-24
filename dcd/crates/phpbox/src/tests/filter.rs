//! The filter, run here for the calls of all three architectures the way the
//! kernel runs it. `tests/sandbox` asks a real kernel about this one.

use std::collections::BTreeSet;

use dcd_sys::bpf::{
    AARCH64, ALLOW, ARM, Call, KILL, Machine, NOT_FOR_THIS, REFUSE, UNKNOWN_CALL, UNKNOWN_FAMILY,
    X86_64, run,
};

use crate::filter::{ALLOWED, program};

const NONE: u32 = u32::MAX;
const MACHINES: [Machine; 3] = [X86_64, AARCH64, ARM];

/// What the filter up to 1.5.1 refused, which let everything else through.
const REFUSED: [(&str, [u32; 3]); 53] = [
    ("unshare", [272, 97, 337]),
    ("setns", [308, 268, 375]),
    ("mount", [165, 40, 21]),
    ("umount2", [166, 39, 52]),
    ("pivot_root", [155, 41, 218]),
    ("chroot", [161, 51, 61]),
    ("open_tree", [428, 428, 428]),
    ("move_mount", [429, 429, 429]),
    ("fsopen", [430, 430, 430]),
    ("fsconfig", [431, 431, 431]),
    ("fsmount", [432, 432, 432]),
    ("fspick", [433, 433, 433]),
    ("mount_setattr", [442, 442, 442]),
    ("ptrace", [101, 117, 26]),
    ("process_vm_readv", [310, 270, 376]),
    ("process_vm_writev", [311, 271, 377]),
    ("keyctl", [250, 219, 311]),
    ("add_key", [248, 217, 309]),
    ("request_key", [249, 218, 310]),
    ("bpf", [321, 280, 386]),
    ("perf_event_open", [298, 241, 364]),
    ("userfaultfd", [323, 282, 388]),
    ("io_uring_setup", [425, 425, 425]),
    ("io_uring_enter", [426, 426, 426]),
    ("io_uring_register", [427, 427, 427]),
    ("kexec_load", [246, 104, 347]),
    ("kexec_file_load", [320, 294, 401]),
    ("init_module", [175, 105, 128]),
    ("finit_module", [313, 273, 379]),
    ("delete_module", [176, 106, 129]),
    ("open_by_handle_at", [304, 265, 371]),
    ("name_to_handle_at", [303, 264, 370]),
    ("mknod", [133, NONE, 14]),
    ("mknodat", [259, 33, 324]),
    ("swapon", [167, 224, 87]),
    ("swapoff", [168, 225, 115]),
    ("reboot", [169, 142, 88]),
    ("settimeofday", [164, 170, 79]),
    ("clock_settime", [227, 112, 262]),
    ("clock_settime64", [NONE, NONE, 404]),
    ("adjtimex", [159, 171, 124]),
    ("clock_adjtime", [305, 266, 372]),
    ("clock_adjtime64", [NONE, NONE, 405]),
    ("personality", [135, 92, 136]),
    ("syslog", [103, 116, 103]),
    ("acct", [163, 89, 51]),
    ("quotactl", [179, 60, 131]),
    ("lookup_dcookie", [212, 18, 249]),
    ("vhangup", [153, 58, 111]),
    ("uselib", [134, NONE, 86]),
    ("iopl", [172, NONE, NONE]),
    ("ioperm", [173, NONE, NONE]),
    ("modify_ldt", [154, NONE, NONE]),
];

/// What it did not know about, or allowed.
const REFUSED_NOW: [(&str, [u32; 3]); 22] = [
    ("clone", [56, 220, 120]),
    ("clone3", [435, 435, 435]),
    ("fork", [57, NONE, 2]),
    ("vfork", [58, NONE, 190]),
    ("execveat", [322, 281, 387]),
    ("kill", [62, 129, 37]),
    ("tgkill", [234, 131, 268]),
    ("prctl", [157, 167, 172]),
    ("seccomp", [317, 277, 383]),
    ("setrlimit", [160, 164, 75]),
    ("setuid", [105, 146, 213]),
    ("setresuid", [117, 147, 208]),
    ("capset", [126, 91, 185]),
    ("memfd_create", [319, 279, 385]),
    ("splice", [275, 76, 340]),
    ("vmsplice", [278, 75, 343]),
    ("symlinkat", [266, 36, 331]),
    ("linkat", [265, 37, 330]),
    ("bind", [49, 200, 282]),
    ("listen", [50, 201, 284]),
    ("socketpair", [53, 199, 288]),
    ("pidfd_open", [434, 434, 434]),
];

fn ask(machine: &Machine, number: u32, arguments: [u64; 3]) -> u32 {
    let [a, b, c] = arguments;
    let call = Call {
        architecture: machine.architecture,
        number,
        arguments: [a, b, c, 0, 0, 0],
    };
    run(&program(machine), &call)
}

/// Every call there is, and nothing but the table gets through.
#[test]
fn only_what_is_listed() {
    for machine in &MACHINES {
        let listed = ALLOWED.iter().map(|(_, numbers)| numbers[machine.column]);
        let listed: Vec<u32> = listed.filter(|number| *number != NONE).collect();
        let allowed: BTreeSet<u32> = listed.iter().copied().collect();
        assert_eq!(allowed.len(), listed.len(), "a number is there twice");
        let program = program(machine);
        assert!(program.len() < 4096);
        for number in (0..1000).chain(0xf_0000..0xf_0010) {
            let call = Call {
                architecture: machine.architecture,
                number,
                arguments: [u64::MAX; 6],
            };
            let answer = run(&program, &call);
            if allowed.contains(&number) {
                assert_eq!(answer, ALLOW, "{number}");
            } else {
                let refused = [REFUSE, UNKNOWN_CALL, UNKNOWN_FAMILY, NOT_FOR_THIS];
                assert!(refused.contains(&answer), "{number}: {answer:#x}");
                assert_eq!(answer == UNKNOWN_CALL, number >= 403, "{number}");
            }
        }
    }
}

#[test]
fn nothing_dangerous_is_listed() {
    for machine in &MACHINES {
        for (name, numbers) in REFUSED.iter().chain(&REFUSED_NOW) {
            let number = numbers[machine.column];
            if number != NONE {
                let answer = ask(machine, number, [0; 3]);
                assert!(
                    [REFUSE, UNKNOWN_CALL].contains(&answer),
                    "{name}: {answer:#x}"
                );
            }
        }
    }
}

/// A 64-bit kernel runs programs of the 32-bit machine too, where the numbers
/// mean something else.
#[test]
fn other_architectures_are_the_end() {
    const I386: u32 = 0x4000_0003;
    let program = program(&X86_64);
    for architecture in [I386, ARM.architecture, AARCH64.architecture, 0] {
        for number in [0, 1, 11, 59, 165] {
            let call = Call {
                architecture,
                number,
                arguments: [0; 6],
            };
            assert_eq!(run(&program, &call), KILL);
        }
    }
    const X32: u32 = 0x4000_0000;
    for number in [0, 1, 59, 165, 520] {
        assert_eq!(ask(&X86_64, X32 + number, [0; 3]), KILL);
    }
}

#[test]
fn sockets() {
    const FLAGS: u64 = 0x800 | 0x8_0000;
    let (tcp, udp, raw, packets) = (1, 2, 3, 5);
    let (unix, inet, inet6, netlink, packet, tipc, vsock) = (1, 2, 10, 16, 17, 30, 40);
    let cases = [
        ([inet, tcp, 0], ALLOW),
        ([inet, tcp, 6], ALLOW),
        ([inet, tcp | FLAGS, 6], ALLOW),
        // SCTP, SMC and MPTCP
        ([inet, tcp, 132], REFUSE),
        ([inet, tcp, 256], REFUSE),
        ([inet, tcp, 262], REFUSE),
        ([inet, udp, 0], REFUSE),
        ([inet, udp | FLAGS, 17], REFUSE),
        ([inet, raw, 1], REFUSE),
        ([inet, packets, 132], REFUSE),
        ([inet, tcp | 0x100, 0], REFUSE),
        ([unix, tcp, 0], UNKNOWN_FAMILY),
        ([inet6, tcp, 6], UNKNOWN_FAMILY),
        ([inet6, udp, 0], UNKNOWN_FAMILY),
        ([netlink, raw, 0], UNKNOWN_FAMILY),
        ([packet, raw, 0], UNKNOWN_FAMILY),
        ([tipc, packets, 0], UNKNOWN_FAMILY),
        ([vsock, tcp, 0], UNKNOWN_FAMILY),
        ([0, tcp, 0], UNKNOWN_FAMILY),
        // The kernel looks at the lower half only
        ([inet | 1 << 32, tcp, 0], ALLOW),
        ([netlink | 2 << 32, raw, 0], UNKNOWN_FAMILY),
    ];
    for (machine, socket) in MACHINES.iter().zip([41, 198, 281]) {
        for (arguments, expected) in cases {
            assert_eq!(ask(machine, socket, arguments), expected, "{arguments:?}");
        }
    }
}

#[test]
fn drivers() {
    let (terminal, waiting, not_to_wait) = (0x5401, 0x541b, 0x5421);
    let (type_for_somebody, add_bridge, loop_device) = (0x5412, 0x89a0, 0x4c00);
    for (machine, ioctl) in MACHINES.iter().zip([16, 29, 54]) {
        for command in [terminal, waiting, not_to_wait] {
            assert_eq!(ask(machine, ioctl, [0, command, 0]), ALLOW);
        }
        for command in [type_for_somebody, add_bridge, loop_device, 0] {
            assert_eq!(ask(machine, ioctl, [0, command, 0]), NOT_FOR_THIS);
        }
    }
}

#[test]
fn options_of_a_connection() {
    let (socket, tcp) = (1, 6);
    let cases = [
        // Reuse, what went wrong, sizes, keep it alive, limits
        (socket, &[2, 4, 7, 8, 9, 20, 21, 66, 67][..], ALLOW),
        // Attaching a program, or a lock on it, in four ways
        (socket, &[26, 27, 44, 50, 51, 52, 60, 1 << 31], NOT_FOR_THIS),
        // Send at once, keep it alive, what is known about it
        (tcp, &[1, 3, 4, 5, 6, 11, 12, 18], ALLOW),
        // The algorithm, signatures, taking it over, and what is above TCP
        (tcp, &[13, 14, 19, 31, 1 << 31], NOT_FOR_THIS),
        // IP, with its tables, IPv6, UDP, packets, TLS
        (0, &[1, 10, 64], NOT_FOR_THIS),
        (41, &[1, 26, 64], NOT_FOR_THIS),
        (17, &[1], NOT_FOR_THIS),
        (263, &[1], NOT_FOR_THIS),
        (282, &[1], NOT_FOR_THIS),
    ];
    for (machine, calls) in MACHINES.iter().zip([[55, 54], [209, 208], [295, 294]]) {
        for number in calls {
            for (level, options, expected) in cases {
                for option in options {
                    let answer = ask(machine, number, [3, level, *option]);
                    assert_eq!(answer, expected, "{level} {option}");
                }
            }
        }
    }
}
