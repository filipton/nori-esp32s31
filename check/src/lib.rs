//! The firmware's modules that need no chip, as they are in `../src`.

// The firmware is a binary: its `new`s need no `Default`.
#![allow(clippy::new_without_default)]

extern crate alloc;

#[path = "../../src/flac.rs"]
pub mod flac;
#[path = "../../src/mp3.rs"]
pub mod mp3;
#[path = "../../src/stream/mod.rs"]
pub mod stream;
