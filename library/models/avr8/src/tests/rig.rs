//! A chip with a supply, a crystal and wires at all of its pins, whose other ends the test holds.
use crate::firmware::Firmware;
use crate::machine::Avr8;
use board::{BoardSpec, Fabric, Level, Ns, PartId, PartSpec, PinEvent, PinId, Processor};
use serde_json::{Value, json};
use std::path::Path;
use testbench::{part, resistor};

pub(crate) struct Rig {
    pub board: Box<Fabric>,
    pub chip: Avr8,
    bench: PartId,
    time: Ns,
    heard: Vec<PinEvent>,
}

/// All pads of a chip with a net named like the pad.
fn pins(chip: &str) -> Vec<(String, String)> {
    let chip = crate::chip::Chip::find(chip).unwrap();
    let own = chip.pads.iter().map(|pad| pad.name.clone());
    let system = ["VCC", "GND", "AVCC", "AREF", "RESET", "XTAL1", "XTAL2", "D+", "D-", "VBUS"].map(str::to_owned);
    // where they are on pins of ports they have the names of those
    let taken = |name: &String| chip.pad(&format!("CPU.{name}")).is_none();
    own.chain(system)
        .filter(taken)
        .map(|name| (name.clone(), if matches!(name.as_str(), "AVCC" | "VBUS") { "VCC".into() } else { name }))
        .collect()
}

impl Rig {
    /// `hz`: of the crystal, 0 without one. `fuses` as in the file of a board.
    pub fn new(chip: &str, hz: u32, fuses: &str, program: &[u16], more: Vec<PartSpec>) -> Self {
        let bytes: Vec<u8> = program.iter().flat_map(|word| word.to_le_bytes()).collect();
        Self::with(chip, hz, fuses, (!program.is_empty()).then(|| Firmware::from_bytes(bytes)).as_ref(), more, &json!({}), &[])
    }
    /// An ATmega328P on a module, with figures and pins that only modules have. Its supply is left to the test.
    pub fn module(program: &[u16], figures: &Value, pins: &[(&str, &str)]) -> Self {
        let bytes: Vec<u8> = program.iter().flat_map(|word| word.to_le_bytes()).collect();
        let mut rig = Self::with("ATmega328P", 0, "FF DF FF", Some(&Firmware::from_bytes(bytes)), vec![], figures, pins);
        rig.release("VCC");
        rig
    }
    pub fn load(chip: &str, hz: u32, fuses: &str, file: &Path, more: Vec<PartSpec>) -> Self {
        Self::with(chip, hz, fuses, Some(&Firmware::load(file).unwrap()), more, &json!({}), &[])
    }
    fn with(
        chip: &str,
        hz: u32,
        fuses: &str,
        program: Option<&Firmware>,
        more: Vec<PartSpec>,
        figures: &Value,
        extra: &[(&str, &str)],
    ) -> Self {
        let own = pins(chip);
        let own: Vec<(&str, &str)> =
            own.iter().map(|(name, net)| (name.as_str(), net.as_str())).chain(extra.iter().copied()).collect();
        // DS40002061 figure 29-1
        let mut params = json!({ "chip": chip, "speed": [[1.8, 4], [2.7, 10], [4.5, 20]] });
        for (name, figure) in figures.as_object().unwrap() {
            params[name] = figure.clone();
        }
        if !fuses.is_empty() {
            params["fuses"] = json!(fuses);
        }
        let mut parts = vec![part("U1", "AVR8", chip, params, &own)];
        if hz > 0 {
            // the oscillator has pins of its own or shares them with a port
            let known = crate::chip::Chip::find(chip).unwrap();
            let [one, two] = ["XTAL1", "XTAL2"]
                .map(|name| known.pad(&format!("CPU.{name}")).map_or(name.to_owned(), |(port, bit)| format!("P{port}{bit}")));
            parts.push(part("Y1", "Crystal", "", json!({ "hz": hz }), &[("OSC1", &one), ("OSC2", &two)]));
        }
        parts.extend(more);
        let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
        nets.sort();
        nets.dedup();
        let wires: Vec<(&str, &str)> = nets.iter().map(|net| (net.as_str(), net.as_str())).collect();
        parts.push(part("T1", "Mcu", "", json!({}), &wires));
        let spec = BoardSpec { name: "rig".into(), processors: vec!["U1".into(), "T1".into()], nets, parts, faults: vec![] };
        let mut board = Box::new(Fabric::new(&spec, testbench::model).unwrap());
        let (own, bench) = (board.part("U1").unwrap(), board.part("T1").unwrap());
        let chip = Avr8::new(&spec.parts[0], &mut board, own, program).unwrap();
        let mut rig = Self { board, chip, bench, time: 0, heard: Vec::new() };
        rig.drive("GND", 0.0);
        rig.drive("VCC", 5.0);
        rig
    }
    pub fn pin(&self, net: &str) -> PinId {
        self.board.pin_of(self.bench, net).unwrap_or_else(|| panic!("no net {net}"))
    }
    pub fn drive(&mut self, net: &str, volts: f64) {
        let pin = self.pin(net);
        self.board.drive(pin, volts, 1.0);
    }
    pub fn release(&mut self, net: &str) {
        let pin = self.pin(net);
        self.board.release(pin);
    }
    pub fn high(&self, net: &str) -> bool {
        self.board.level(self.pin(net)) == Level::High
    }
    pub fn volts(&self, net: &str) -> f64 {
        self.board.volts(self.pin(net)).unwrap_or(f64::NAN)
    }
    pub fn run(&mut self, time: Ns) {
        self.time += time;
        self.chip.run_until(&mut self.board, self.time).unwrap();
        self.heard.extend(self.board.take_events(self.bench));
    }
    /// What the wires did since the last call.
    pub fn events(&mut self) -> Vec<PinEvent> {
        std::mem::take(&mut self.heard)
    }
    /// Edges on a wire as time and level, since the last call.
    pub fn edges(&mut self, net: &str) -> Vec<(Ns, bool)> {
        let wire = self.pin(net);
        let level = |event: &PinEvent| match event {
            PinEvent::Level { at, pin, level } if *pin == wire && *level != Level::Floating => Some((*at, *level == Level::High)),
            _ => None,
        };
        self.events().iter().filter_map(level).collect()
    }
    pub fn found(&self, text: &str) -> bool {
        self.board.findings().iter().any(|finding| finding.message.contains(text))
    }
    pub fn status(&self) -> Value {
        self.chip.status()
    }
}

/// A wire that holds `net` at a level through a resistor.
pub(crate) fn pull(net: &str, to: &str) -> PartSpec {
    resistor(&format!("R{net}"), 10e3, net, to)
}
