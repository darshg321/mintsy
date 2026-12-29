//! Coils for near fields: whether they and their chip are tuned to the frequency of the readers.
use crate::circuit::Class;
use crate::numbers::Numbers;
use crate::{Area, Basis, Remark, Sure, Verdict};
use kicad::layout::NetId;
use physics::{Unit, Value};

/// NFC and RFID of phones and door locks, in hertz (ISO/IEC 14443 and 15693).
const NFC: f64 = 13.56e6;
/// Part of the frequency by which it may be off: half the width of the resonance of a usual tag with its chip (quality about 10 to 20).
const OFF: f64 = 0.05;

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    // looking for windings takes a while, and only such a chip makes something of them
    if !numbers.board.fitted().any(|(_, part)| numbers.board.circuit.value(part, "coil_farads").is_some()) {
        return;
    }
    for winding in numbers.copper.windings() {
        let Some((chip, farads)) = tuned_by(numbers, [winding.nets.0, winding.nets.1]) else { continue };
        let coil = numbers.lines.coil(&winding, NFC);
        // chips are made to within some percent
        let inside = Value { value: farads, low: farads * 0.95, high: farads * 1.05, unit: Unit::Farad, ..coil.capacitance };
        out.push(remark(numbers, &chip, winding.part, &coil.resonance(inside), farads + coil.capacitance.value));
    }
}

/// The chip across the coil and all capacitance it brings, with that of capacitors beside it.
fn tuned_by(numbers: &Numbers, nets: [NetId; 2]) -> Option<(String, f64)> {
    let board = numbers.board;
    let mut chip = None;
    let mut farads = 0.0;
    for (index, part) in board.fitted() {
        let on = |net: NetId| board.layout.pads_of(index).iter().any(|pad| pad.net == Some(net));
        if !on(nets[0]) || !on(nets[1]) {
            continue;
        }
        if let Some(own) = board.circuit.value(part, "coil_farads") {
            chip = Some(board.part_name(part));
            farads += own;
        } else if board.circuit.classes[index] == Class::Capacitor {
            farads += board.circuit.value(part, "farads").unwrap_or(0.0);
        }
    }
    chip.map(|chip| (chip, farads))
}

fn remark(numbers: &Numbers, chip: &str, part: usize, resonance: &Value, farads: f64) -> Remark {
    let board = numbers.board;
    let megahertz = |hertz: f64| hertz / 1e6;
    let off = resonance.value / NFC - 1.0;
    // sure only if the whole range is outside
    let is_out = resonance.low > NFC * (1.0 + OFF) || resonance.high < NFC * (1.0 - OFF);
    let coil = board.part_name(&board.layout.parts[part]);
    let verdict = match (off.abs() > OFF, is_out) {
        (true, true) => Verdict::Worth,
        (true, false) => Verdict::Minor,
        _ => Verdict::Fine,
    };
    let title = if verdict == Verdict::Fine {
        format!("Coil {coil} and {chip} are tuned to the readers")
    } else {
        format!("Coil {coil} with {chip} is tuned to {:.1} MHz, the readers send at 13.56", megahertz(resonance.value))
    };
    let why = format!(
        "By its drawing it lies between {:.1} and {:.1} MHz. Out of tune the chip gets a small part of the voltage, so a phone has to come \
         closer, or does not find it.",
        megahertz(resonance.low),
        megahertz(resonance.high)
    );
    let mut remark = Remark::new("coil-tuning", Area::Radio, verdict, title, why)
        .found("resonance", megahertz(resonance.value), "MHz")
        .counts("readers send at", megahertz(NFC), "MHz")
        .sure(Sure::Likely, Basis::Computed)
        .source("inductance of the drawn coil and the capacitance in the datasheet of the chip; ST AN2972, how to design an antenna for dynamic NFC tags")
        .places(vec![crate::making::place(board, part)]);
    if verdict != Verdict::Fine {
        // the inductance stays: the capacitance has to change with the square of the frequency
        let change = farads * ((resonance.value / NFC).powi(2) - 1.0);
        remark = remark.improve(if change > 0.0 {
            format!("Leave room for a capacitor across the coil (about {:.0} pF, to be found by trying), or give it a little more turn.", change * 1e12)
        } else {
            "Make the coil a little smaller, or take a turn off.".to_owned()
        });
    }
    remark
}
