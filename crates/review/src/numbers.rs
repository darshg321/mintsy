//! What the rules that need physics share: the copper ready to be asked, the ground, and how fast edges are.
use crate::circuit::{Class, Role};
use crate::currents::{Along, Demand, Fed};
use crate::folklore::FAST_EDGE;
use crate::needs::Held;
use crate::{Basis, Board, Sure};
use kicad::layout::NetId;
use physics::Copper;
use physics::line::Lines;
use physics::supply::Supplies;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// What is worked out once for all rules, whichever of them asks first.
#[derive(Default)]
pub struct Shared<'a> {
    /// The ground solved for all who ask about supplies.
    supplies: OnceLock<Option<Supplies<'a>>>,
    /// What the parts on each supply take, and whether supplies that feed each other were cut apart for that.
    pub(crate) demands: Mutex<BTreeMap<NetId, (Arc<Demand>, bool)>>,
    /// By net, where it gets its current from.
    pub(crate) feeds: OnceLock<Vec<Option<Fed>>>,
    /// Regulators that lack a capacitor, or of which nobody knows what they need.
    pub(crate) held: OnceLock<Held>,
    pub(crate) along: OnceLock<Vec<Along>>,
}

pub struct Numbers<'a, 's> {
    pub board: &'a Board,
    pub copper: &'a Copper<'a>,
    pub lines: &'a Lines<'a>,
    /// The ground with the most pads.
    pub ground: Option<NetId>,
    pub(crate) shared: &'s Shared<'a>,
    silent: Mutex<Vec<String>>,
}

impl<'a, 's> Numbers<'a, 's> {
    pub fn new(board: &'a Board, lines: &'a Lines<'a>, copper: &'a Copper<'a>, shared: &'s Shared<'a>) -> Self {
        let grounds = board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role == Role::Ground);
        let ground = grounds.max_by_key(|(_, net)| net.pads.len()).map(|(id, _)| id);
        Self { board, copper, lines, ground, shared, silent: Mutex::default() }
    }

    /// Notes a question that found no answer, for the end of the report.
    pub fn leave_open(&self, question: String) {
        self.silent.lock().unwrap_or_else(PoisonError::into_inner).push(question);
    }

    pub fn left_open(self) -> Vec<String> {
        self.silent.into_inner().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn supplies(&self) -> Option<&Supplies<'a>> {
        self.shared.supplies.get_or_init(|| Supplies::new(self.lines, self.ground?)).as_ref()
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
        // a regulator whose symbol calls all its pins passive still names them
        let named = || {
            let is_out = |pad: &usize| {
                let name = layout.pads[*pad].function.to_uppercase();
                name.starts_with("VOUT") || matches!(name.as_str(), "OUT" | "VO" | "OUTPUT")
            };
            pads().find(|pad| self.class(*pad) == Class::Chip && is_out(pad))
        };
        let coil = || pads().find(|pad| matches!(self.class(*pad), Class::Inductor | Class::Ferrite));
        let plug = || pads().find(|pad| self.class(*pad) == Class::Connector);
        measured.or_else(told).or_else(named).or_else(coil).or_else(plug)
    }

    /// How to name the currents in a report.
    pub fn currents(&self) -> &'static str {
        match &self.board.run {
            _ if !self.board.stated.is_empty() => {
                "those that were stated, otherwise measured or of the datasheets at full work, and 5 mA for small chips without a figure"
            }
            Some(run) if run.with_programs => {
                "measured while its programs ran, or those of the datasheets at full work if they are higher, and 5 mA for small chips without a figure"
            }
            _ => "those of the datasheets at full work, and 5 mA for small chips without a figure",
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
