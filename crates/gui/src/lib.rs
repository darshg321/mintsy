//! The app: a board in a window, driven by the same commands as the command line and AI agents.

#![cfg_attr(test, allow(clippy::unwrap_used))]
mod about;
pub mod app;
mod chosen;
mod clock;
mod coming;
mod connect;
mod controls;
mod cut;
mod describe;
pub mod glance;
mod grips;
mod hands;
mod icons;
mod keys;
mod layers;
#[cfg(not(target_arch = "wasm32"))]
pub mod link;
#[cfg(target_arch = "wasm32")]
#[path = "link/web.rs"]
pub mod link;
mod list;
pub mod live;
mod looks;
mod menus;
pub mod middle;
mod next;
#[cfg(target_arch = "wasm32")]
mod online;
mod paint;
mod palette;
pub mod picture;
mod place;
mod plan;
mod plot;
mod read;
pub mod report;
mod ruler;
pub mod schematic;
mod settings;
pub mod shape;
pub mod shelf;
mod signs;
mod sound;
pub mod stage;
mod start;
mod status;
pub mod theme;
mod themes;
mod thumbs;
mod title;
pub mod tools;
mod view;
mod widgets;
mod words;
