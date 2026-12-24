//! JSON as the 1.x daemon wrote and read it.
//!
//! Writing takes anything that implements [`serde::Serialize`]. Reading does
//! not use serde: it reads *into* a value that exists, which is what the
//! rules of a request body are made of (see [`Decode`]).

mod check;
mod read;
mod write;

pub use check::SyntaxError;
pub use read::{
    Any, AnyRef, BODY_LIMIT, BodyError, Decode, Items, Members, ReadError, Reader, TypeError,
    decode, decode_body,
};
pub use write::{append, line, string};
