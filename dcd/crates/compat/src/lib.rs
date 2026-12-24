//! Behaviour the 1.x daemon got from Go's standard library and that the REST
//! API, the database and the file names depend on: the JSON writer (escaping,
//! numbers, field order) and the lenient request reader, URL parsing, the
//! parameters of headers, natural sorting, text and number conversions.
//!
//! No I/O. Whatever is here is compared byte for byte with vectors produced by
//! the 1.x code; new code should not need it.

#![forbid(unsafe_code)]

pub mod encoding;
pub mod json;
pub mod media;
pub mod number;
pub mod text;
pub mod url;
