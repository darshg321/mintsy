//! Buses whose lines only a resistor pulls up.
use crate::circuit::{Class, Role, plain};
use crate::numbers::Numbers;
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::NetId;
use physics::Unit;
use std::fmt::Write;

/// The rule, for whoever has said it already in another way.
pub const PULL_UPS: &str = "i2c-pull-ups";

/// Resistors inside of chips that pull a line up, where they have some: 30 to 80 kiloohms.
const INSIDE: f64 = 45e3;
/// From 0.3 to 0.7 of the supply, in times of resistance and capacitance.
const RISES: f64 = 0.8473;
/// Allowed at 400 kHz (UM10204, table 10).
const ALLOWED: f64 = 300e-9;
const PIN: f64 = 10e-12;

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let is_line = |id: NetId| {
        let name = plain(&board.layout.nets[id]).to_uppercase();
        let has = |word: &str| {
            name.split(|c: char| !c.is_ascii_alphanumeric()).any(|own| own.trim_end_matches(|c: char| c.is_ascii_digit()) == word)
        };
        // "SDA", "I2C_SCL1"; two chips at least, or a chip and a plug
        let net = &board.circuit.nets[id];
        let ends =
            net.pads.iter().filter(|pad| matches!(numbers.class(**pad), Class::Chip | Class::Processor | Class::Connector));
        (has("SDA") || has("SCL")) && net.role == Role::Signal && ends.count() >= 2 && is_chip_on(numbers, id)
    };
    let bare: Vec<NetId> = (0..board.layout.nets.len()).filter(|id| is_line(*id) && !is_pulled(numbers, *id)).collect();
    let Some(worst) = bare.iter().copied().max_by(|a, b| farads(numbers, *a).total_cmp(&farads(numbers, *b))) else { return };
    let names: Vec<&str> = bare.iter().map(|id| plain(&board.layout.nets[*id])).collect();
    let rise = RISES * INSIDE * farads(numbers, worst);
    let plugs: Vec<String> = bare
        .iter()
        .flat_map(|id| &board.circuit.nets[*id].pads)
        .filter(|pad| numbers.class(**pad) == Class::Connector)
        .map(|pad| board.part_name(board.layout.part_of(&board.layout.pads[*pad])))
        .collect();
    let title = format!("The I2C bus {} has no pull-up resistors on the board", names.join(", "));
    let mut why = format!(
        "Its lines go high only through resistors inside of chips, usually {}. With {} on the line that takes {}; 400 kHz allows {}.",
        physics::readable(INSIDE, Unit::Ohm),
        physics::readable(farads(numbers, worst), Unit::Farad),
        physics::readable(rise, Unit::Second),
        physics::readable(ALLOWED, Unit::Second)
    );
    if let Some(plug) = plugs.first() {
        let _ = write!(why, " A module in {plug} may bring its own.");
    }
    let places = bare.iter().map(|id| {
        let at = board.circuit.nets[*id].pads.first().map_or_default(|pad| board.layout.pads[*pad].at);
        Place { nets: vec![board.layout.nets[*id].clone()], ..Place::at(at) }
    });
    out.push(
        Remark::new(PULL_UPS, Area::Signals, if plugs.is_empty() { Verdict::Worth } else { Verdict::Minor }, title, why)
            .found("time to rise", rise * 1e9, "ns")
            .counts("allowed at 400 kHz", ALLOWED * 1e9, "ns")
            .improve("Put 2.2 to 4.7 kiloohms from each line to the supply of the bus.")
            .sure(Sure::Likely, Basis::Drawing)
            .source("NXP UM10204, I2C-bus specification, table 10 and 7.1")
            .places(places.collect()),
    );
}

fn is_chip_on(numbers: &Numbers, net: NetId) -> bool {
    numbers.board.circuit.nets[net].pads.iter().any(|pad| matches!(numbers.class(*pad), Class::Chip | Class::Processor))
}

fn farads(numbers: &Numbers, net: NetId) -> f64 {
    numbers.lines.farad(net).value + PIN * numbers.board.circuit.nets[net].pads.len() as f64
}

/// Whether a resistor, or a network of them, leads from this net to a supply, or on to a line that has one.
fn is_pulled(numbers: &Numbers, from: NetId) -> bool {
    let board = numbers.board;
    let mut seen = vec![from];
    let mut next = 0;
    while next < seen.len() {
        for pad in &board.circuit.nets[seen[next]].pads {
            let part = board.layout.pads[*pad].part;
            if !board.layout.parts[part].is_fitted {
                continue;
            }
            let others = || board.layout.pads_of(part).iter().filter_map(|pad| pad.net);
            match board.circuit.classes[part] {
                Class::Resistor if others().any(|net| board.circuit.nets[net].role == Role::Supply) => return true,
                // a jumper that connects the resistor, a resistor in series, a transistor that shifts the level
                Class::Resistor | Class::Switch | Class::Other | Class::Ferrite if board.layout.parts[part].pads <= 8 => {
                    for net in others().filter(|net| board.circuit.nets[*net].role == Role::Signal) {
                        if !seen.contains(&net) {
                            seen.push(net);
                        }
                    }
                }
                _ => {}
            }
        }
        next += 1;
        if next > 12 {
            break;
        }
    }
    false
}
