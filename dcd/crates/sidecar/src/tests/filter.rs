//! The filter, run here for the calls of all three machines the way the kernel
//! runs it. `start` asks a real kernel about this one.

use std::collections::BTreeSet;

use dcd_sys::bpf::{
    AARCH64, ALLOW, ARM, Call, KILL, Machine, NONE, REFUSE, UNKNOWN_CALL, UNKNOWN_FAMILY, X86_64,
    run,
};

use crate::Family::{self, Inet, Inet6, Netlink, Unix};
use crate::filter::{Allowed, FOR_OWNERS, FREQUENT, REFUSED, program};

const MACHINES: [Machine; 3] = [X86_64, AARCH64, ARM];
const ALL: [Family; 4] = [Unix, Inet, Inet6, Netlink];
/// The number of the process.
const ITSELF: u32 = 4711;

/// Allowed with some arguments: `clone`, `socket`, `socketpair`, `tkill`,
/// `tgkill`, `prlimit64` and `prctl`.
const SOMETIMES: [[u32; 3]; 7] = [
    [56, 220, 120],
    [41, 198, 281],
    [53, 199, 288],
    [200, 130, 238],
    [234, 131, 268],
    [302, 261, 369],
    PRCTL,
];
const PRCTL: [u32; 3] = [157, 167, 172];
const IOCTL: [u32; 3] = [16, 29, 54];
const CREAT: [u32; 3] = [85, NONE, 8];
/// `open` and `openat`.
const OPENS: [[u32; 3]; 2] = [[2, NONE, 5], [257, 56, 322]];
/// The second one is `fcntl64`.
const FCNTL: [[u32; 3]; 2] = [[72, 25, 55], [NONE, NONE, 221]];

/// One that is refused nothing of its own.
fn any(families: &[Family]) -> Allowed<'_> {
    Allowed {
        families,
        refused: &[],
        writes_files: true,
        itself: ITSELF,
    }
}

/// One that is given the files it writes to.
const GIVEN: Allowed<'_> = Allowed {
    families: &ALL,
    refused: &FOR_OWNERS,
    writes_files: false,
    itself: ITSELF,
};

fn ask(machine: &Machine, families: &[Family], number: u32, first: u64) -> u32 {
    ask_with(machine, any(families), number, [first, 0, 0])
}

fn ask_with(machine: &Machine, allowed: Allowed<'_>, number: u32, arguments: [u64; 3]) -> u32 {
    let [a, b, c] = arguments;
    let call = Call {
        architecture: machine.architecture,
        number,
        arguments: [a, b, c, 0, 0, 0],
    };
    run(&program(machine, allowed), &call)
}

#[test]
fn what_is_refused() {
    for machine in &MACHINES {
        let listed = REFUSED.iter().map(|(_, numbers)| numbers[machine.column]);
        let listed: Vec<u32> = listed.filter(|number| *number != NONE).collect();
        let refused: BTreeSet<u32> = listed.iter().copied().collect();
        assert_eq!(refused.len(), listed.len(), "a number is there twice");
        assert!(program(machine, any(&ALL)).len() < 4096);
        for number in 0..1000 {
            if SOMETIMES
                .iter()
                .any(|numbers| numbers[machine.column] == number)
            {
                continue;
            }
            let expected = match number {
                424.. => UNKNOWN_CALL,
                _ if refused.contains(&number) => REFUSE,
                _ => ALLOW,
            };
            assert_eq!(ask(machine, &ALL, number, 0), expected, "{number}");
        }
    }
}

