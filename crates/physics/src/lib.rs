//! What the copper of a board does: quantities with their unit, their range, their source and the limits of the method.
//! No diagnosis and no advice; that is the business of the crates that ask.
//!
//! Positions and lengths on the board are in millimetres and say so in their names. All results are in SI units.
pub mod field;
pub mod matter;
mod method;
mod value;

pub use method::Method;
pub use value::{Unit, Value, readable};
