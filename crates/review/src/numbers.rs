//! What the rules that need physics share: the copper ready to be asked, the ground, and how fast edges are.
use crate::circuit::{Class, Role};
use crate::folklore::FAST_EDGE;
use crate::{Basis, Board, Sure};
use kicad::layout::NetId;
use physics::Copper;
use physics::line::Lines;
use physics::supply::Supplies;
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;

/// Supply pins of one chip that are looked at.
const MOST_PINS: usize = 6;
/// On a supply with so many pads fewer of them will do, because the work grows with the third power.
const CROWDED: usize = 80;
const FEW_PINS: usize = 2;

pub struct Numbers<'a> {
    pub board: &'a Board,
    pub copper: &'a Copper<'a>,
    pub lines: &'a Lines<'a>,
    /// The ground with the most pads.
    pub ground: Option<NetId>,
    /// The ground solved once for all who ask about supplies.
    supplies: OnceCell<Option<Supplies<'a>>>,
    /// Questions that found no answer, for the end of the report.
    pub silent: RefCell<Vec<String>>,
}

impl<'a> Numbers<'a> {
    pub fn new(board: &'a Board, lines: &'a Lines<'a>, copper: &'a Copper<'a>) -> Self {
        let grounds = board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role == Role::Ground);
        let ground = grounds.max_by_key(|(_, net)| net.pads.len()).map(|(id, _)| id);
        Self { board, copper, lines, ground, supplies: OnceCell::new(), silent: RefCell::default() }
    }

    pub fn supplies(&self) -> Option<&Supplies<'a>> {
        self.supplies.get_or_init(|| Supplies::new(self.lines, self.ground?)).as_ref()
    }

    /// Current out of the copper into a pad, in amperes.
    pub fn amps(&self, pad: usize) -> f64 {
        let layout = &self.board.layout;
        let pad = &layout.pads[pad];
        self.board.run.as_ref().map_or(0.0, |run| run.into_pad(&layout.part_of(pad).reference, &pad.number))
    }

    /// Where the current of a supply comes from: measured, or a pin that says so, or a coil or plug that must be it.
    pub fn source(&self, net: NetId) -> Option<usize> {
        let layout = &self.board.layout;
        let pads = || self.board.circuit.nets[net].pads.iter().copied();
        let measured = pads().filter(|pad| self.amps(*pad) < -1e-4).min_by(|a, b| self.amps(*a).total_cmp(&self.amps(*b)));
        let told = || pads().find(|pad| layout.pads[*pad].pin_type == "power_out");
        let coil = || pads().find(|pad| matches!(self.class(*pad), Class::Inductor | Class::Ferrite));
        let plug = || pads().find(|pad| self.class(*pad) == Class::Connector);
        measured.or_else(told).or_else(coil).or_else(plug)
    }

    /// Supply pads of the chips on a net with the amperes that each takes: measured, or the figure of the datasheet at full work, or a
    /// guess for a chip without one.
    pub fn loads(&self, net: NetId) -> Vec<(usize, f64)> {
        let layout = &self.board.layout;
        let source = self.source(net);
        let mut chips: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for pad in self.board.circuit.nets[net].pads.iter().copied().filter(|pad| Some(*pad) != source) {
            if matches!(self.class(pad), Class::Chip | Class::Processor) && layout.part_of(&layout.pads[pad]).is_fitted {
                chips.entry(layout.pads[pad].part).or_default().push(pad);
            }
        }
        let mut loads = Vec::new();
        for (part, mut pads) in chips {
            // a pin that is only tied to the supply, like an enable, takes nothing
            if pads.iter().any(|pad| layout.pads[*pad].pin_type == "power_in") {
                pads.retain(|pad| layout.pads[*pad].pin_type == "power_in");
            }
            // a chip with dozens of supply pins is well described by some of them
            let most = if self.board.circuit.nets[net].pads.len() > CROWDED { FEW_PINS } else { MOST_PINS };
            let step = pads.len().div_ceil(most);
            let all = pads.len() as f64;
            let measured: f64 = pads.iter().map(|pad| self.amps(*pad)).sum();
            let figure = self.figure(part);
            if measured >= figure {
                let kept: Vec<usize> = pads.iter().copied().step_by(step).collect();
                let scale = all / kept.len() as f64;
                loads.extend(kept.into_iter().map(|pad| (pad, self.amps(pad) * scale)).filter(|(_, amps)| *amps > 1e-5));
            } else {
                let kept: Vec<usize> = pads.into_iter().step_by(step).collect();
                let share = figure / kept.len() as f64;
                loads.extend(kept.into_iter().map(|pad| (pad, share)));
            }
        }
        loads
    }

    /// What a chip takes at full work, in amperes.
    fn figure(&self, part: usize) -> f64 {
        /// For chips without a figure: a controller at some tens of megahertz, and any other chip.
        const GUESS: (f64, f64) = (0.05, 0.005);
        let known = self.board.circuit.known.get(&self.board.layout.parts[part].reference);
        let params = known.map(|known| &known.params);
        // rows of megahertz and the milliamperes at them
        let rows = params.and_then(|params| params.get("run_ma")).and_then(|rows| rows.as_array());
        let most = rows.into_iter().flatten().filter_map(|row| row.as_array()?.last()?.as_f64()).fold(0.0, f64::max);
        if most > 0.0 {
            return most * 1e-3;
        }
        let own = params.and_then(|params| params.get("supply_amps")).and_then(serde_json::Value::as_f64);
        own.unwrap_or(if self.board.circuit.classes[part] == Class::Processor { GUESS.0 } else { GUESS.1 })
    }

    /// How to name the currents in a report.
    pub fn currents(&self) -> &'static str {
        match &self.board.run {
            Some(run) if run.with_programs => {
                "measured while its programs ran, or those of the datasheets at full work if they are higher"
            }
            Some(_) => "those of the datasheets at full work, 50 mA for a processor and 5 mA for a chip without a figure",
            None => "taken as 50 mA for a processor and 5 mA for a chip where the library has no figure",
        }
    }

    pub fn basis(&self) -> (Sure, Basis) {
        match &self.board.run {
            Some(run) if run.with_programs => (Sure::Likely, Basis::Run),
            Some(_) => (Sure::Likely, Basis::Datasheet),
            None => (Sure::Rough, Basis::Computed),
        }
    }

    pub fn class(&self, pad: usize) -> Class {
        self.board.circuit.classes[self.board.layout.pads[pad].part]
    }

    /// Time from 0 to 100 % of the fastest edges to be expected on a net.
    pub fn edge(&self, net: NetId) -> f64 {
        let name = crate::circuit::plain(&self.board.layout.nets[net]).to_uppercase();
        // I2C has chips that are made slow, whatever drives the other lines
        if ["SDA", "SCL"].iter().any(|word| name.contains(word)) && !name.contains("SCLK") { 20e-9 } else { FAST_EDGE }
    }
}
