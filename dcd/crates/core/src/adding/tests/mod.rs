//! Adding tasks to a real coordinator with real files, on the volumes of the
//! file tests. Without them only what needs no task list is tested.

mod adding;
mod extract;
mod links;
mod make;
mod probes;
#[path = "../../../../trackers/src/tests/server.rs"]
mod server;
#[path = "../../../../compat/tests/vectors/mod.rs"]
#[allow(
    clippy::duplicate_mod,
    reason = "the other one is private to the other tests"
)]
mod vectors;
mod world;
