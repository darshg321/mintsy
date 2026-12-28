//! What the copper of a board does: quantities with their unit, their range, their source and the limits of the method.
//! No diagnosis and no advice; that is the business of the crates that ask.
//!
//! Positions and lengths on the board are in millimetres and say so in their names. All results are in SI units.
pub mod copper;
pub mod direct;
pub mod field;
pub mod heat;
pub mod matter;
mod method;
mod sparse;
mod stack;
mod value;

pub use copper::Copper;
pub use method::Method;
pub use stack::{Assumption, Foil, Mask, Sheet, Stack};
pub use value::{Unit, Value, readable};
