//! What filters for system calls are made of: the few BPF instructions they need,
//! the answers a filter can give, and the machines a program can run on.
//!
//! Tables of calls have a column for each machine, see [`Machine::column`].

use crate::Instruction;

/// Where to find what in `struct seccomp_data`; of an argument the lower half,
/// all of these machines being little-endian.
pub const NUMBER: u32 = 0;
pub const ARCHITECTURE: u32 = 4;
pub const FIRST: u32 = 16;
pub const SECOND: u32 = 24;
pub const THIRD: u32 = 32;

pub const LOAD: u16 = 0x20;
pub const JUMP_EQUAL: u16 = 0x15;
pub const JUMP_AT_LEAST: u16 = 0x35;
/// When any of these bits is there.
pub const JUMP_ANY_BIT: u16 = 0x45;
pub const KEEP_BITS: u16 = 0x54;
pub const RETURN: u16 = 0x06;

/// What becomes of a call. Before Linux 4.14 `KILL` ends the thread instead of
/// the process.
pub const KILL: u32 = 0x8000_0000;
pub const ALLOW: u32 = 0x7fff_0000;
pub const REFUSE: u32 = 0x0005_0000 | 1;
/// As on a machine that cannot do it, or on a kernel that is older.
pub const NOT_FOR_THIS: u32 = 0x0005_0000 | 25;
pub const UNKNOWN_CALL: u32 = 0x0005_0000 | 38;
pub const UNKNOWN_FAMILY: u32 = 0x0005_0000 | 97;

/// No call has such a number, but those of the x32 ABI are marked by it.
const MARKED: u32 = 0x4000_0000;

/// In a table: this machine does not have the call, or not under this name.
pub const NONE: u32 = u32::MAX;

/// What a program is started on: the kernel's name for filters, and which
/// column of a table has its numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Machine {
    pub architecture: u32,
    pub column: usize,
}

pub const X86_64: Machine = Machine {
    architecture: 0xc000_003e,
    column: 0,
};
pub const AARCH64: Machine = Machine {
    architecture: 0xc000_00b7,
    column: 1,
};
pub const ARM: Machine = Machine {
    architecture: 0x4000_0028,
    column: 2,
};

impl Machine {
    /// This one, when it is one of the three.
    pub const fn here() -> Option<Machine> {
        if cfg!(target_arch = "x86_64") {
            Some(X86_64)
        } else if cfg!(target_arch = "aarch64") {
            Some(AARCH64)
        } else if cfg!(target_arch = "arm") {
            Some(ARM)
        } else {
            None
        }
    }

    /// The beginning of every filter: a call made the way of another machine
    /// ends the process, and the number of this one is loaded.
    pub fn begin(&self) -> Vec<Instruction> {
        let mut program = vec![
            step(LOAD, ARCHITECTURE),
            Instruction {
                jump_true: 1,
                ..step(JUMP_EQUAL, self.architecture)
            },
            step(RETURN, KILL),
            step(LOAD, NUMBER),
        ];
        program.extend(when(JUMP_AT_LEAST, MARKED, vec![step(RETURN, KILL)]));
        program
    }
}

pub fn step(code: u16, value: u32) -> Instruction {
    Instruction {
        code,
        jump_true: 0,
        jump_false: 0,
        value,
    }
}

/// Goes through `block` when the comparison holds, and past it when not. Every
/// block ends with a return.
pub fn when(code: u16, value: u32, block: Vec<Instruction>) -> Vec<Instruction> {
    let past = u8::try_from(block.len()).expect("the blocks here are short");
    let jump = Instruction {
        jump_false: past,
        ..step(code, value)
    };
    [jump].into_iter().chain(block).collect()
}

/// A call as a filter sees it.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    pub architecture: u32,
    pub number: u32,
    pub arguments: [u64; 6],
}

/// What a filter answers, for tests on any machine. Panics when it leaves its
/// own bounds or those of what it reads, or does something else than the
/// instructions above, which the kernel would not take either.
pub fn run(program: &[Instruction], call: &Call) -> u32 {
    let head = [call.number, call.architecture, 0, 0].map(u32::to_le_bytes);
    let mut data = head.concat();
    data.extend(call.arguments.map(u64::to_le_bytes).concat());
    let word = |at: u32| {
        assert_eq!(at % 4, 0);
        let at = at as usize;
        u32::from_le_bytes(std::array::from_fn(|n| data[at + n]))
    };
    let (mut at, mut value) = (0, 0);
    loop {
        let step = program[at];
        at += 1;
        let holds = match step.code {
            LOAD => {
                value = word(step.value);
                continue;
            }
            KEEP_BITS => {
                value &= step.value;
                continue;
            }
            RETURN => return step.value,
            JUMP_EQUAL => value == step.value,
            JUMP_AT_LEAST => value >= step.value,
            JUMP_ANY_BIT => value & step.value != 0,
            code => panic!("{code:#x} at {at}"),
        };
        at += usize::from(if holds {
            step.jump_true
        } else {
            step.jump_false
        });
    }
}
