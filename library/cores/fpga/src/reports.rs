//! What every programmable chip tells about itself: that something is wrong, and what it measured. The mistake behind it is left to the
//! reader.
use crate::pins::Supplies;
use board::{Fabric, Kind, PinId, Severity, Story};

/// Volts at a supply, for the evidence.
pub fn with_supply(story: Story, supplies: &Supplies, supply: usize) -> Story {
    story.volts(supplies.name(supply), Some(supplies.volts(supply)))
}
/// A pin and what it is wired to.
pub fn with_pin(story: Story, board: &Fabric, pin: Option<PinId>) -> Story {
    let Some(pin) = pin else { return story };
    let net = board.net_of(pin).map_or_else(|| "not connected".to_string(), |net| format!("on {}", board.net_name(net)));
    story.shows(board.pin_label(pin), net)
}

pub fn no_power(board: &mut Fabric, name: &str, supplies: &Supplies, supply: usize) {
    board.report(Severity::Error, Kind::Silent, &[name], || {
        with_supply(Story::new(format!("{name} does not start: a supply is missing or too low")), supplies, supply)
    });
}

/// What came in instead of a bitstream.
pub fn with_bytes(story: Story, first: &[u8], count: usize, problem: &str) -> Story {
    let first: Vec<String> = first.iter().map(|byte| format!("{byte:02X}")).collect();
    story.shows("first bytes", first.join(" ")).shows("bytes read", count.to_string()).shows("problem", problem)
}
/// There is a flash and it has nothing but FF, which is no fault of the board.
pub fn is_empty_flash(board: &Fabric, first: &[u8]) -> bool {
    board.spi_answered() && !first.is_empty() && first.iter().all(|byte| *byte == 0xFF)
}

/// Something about the design, with a word for what it is about.
pub fn trouble(board: &mut Fabric, name: &str, kind: Kind, about: &str, text: &str) {
    board.report(Severity::Warning, kind, &[name, about], || format!("{name}: {text}"));
}
pub fn never_settles(board: &mut Fabric, name: &str) {
    board.report(Severity::Warning, Kind::Program, &[name, "gates"], || {
        format!("gates of the design in {name} drive each other in a circle and never settle")
    });
}
/// The design uses this pin, and its bank has no supply.
pub fn dead_bank(board: &mut Fabric, name: &str, pin: PinId, bank: &str) {
    let label = board.pin_label(pin);
    board.report(Severity::Error, Kind::Power, &[name, bank], || {
        Story::new(format!("the design in {name} uses pins whose supply {bank} is missing")).shows("pin", label)
    });
}
/// What a real board leaves to chance: the design reads this pin, which has no pull. Nobody may drive it.
pub fn open_input(board: &mut Fabric, name: &str, pin: PinId) {
    if board.volts(pin).is_none() && board.clock(pin).is_none() {
        let label = board.pin_label(pin);
        let net = board.net_of(pin).map_or_else(|| label.clone(), |net| board.net_name(net).to_owned());
        board.report(Severity::Info, Kind::Level, &[name, &net], || {
            format!("the design in {name} reads {label}, which floats: it may read as anything")
        });
    }
}
/// The clock of a PLL may come later.
pub fn no_reference(board: &mut Fabric, name: &str) {
    board.report(Severity::Warning, Kind::Silent, &[name, "PLL"], || {
        format!("the PLL in {name} does not run: no clock arrives at its reference input")
    });
}
