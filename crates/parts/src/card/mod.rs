//! SD memory cards. "Specification" is the SD Physical Layer Simplified Specification, version 2.00.
//!
//! `protocol` is the card itself: its states, registers and commands, whatever bus they come over. `spi` puts it behind the
//! SPI pins of a socket; native mode (CMD line, one or four data lines) can use the same `Card`.
pub mod crc;
mod fat;
pub mod protocol;
mod registers;
mod spi;
mod store;

pub use protocol::Card;
pub use store::Store;

use board::{Part, PartSpec};

pub(crate) fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    (spec.model == "SdCard").then(|| Box::new(spi::SdCard::new(spec)) as Box<dyn Part>)
}
