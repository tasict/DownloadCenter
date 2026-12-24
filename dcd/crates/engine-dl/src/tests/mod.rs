//! The engine against servers of its own on the loopback network. What needs
//! dc-dl runs with the one in `$DC_DL`; without it those tests do nothing.

mod chains;
mod control;
mod cost;
mod fake;
mod fixes;
mod golden;
mod hosts;
mod interface;
mod pki;
mod plan;
mod ported;
mod program;
mod proxies;
mod random;
mod secure;
mod session;
mod ssh;
mod supervision;
mod versions;
mod world;

#[path = "../../../compat/tests/vectors/mod.rs"]
mod vectors;
