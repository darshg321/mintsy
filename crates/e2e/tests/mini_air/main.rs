//! Acceptance tests: the real Mini-Air netlist with its real modules runs its unmodified Betaflight image, once as
//! designed and once per wiring fault.
//!
//! Run them with `cargo test --release -p e2e`. A board takes 10 to 20 s of wall time; each is switched on once and
//! shared by the tests that look at it.
//!
//! What a board can do is a list of facts (`facts.rs`) that every board is measured against. A fault test states which
//! facts are lost. Because the healthy board must have all of them, a loss can only come from the wiring.
#![allow(clippy::unwrap_used)]
mod boards;
mod buses;
mod facts;
mod gyro;
mod healthy;
mod known_issues;
mod power;
mod repeatable;
mod storage;
