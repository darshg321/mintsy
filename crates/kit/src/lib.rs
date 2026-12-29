//! What several models have in common. It is linked into each of them, and nothing of it crosses the border to the base.
// these are private helpers of models, not an interface for strangers
#![allow(clippy::len_without_is_empty, clippy::new_without_default, clippy::should_implement_trait)]
pub mod bus;
pub mod contact;
pub mod electrical;
pub mod fifo;
pub mod image;
pub mod noise;
pub mod output;
pub mod params;
pub mod passive;
pub mod random;
pub mod uart;
pub mod values;
