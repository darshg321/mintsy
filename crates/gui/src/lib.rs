//! The app: a board in a window, driven by the same commands as the command line and AI agents.
#![allow(dead_code)] // until all tools are there
#![cfg_attr(test, allow(clippy::unwrap_used))]
pub mod app;
mod chosen;
mod controls;
mod glance;
mod grips;
mod hands;
mod icons;
mod keys;
mod link;
mod list;
mod live;
mod paint;
mod palette;
pub mod picture;
mod plan;
pub mod shape;
pub mod shelf;
mod signs;
mod sound;
mod stage;
mod start;
mod status;
pub mod theme;
mod title;
mod tools;
mod widgets;
mod words;
