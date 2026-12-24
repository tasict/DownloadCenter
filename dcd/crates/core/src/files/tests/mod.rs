//! They need root and volumes of their own, and do nothing without them: see
//! [`world`].

mod adopt;
mod cleaning;
mod cost;
mod cut;
mod foreign;
mod handing;
mod limits;
mod moving;
mod old_data;
mod open;
mod pickers;
mod prepare;
mod races;
mod scenes;
mod torrent;
#[path = "../../../../compat/tests/vectors/mod.rs"]
#[allow(
    clippy::duplicate_mod,
    reason = "the other one is private to the other tests"
)]
mod vectors;
mod vectors_1x;
pub(crate) mod world;
