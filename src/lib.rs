//! Buddhabrot renderer. The core is plain Rust (usable natively, see
//! `src/bin/preview.rs`); `ffi` exposes it to JavaScript as raw wasm exports.

pub mod render;
pub mod rng;
pub mod sampler;
pub mod view;

#[cfg(target_arch = "wasm32")]
mod ffi;
