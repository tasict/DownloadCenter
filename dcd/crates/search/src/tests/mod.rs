#![allow(clippy::unwrap_used)]

#[allow(dead_code)]
#[path = "../../../phpbox/src/tests/packages.rs"]
pub(crate) mod packages;
#[allow(dead_code)]
#[path = "../../../net/src/tests/pki.rs"]
pub(crate) mod pki;
#[path = "../../../compat/tests/vectors/mod.rs"]
mod vectors;

pub(crate) mod bench;
pub(crate) mod world;

mod against_go;
mod foreign;
mod privacy;
mod programs;
mod searches;
mod sources;
mod texts;
