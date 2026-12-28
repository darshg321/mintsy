//! A chip on a test bench: for unit tests that access registers without a CPU.
use crate::efuse::Identity;
use crate::flash::Memories;
use crate::memory::{self, Memory};
use crate::nor::Nor;
use crate::reset::ResetCause;
use crate::soc::Soc;
use board::{BoardSpec, Fabric, ModelFactory, PartSpec, PinSpec};

/// The chip alone on the board. GPIO0 to GPIO48 are soldered to nets of the same name, with nothing else on them.
pub(crate) fn bare() -> (Soc, Memory) {
    with(&[], |_| None)
}

/// The chip with other parts. Their pins refer to nets by name, `GPIO5` for a pad of the chip.
pub(crate) fn with(parts: &[PartSpec], models: ModelFactory) -> (Soc, Memory) {
    of(&crate::S3, parts, models)
}

/// The same for any chip.
pub(crate) fn of(kind: &'static crate::Chip, parts: &[PartSpec], models: ModelFactory) -> (Soc, Memory) {
    let last = if kind.usb_pads[0] == 19 { 48 } else { 21 };
    let pads = (0..=last).filter(|n| !(22..=25).contains(n)).map(|n| format!("GPIO{n}"));
    let pads: Vec<String> = pads.chain(["3V3", "GND", "EN"].map(str::to_owned)).collect();
    let pin = |name: &String| PinSpec { number: name.clone(), name: name.clone(), net: Some(name.clone()) };
    let chip = PartSpec {
        reference: "U1".to_owned(),
        model: "ESP32S3".to_owned(),
        pins: pads.iter().map(pin).collect(),
        ..PartSpec::default()
    };
    let mut nets = pads;
    for name in parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.as_ref()) {
        if !nets.contains(name) {
            nets.push(name.clone());
        }
    }
    let parts = std::iter::once(chip).chain(parts.iter().cloned()).collect();
    let spec = BoardSpec { name: "bench".to_owned(), processors: vec!["U1".to_owned()], nets, parts, faults: Vec::new() };
    let fabric = Fabric::new(&spec, models).unwrap();
    let part = fabric.processors()[0];
    let (mut mem, blocks) = memory::build(kind, &vec![0xFF; 0x10_0000], 0).unwrap();
    let flash = Nor::new(blocks.flash, 0x10_0000, 1);
    let memories = Memories { flash, psram: None, outside: None };
    let mut soc = Soc::new(kind, &fabric, part, blocks, memories, &Identity::from_seed(1), 1);
    soc.fabric = Box::new(fabric);
    soc.reset(&mut mem, ResetCause::Chip, [true; 2]);
    (soc, mem)
}
