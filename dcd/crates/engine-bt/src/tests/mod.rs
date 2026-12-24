//! What needs dc-bt runs with the one in `$DC_BT`, as root and on loopback;
//! without it those tests do nothing.

mod book;
mod engine;
mod files;
mod messages;
mod played;
mod real;
mod request;
mod settings;
mod swarm;
mod world;

#[path = "../../../compat/tests/vectors/mod.rs"]
mod vectors;
