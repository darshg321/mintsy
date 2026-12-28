//! `BoardSim` in a browser. Everything is computed on the visitor's computer and nothing is sent anywhere: the library and all
//! models are in the program, files are in memory (`host::memory`), and the simulation runs in a worker of the page.
#![cfg_attr(test, allow(clippy::unwrap_used))]
pub mod library;
pub mod trial;

#[cfg(target_arch = "wasm32")]
mod exports;
