//! What lines do to their neighbours: crosstalk, on digital inputs and on analog ones.
use crate::circuit::{Class, Role, plain};
use crate::numbers::Numbers;
use crate::signals::{DRIVER, INPUT, SWING};
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::NetId;
use physics::wiring::{Pin, Wiring};

/// Edge of a usual strong pin; the fastest ones there are would double this.
const EDGE: f64 = 1.0e-9;
/// A pin that holds a level, and the pull resistor of a bus.
const HELD: f64 = 50.0;
const PULLED: f64 = 4700.0;
/// Room of a 3.3 V input between what is sent and what it takes for the other level (JESD8C: 0.4 V).
const DIGITAL: f64 = 0.4;
/// An analog input shows this much: about one step of 10 bits.
const ANALOG: f64 = 3e-3;

/// Whether a line carries a voltage whose exact value counts.
fn is_analog(numbers: &Numbers, net: NetId) -> bool {
    const WORDS: [&str; 12] = ["ADC", "AIN", "VREF", "AREF", "SENSE", "MIC", "AUDIO", "NTC", "THERM", "CVBS", "VIDEO", "ANALOG"];
    let name = plain(&numbers.board.layout.nets[net]).to_uppercase();
    WORDS.iter().any(|word| name.split(|c: char| !c.is_ascii_alphanumeric()).any(|own| own.starts_with(word)))
}

struct Hit {
    volts: f64,
    victim: usize,
    from: NetId,
    is_analog: bool,
}

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let is_active = |pad: &usize| matches!(numbers.class(*pad), Class::Chip | Class::Processor);
    let nets: Vec<NetId> = (0..board.circuit.nets.len())
        .filter(|net| board.circuit.nets[*net].role == Role::Signal && !board.circuit.nets[*net].tracks.is_empty())
        .collect();
    let pins = nets.iter().flat_map(|net| &board.circuit.nets[*net].pads).map(|pad| Pin { pad: *pad, farad: INPUT, ohms: None });
    let pins: Vec<Pin> = pins.collect();
    if pins.is_empty() {
        return;
    }
    let wiring = Wiring::new(numbers.lines, &nets, &pins, &[]);
    let mut hits: Vec<Hit> = Vec::new();
    // every other line is held by the pin that drives it, or by its pull resistor
    let held = nets.iter().filter_map(|net| {
        let pad = board.circuit.nets[*net].pads.iter().find(|pad| is_active(pad))?;
        Some((*net, *pad, if numbers.edge(*net) > EDGE * 5.0 { PULLED } else { HELD }))
    });
    let held: Vec<(NetId, usize, f64)> = held.collect();
    for net in &nets {
        let pads = &board.circuit.nets[*net].pads;
        // a line whose value counts does not jump by itself
        if is_analog(numbers, *net) || numbers.edge(*net) > EDGE * 5.0 {
            continue;
        }
        let Some(driver) = pads.iter().find(|pad| is_active(pad)) else { continue };
        let others: Vec<(usize, f64)> = held.iter().filter(|own| own.0 != *net).map(|own| (own.1, own.2)).collect();
        let Some(answer) = wiring.answer(*driver, DRIVER, EDGE, &others) else { continue };
        for victim in answer.victims.iter().filter(|victim| is_active(&victim.pad)) {
            let volts = victim.volts.iter().map(|volts| f64::from(volts.abs())).fold(0.0, f64::max) * SWING;
            hits.push(Hit { volts, victim: victim.pad, from: *net, is_analog: is_analog(numbers, victim.net) });
        }
    }
    for (is_analog, room) in [(false, DIGITAL), (true, ANALOG)] {
        let mut own: Vec<&Hit> = hits.iter().filter(|hit| hit.is_analog == is_analog).collect();
        own.sort_by(|a, b| b.volts.total_cmp(&a.volts));
        if let Some(worst) = own.first() {
            out.push(remark(numbers, &own, worst, is_analog, room));
        }
    }
}

fn remark(numbers: &Numbers, hits: &[&Hit], worst: &Hit, is_analog: bool, room: f64) -> Remark {
    let board = numbers.board;
    let place = |hit: &Hit| {
        let pad = &board.layout.pads[hit.victim];
        let nets = [Some(hit.from), pad.net].into_iter().filter_map(|net| board.net(net)).collect();
        Place { parts: vec![board.pad_name(pad)], nets, value: Some((hit.volts * 1e3).round() / 1e3), ..Place::at(pad.at) }
    };
    let over = hits.iter().filter(|hit| hit.volts > room).count();
    let from = &board.layout.nets[worst.from];
    let area = if is_analog { Area::Analog } else { Area::Signals };
    let (rule, kind) = if is_analog { ("analog-coupling", "analog inputs") } else { ("crosstalk", "inputs") };
    let shown = physics::readable(worst.volts, physics::Unit::Volt);
    let remark = if over == 0 && is_analog {
        let why = format!("The strongest, from {from}, reaches {shown}, less than a step of a 10 bit converter.");
        Remark::new(rule, area, Verdict::Fine, "Digital lines do not disturb the analog inputs", why)
    } else if over == 0 {
        let why = format!(
            "The strongest reaches {shown} at an input, from {from}. Distance counts against the height over the ground, not against the \
             width of the line, and here all of them are far enough."
        );
        Remark::new(rule, area, Verdict::NotHere, "Lines nearer to each other than three times their width (3W rule)", why)
    } else {
        let title = format!("Neighbours that couple too much into {kind}: {over}");
        let why = if is_analog {
            format!(
                "An edge on {from} puts {shown} on the input for some nanoseconds; a reading taken just then is wrong by that much."
            )
        } else {
            format!("An edge on {from} puts {shown} on the input; with a little noise beside it that is an edge nobody has sent.")
        };
        // an analog input is read rarely and mostly has a capacitor; whether it matters is for the owner to say
        Remark::new(rule, area, if is_analog { Verdict::Minor } else { Verdict::Worth }, title, why).improve(
            "Move the lines apart where they run side by side, put ground between or right below, or make the edges slower.",
        )
    };
    remark
        .found("reaches the worst input", (worst.volts * 1e3).round() / 1e3, "V")
        .counts(if is_analog { "a step of 10 bits" } else { "room of an input" }, room, "V")
        .sure(Sure::Rough, Basis::Computed)
        .source("coupled lines of the drawn copper, edges of 1 ns from a pin of 30 ohm; LearnEMC (T. Hubing), EMC Design Myths, on the 3W rule")
        .places(hits.iter().take(over.max(1)).map(|hit| place(hit)).collect())
}
