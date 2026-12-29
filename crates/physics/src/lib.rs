//! What the copper of a board does: quantities with their unit, their range, their source and the limits of the method.
//! No diagnosis and no advice; that is the business of the crates that ask.
//!
//! Positions and lengths on the board are in millimetres and say so in their names. All results are in SI units.
pub mod capacitor;
mod complex;
pub mod converter;
pub mod copper;
mod dense;
pub mod direct;
pub mod eye;
pub mod feed;
pub mod ferrite;
pub mod field;
pub mod gap;
pub mod heat;
pub mod line;
pub mod matter;
mod method;
mod modes;
pub mod radiate;
pub mod radio;
pub mod rail;
pub mod share;
mod sparse;
mod spread;
mod stack;
pub mod supply;
pub mod transient;
mod value;
pub mod way;
pub mod wiring;

pub use copper::Copper;
pub use method::Method;
pub use stack::{Assumption, Foil, Mask, Sheet, Stack};
pub use value::{Unit, Value, readable};