/// They are not asked for their arguments, so none of them may need that. What
/// a program does not get it does not get because it is frequent either.
#[test]
fn what_is_looked_up_first() {
    for machine in &MACHINES {
        let here = |calls: &[[u32; 3]]| -> BTreeSet<u32> {
            let numbers = calls.iter().map(|numbers| numbers[machine.column]);
            numbers.filter(|number| *number != NONE).collect()
        };
        let frequent = here(&FREQUENT.map(|(_, numbers)| numbers));
        let refused = REFUSED.iter().chain(&FOR_OWNERS).map(|call| call.1);
        let refused = here(&refused.collect::<Vec<_>>());
        assert!(frequent.is_disjoint(&refused));
        assert!(frequent.is_disjoint(&here(&SOMETIMES)));
        assert!(frequent.is_disjoint(&here(&[IOCTL, CREAT, OPENS[0], OPENS[1]])));
        assert!(frequent.is_disjoint(&here(&FCNTL)));
        assert!(frequent.iter().all(|number| *number < 424));

        for (name, numbers) in FREQUENT {
            let number = numbers[machine.column];
            let refused = [(name, numbers)];
            let allowed = Allowed {
                refused: &refused,
                ..any(&ALL)
            };
            if number != NONE {
                let none = [0; 3];
                assert_eq!(ask_with(machine, any(&ALL), number, none), ALLOW, "{name}");
                assert_eq!(ask_with(machine, allowed, number, none), REFUSE, "{name}");
            }
        }
    }
}

#[test]
fn what_only_some_may() {
    let opens = [(OPENS[0], 1), (OPENS[1], 2)];
    for machine in &MACHINES {
        let here = |numbers: [u32; 3]| numbers[machine.column];
        let listed = REFUSED.iter().chain(&FOR_OWNERS);
        let listed = listed.map(|(_, numbers)| here(*numbers));
        let listed: Vec<u32> = listed
            .chain([here(CREAT), here(IOCTL)])
            .filter(|n| *n != NONE)
            .collect();
        let refused: BTreeSet<u32> = listed.iter().copied().collect();
        assert_eq!(refused.len(), listed.len(), "a number is there twice");
        for number in (0..424).filter(|n| SOMETIMES.iter().all(|numbers| here(*numbers) != *n)) {
            let expected = if refused.contains(&number) {
                REFUSE
            } else {
                ALLOW
            };
            assert_eq!(
                ask_with(machine, GIVEN, number, [0; 3]),
                expected,
                "{number}"
            );
        }
        for (open, at) in opens.map(|(numbers, at)| (here(numbers), at)) {
            if open == NONE {
                continue;
            }
            let ask = |allowed, flags| {
                // Neither the folder and the name nor the mode counts
                let mut arguments = [u64::MAX; 3];
                arguments[at] = flags;
                ask_with(machine, allowed, open, arguments)
            };
            // Reading, of a folder, without following links, closed on exec: the
            // machines have different numbers for the first two of them
            for flags in [0, 0x1_0000, 0x4000, 0x2_0000, 0x8000, 0x8_0000, 0x800] {
                assert_eq!(ask(GIVEN, flags), ALLOW, "{flags:#x}");
            }
            // To write, to read and write, and what makes, empties or extends
            for flags in [1, 2, 0x40, 0x200, 0x400, 0x41_0000, 0x40_4000, 0x8_0241] {
                assert_eq!(ask(GIVEN, flags), REFUSE, "{flags:#x}");
                assert_eq!(ask(any(&ALL), flags), ALLOW, "{flags:#x}");
            }
        }
        assert_eq!(ask(machine, &ALL, 437, 0), UNKNOWN_CALL, "openat2");
    }
}

