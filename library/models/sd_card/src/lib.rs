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

use board::{Model, Part, PartSpec};
use std::path::{Path, PathBuf};

/// The files of a folder as a FAT32 file system on an empty store. Returns how many there are.
pub fn fill_from_folder(store: &mut Store, folder: &Path) -> Result<usize, String> {
    fat::from_folder(store, folder)
}

/// `~` in a path from a board file.
pub fn home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), board::host::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_owned(),
    }
}

pub fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    (spec.model == "SdCard").then(|| Box::new(spi::SdCard::new(spec)) as Box<dyn Part>)
}

pub const SDCARD: Model = Model {
    name: "SdCard",
    roles: &["VDD", "GND", "CLK", "CMD", "DAT0", "DAT1", "DAT2", "DAT3"],
    supplies: &[("VDD", "GND")],
    shared_output: Some(("DAT0", "DAT3")),
    ..Model::PLUG
};

board::module! { parts: { &SDCARD => model } }
