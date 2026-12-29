//! What lines do to their neighbours: crosstalk, on digital inputs and on analog ones.
use crate::circuit::{Class, Role, plain};
use crate::numbers::Numbers;
use crate::signals::{DRIVER, INPUT, SWING, is_clock};
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::NetId;
use physics::wiring::{Pin, Wiring};
use std::fmt::Write;

/// Edge of a usual strong pin; the fastest ones there are would double this.
const EDGE: f64 = 1.0e-9;
/// A pin that holds a level, and the pull resistor of a bus.
const HELD: f64 = 50.0;
const PULLED: f64 = 4700.0;
/// Room of a 3.3 V input between what is sent and what it takes for the other level (JESD8C: 0.4 V).
const DIGITAL: f64 = 0.4;
/// Voltage at which a usual input takes a low level for a high one: between 0.8 and 2.0 V, typically here.
const SEEN: f64 = 1.4;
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
    /// Whether each edge at the input does something by itself.
    is_trigger: bool,
}

/// Lines that run beside others for less than this, in millimetres, cannot give them a tenth of their swing.
const LONG: f64 = 8.0;
/// So many lines are looked at as senders.
const SENDERS: usize = 60;

/// Over what length other signal lines run close beside a net on the same layer.
fn beside(numbers: &Numbers, net: NetId) -> f64 {
    const CLOSE: f64 = 0.5;
    let board = numbers.board;
    let mut length = 0.0;
    for track in board.circuit.nets[net].tracks.iter().map(|track| &board.layout.tracks[*track]) {
        let shape = track.shape();
        let near = board.pieces.near(track.layer, &shape.bounds, CLOSE).map(|index| &board.pieces.all[index]);
        let others = near.filter(|piece| {
            let is_line =
                matches!(piece.what, crate::pieces::What::Track(_)) && board.circuit.role(piece.net) == Some(Role::Signal);
            is_line && piece.net != Some(net) && piece.shape.gap(&shape, CLOSE).is_some()
        });
        let longest = others
            .map(|piece| {
                let (from, to) = (piece.shape.points()[0], piece.shape.points()[piece.shape.points().len() - 1]);
                from.distance(to)
            })
            .fold(0.0, f64::max);
        length += longest.min(track.length());
    }
    length
}

/// Clocks, resets, interrupts and selects act on every edge; data is only read when it has settled.
fn is_trigger(numbers: &Numbers, net: NetId) -> bool {
    const WORDS: [&str; 10] = ["RST", "RESET", "NRST", "IRQ", "INT", "CS", "NSS", "SS", "LATCH", "EN"];
    let name = plain(&numbers.board.layout.nets[net]).to_uppercase();
    is_clock(numbers, net) || name.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| WORDS.contains(&word))
}

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let is_active = |pad: &usize| matches!(numbers.class(*pad), Class::Chip | Class::Processor);
    let nets: Vec<NetId> = (0..board.circuit.nets.len())
        .filter(|net| board.circuit.nets[*net].role == Role::Signal && !board.circuit.nets[*net].tracks.is_empty())
        .collect();
    // every line but the one that jumps is held by the pin that drives it, or by its pull resistor
    let driver = |net: NetId| board.circuit.nets[net].pads.iter().copied().find(|pad| is_active(pad));
    let holds = |net: NetId| if numbers.edge(net) > EDGE * 5.0 { PULLED } else { HELD };
    let pins = nets.iter().flat_map(|net| {
        let driver = driver(*net);
        let pads = board.circuit.nets[*net].pads.iter();
        pads.map(move |pad| Pin { pad: *pad, farad: INPUT, ohms: (Some(*pad) == driver).then(|| holds(*net)) })
    });
    let pins: Vec<Pin> = pins.collect();
    if pins.is_empty() {
        return;
    }
    let wiring = Wiring::new(numbers.lines, &nets, &pins, &[]);
    let mut hits: Vec<Hit> = Vec::new();
    // those that run beside others the longest; what they do not do, shorter ones do less
    let mut senders: Vec<(f64, NetId)> =
        nets.iter().map(|net| (beside(numbers, *net), *net)).filter(|(mm, _)| *mm >= LONG).collect();
    senders.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, net) in senders.iter().take(SENDERS) {
        // a line whose value counts does not jump by itself
        if is_analog(numbers, *net) || numbers.edge(*net) > EDGE * 5.0 {
            continue;
        }
        let Some(driver) = driver(*net) else { continue };
        let Some(answer) = wiring.answer(driver, DRIVER, EDGE, &[]) else { continue };
        for victim in answer.victims.iter().filter(|victim| is_active(&victim.pad)) {
            let volts = victim.volts.iter().map(|volts| f64::from(volts.abs())).fold(0.0, f64::max) * SWING;
            hits.push(Hit {
                volts,
                victim: victim.pad,
                from: *net,
                is_analog: is_analog(numbers, victim.net),
                is_trigger: is_trigger(numbers, victim.net),
            });
        }
    }
    for (is_analog, room) in [(false, DIGITAL), (true, ANALOG)] {
        let mut own: Vec<&Hit> = hits.iter().filter(|hit| hit.is_analog == is_analog).collect();
        own.sort_by(|a, b| b.volts.total_cmp(&a.volts));
        if let Some(worst) = own.first() {
            let mut own = remark(numbers, &own, worst, is_analog, room);
            // the way to the others is shorter, but nobody has looked
            if own.verdict >= Verdict::NotHere && senders.len() > SENDERS {
                let _ = write!(
                    own.reason,
                    " Of {} lines that run beside others the {SENDERS} longest were looked at.",
                    senders.len()
                );
            }
            out.push(own);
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
    // it matters at once where an edge does something and the input takes it for one
    let strong = hits.iter().filter(|hit| hit.volts > room);
    let triggers = strong.clone().filter(|hit| hit.is_trigger && hit.volts > SEEN).count();
    let over = strong.count();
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
        } else if triggers > 0 {
            format!(
                "An edge on {from} puts {shown} on an input. Inputs take {SEEN} V for a high level, and {triggers} that act on every edge \
                 (clocks, resets, selects) get more than that: an edge nobody has sent."
            )
        } else {
            format!(
                "An edge on {from} puts up to {shown} on an input. That eats up its room for noise, but no input that acts on edges gets \
                 the {SEEN} V it takes for a high level, and data lines settle before they are read."
            )
        };
        // an analog input is read rarely and mostly has a capacitor; whether it matters is for the owner to say
        Remark::new(rule, area, if is_analog || triggers == 0 { Verdict::Minor } else { Verdict::Worth }, title, why).improve(
            "Move the lines apart where they run side by side, put ground between or right below, or make the edges slower.",
        )
    };
    remark
        .found("reaches the worst input", (worst.volts * 1e3).round() / 1e3, "V")
        .counts(if is_analog { "a step of 10 bits" } else { "room of an input" }, room, "V")
        .sure(Sure::Rough, Basis::Computed)
        .source("coupled lines of the drawn copper, edges of 1 ns from a pin of 30 ohm; LearnEMC (T. Hubing), EMC Design Myths, on the 3W rule")
        .places(shown_first(hits, over.max(1), triggers > 0).into_iter().map(place).collect())
}

/// Those that count first, each by strength.
fn shown_first<'a>(hits: &[&'a Hit], over: usize, triggers: bool) -> Vec<&'a Hit> {
    let mut shown: Vec<&Hit> = hits.iter().take(over).copied().collect();
    if triggers {
        shown.sort_by_key(|hit| !hit.is_trigger);
    }
    shown
}