#[test]
fn other_processes() {
    for machine in &MACHINES {
        let here = |numbers: [u32; 3]| numbers[machine.column];
        for allowed in [any(&ALL), GIVEN] {
            let ask = |numbers, first, second| {
                ask_with(machine, allowed, here(numbers), [first, second, 0])
            };
            for kill in [[200, 130, 238], [234, 131, 268]] {
                assert_eq!(ask(kill, u64::from(ITSELF), 6), ALLOW);
                // The kernel takes only the lower half too
                assert_eq!(ask(kill, u64::from(ITSELF) | 1 << 32, 6), ALLOW);
                for other in [0, 1, u64::from(ITSELF) + 1, u64::from(u32::MAX), u64::MAX] {
                    assert_eq!(ask(kill, other, 0), REFUSE, "{other}");
                }
            }
            let limits = [302, 261, 369];
            assert_eq!(ask(limits, 0, 7), ALLOW);
            assert_eq!(ask(limits, u64::from(ITSELF), 7), ALLOW);
            assert_eq!(ask(limits, 1, 7), REFUSE);
            // Whom the kernel sends signals to, and leases
            for fcntl in [[72, 25, 55], [72, 25, 221]] {
                for command in [0, 1, 2, 3, 4, 1030] {
                    assert_eq!(ask(fcntl, 5, command), ALLOW, "{command}");
                }
                for command in [8, 15, 1024] {
                    assert_eq!(ask(fcntl, 5, command), REFUSE, "{command}");
                }
            }
            for request in [0x5401, 0x5413, 0x541b, 0x5421] {
                assert_eq!(ask(IOCTL, 5, request), ALLOW, "{request:#x}");
            }
            for request in [0x8901, 0x8902] {
                assert_eq!(ask(IOCTL, 5, request), REFUSE, "{request:#x}");
            }
        }
        // What asks for the version of a file, or sets its flags
        for request in [0x8008_7601, 0x4008_6602, 0x401c_5820, 0x4004_9409] {
            let ask = |allowed| ask_with(machine, allowed, here(IOCTL), [5, request, 0]);
            assert_eq!(
                (ask(any(&ALL)), ask(GIVEN)),
                (ALLOW, REFUSE),
                "{request:#x}"
            );
        }
    }
}

/// Without these no thread starts on 32-bit ARM.
#[test]
fn calls_of_arm() {
    for number in [0xf_0002, 0xf_0005] {
        assert_eq!(ask(&ARM, &ALL, number, 0), ALLOW);
        assert_eq!(ask(&X86_64, &ALL, number, 0), UNKNOWN_CALL);
    }
}

/// What the kernel does with it when dcd ends stays as it was.
#[test]
fn only_the_name_of_a_thread() {
    for (machine, prctl) in MACHINES.iter().zip(PRCTL) {
        for (what, answer) in [
            (15, ALLOW),
            (16, ALLOW),
            (1, REFUSE),
            (4, REFUSE),
            (22, REFUSE),
        ] {
            assert_eq!(ask(machine, &ALL, prctl, what), answer, "{what}");
        }
    }
}

#[test]
fn threads_but_no_processes() {
    // What musl and glibc start a thread with, and what fork and posix_spawn do
    let (thread, fork, spawn) = (0x007d_0f00, 0x11, 0x4111);
    for (machine, clone) in MACHINES.iter().zip([56, 220, 120]) {
        assert_eq!(ask(machine, &ALL, clone, thread), ALLOW);
        for flags in [0, fork, spawn] {
            assert_eq!(ask(machine, &ALL, clone, flags), REFUSE);
        }
        for namespace in [17, 25, 26, 27, 28, 29, 30] {
            assert_eq!(
                ask(machine, &ALL, clone, thread | 1 << namespace),
                REFUSE,
                "{namespace}"
            );
        }
    }
}

#[test]
fn sockets() {
    let (packet, tipc, vsock, algorithms) = (17, 30, 40, 38);
    let one = MACHINES.iter().zip([41, 198, 281]);
    let pairs = MACHINES.iter().zip([53, 199, 288]);
    for (machine, socket) in one.chain(pairs) {
        for family in ALL {
            let number = family as u64;
            assert_eq!(ask(machine, &ALL, socket, number), ALLOW);
            assert_eq!(
                ask(machine, &[Inet, Inet6], socket, number) == ALLOW,
                [Inet, Inet6].contains(&family)
            );
        }
        for family in [0, 3, packet, tipc, vsock, algorithms] {
            assert_eq!(ask(machine, &ALL, socket, family), UNKNOWN_FAMILY);
        }
    }
}

#[test]
fn other_machines_are_the_end() {
    const I386: u32 = 0x4000_0003;
    const X32: u32 = 0x4000_0000;
    let program = program(&X86_64, any(&ALL));
    for architecture in [I386, ARM.architecture, AARCH64.architecture, 0] {
        let call = Call {
            architecture,
            number: 0,
            arguments: [0; 6],
        };
        assert_eq!(run(&program, &call), KILL);
    }
    for number in [0, 59, 520] {
        assert_eq!(ask(&X86_64, &ALL, X32 + number, 0), KILL);
    }
}
