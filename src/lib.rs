//! Core library for `runway-music`: WASAPI loopback capture, onset analysis,
//! and the C ABI used by the UE4SS bridge.
//!
//! Built as both an `rlib` (CLI and tests) and a `cdylib` (the shipped mod).

pub mod analysis;
pub mod capture;
pub mod engine;
pub mod frame;

#[cfg(feature = "ue4ss")]
pub mod ue4ss;

pub use engine::*;
