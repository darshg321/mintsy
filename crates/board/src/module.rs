//! How a model that lives in a file of its own gets into the program: the head of a loadable module.
//!
//! Base and module are both Rust and hand each other whole Rust types. That is only sound if one compiler has built both
//! from the same sources of this crate, so a module carries a fingerprint, and `loader` compares it before it looks at
//! anything else. A module has its own copy of this crate's code, optimised together with the model: a call of `Ctx` or
//! `Fabric` costs what it would cost inside the program. It also has its own statics, so nothing may be shared through them.
use crate::{Fabric, Model, Part, PartId, PartSpec, Processor};
use serde_json::{Map, Number, Value};
use std::path::Path;

/// Makes the behaviour of a part. `None` when the part lacks something without which there is nothing to simulate.
pub type NewPart = fn(&PartSpec) -> Option<Box<dyn Part>>;
/// Makes a chip that runs a program from a file, or without one like a chip that has been erased.
pub type NewProcessor = fn(&PartSpec, &mut Box<Fabric>, PartId, Option<&Path>) -> Result<Box<dyn Processor>, String>;

/// Compiler, sources and crates that this build comes from.
pub const FINGERPRINT: &str = env!("BOARD_FINGERPRINT");

/// Optional features of a crate can change its types without changing its version, and show in their size.
const LAYOUT: [usize; 7] = [
    size_of::<Value>(),
    size_of::<Map<String, Value>>(),
    size_of::<Number>(),
    size_of::<PartSpec>(),
    size_of::<Model>(),
    size_of::<Fabric>(),
    align_of::<Fabric>(),
];

/// The first bytes are the same for all time, so that a module of any age can be recognised and refused.
#[repr(C)]
pub struct Module {
    magic: [u8; 16],
    fingerprint: [u8; 32],
    layout: [usize; 7],
    parts: &'static [(&'static Model, NewPart)],
    processors: &'static [(&'static Model, NewProcessor)],
}

const MAGIC: [u8; 16] = *b"boardsim module\0";

impl Module {
    pub const fn new(parts: &'static [(&'static Model, NewPart)], processors: &'static [(&'static Model, NewProcessor)]) -> Self {
        let (text, mut fingerprint, mut at) = (FINGERPRINT.as_bytes(), [0; 32], 0);
        while at < 32 {
            fingerprint[at] = text[at];
            at += 1;
        }
        Self { magic: MAGIC, fingerprint, layout: LAYOUT, parts, processors }
    }
    /// Whether this module and the running program come from the same build of this crate. Only then may the rest be used.
    pub fn is_ours(&self) -> Result<(), &'static str> {
        if self.magic != MAGIC {
            return Err("it is no BoardSim module");
        }
        if self.fingerprint != FINGERPRINT.as_bytes() || self.layout != LAYOUT {
            return Err("it was built for another version of BoardSim or with another compiler");
        }
        Ok(())
    }
    /// What the base has to know of each model, and what makes a part of it.
    pub fn parts(&self) -> &'static [(&'static Model, NewPart)] {
        self.parts
    }
    pub fn processors(&self) -> &'static [(&'static Model, NewProcessor)] {
        self.processors
    }
    pub fn models(&self) -> impl Iterator<Item = &'static Model> + use<> {
        self.parts.iter().map(|(model, _)| *model).chain(self.processors.iter().map(|(model, _)| *model))
    }
}

/// Makes a crate loadable: `board::module! { parts: { &BMP280 => new } }`, and `processors:` likewise. A panic of a part is
/// caught (see `guard`), and so is one of a processor (see `chip_guard`). A processor that swaps the board into itself leaves
/// that to `board::lend`, which brings the board back when the model breaks down.
#[macro_export]
macro_rules! module {
    ($(parts: { $($part:expr => $new_part:expr),* $(,)? })? $(,)? $(processors: { $($chip:expr => $new_chip:expr),* $(,)? })? $(,)?) => {
        /// What the loader looks for. The name ends in that of the crate, because tests link several of them into one program.
        // Not in the tests of the crate itself: they may link it a second time, among all models, and two of a name do not link.
        #[allow(unsafe_code)]
        #[cfg_attr(not(test), unsafe(export_name = concat!("boardsim_module_", env!("CARGO_PKG_NAME"))))]
        pub static MODULE: $crate::Module = $crate::Module::new(
            &[$($(($part, |spec: &$crate::PartSpec| $crate::guarded_part(spec, $new_part))),*)?],
            &[$($(($chip, |spec: &$crate::PartSpec, board, part, program| {
                $crate::guarded_processor(spec, board, part, program, $new_chip)
            })),*)?],
        );
    };
}
