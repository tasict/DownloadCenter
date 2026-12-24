//! The system calls the standard library does not offer, behind safe
//! functions: making the relocated data of the executable read-only, the lock
//! that keeps a second dcd from starting, limits of a process, passing
//! descriptors over a Unix socket, free space, memory, the addresses of this
//! NAS and its local time, and what it takes to close a program off: namespaces,
//! mounts, a user without rights and filters for system calls.
//!
//! dcd runs on Linux only. What is left on other systems is enough for `dctool`.
//!
//! One of the two crates that may contain `unsafe` (the other is `safefs`).
//! Every block says why it is sound.

#![allow(unsafe_code, reason = "the crate exists to wrap raw system calls")]

#[cfg(target_os = "linux")]
mod apart;
#[cfg(target_os = "linux")]
pub mod bpf;
#[cfg(target_os = "linux")]
mod confine;
mod disk;
#[cfg(target_os = "linux")]
mod fds;
mod ifaces;
mod local_time;
mod lock;
mod memory;
#[cfg(target_os = "linux")]
mod process;
#[cfg(target_os = "linux")]
mod relro;
#[cfg(target_os = "linux")]
mod view;

#[cfg(target_os = "linux")]
pub use apart::{Apart, Exit};
#[cfg(target_os = "linux")]
pub use confine::{
    Allow, Instruction, Rights, become_user, can_filter, can_keep_rights, change_memory,
    close_on_exec_from, enter_root, filter_calls, inherited, is_root, keep_mounts_here,
    mount_memory, restrict, set_host_name, show, user_ids,
};
pub use disk::{free_space, free_space_at};
#[cfg(target_os = "linux")]
pub use fds::{MAX_FDS, receive_fds, send_fds};
pub use ifaces::{enable_loopback, interface_addresses, interface_names};
pub use local_time::LocalTime;
pub use lock::{LockError, LockFile};
pub use memory::{Memory, memory_of, total_memory};
#[cfg(target_os = "linux")]
pub use process::{Limit, Resource, alive, command_line, set_limit, set_umask, yield_to_others};
#[cfg(target_os = "linux")]
pub use relro::{Region, protect_relro};
#[cfg(target_os = "linux")]
pub use rustix::{process::Signal, thread::CapabilitySet};
#[cfg(target_os = "linux")]
pub use view::{View, alone};
