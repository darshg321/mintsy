//! A microcontroller of the library with nothing but its supply, crystals and a USB cable: for firmware that nobody has a board for.
use board::{BoardSpec, Line, Ns, PartSpec, PinSpec, Program, SerialPort};
use machine::Machine;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use usb::Computer;

const MS: Ns = 1_000_000;

fn part(reference: &str, model: &str, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    PartSpec { reference: reference.into(), model: model.into(), pins: pins.iter().map(pin).collect(), ..PartSpec::default() }
}

fn figure(mut part: PartSpec, name: &str, value: f64) -> PartSpec {
    part.params.insert(name.into(), json!(value));
    part
}

/// The chip of this entry as U1, every pad of its packages on a net of the same name. `hse` in MHz, 0 for no crystal; `pulls` are pads
/// with 4.7 k to the supply.
pub fn board(entry: &str, hse: f64, has_lse: bool, pulls: &[&str]) -> Result<BoardSpec, String> {
    linked::register();
    let library = library::Library::built_in()?;
    if let Some(problem) = library.problems().find(|problem| problem.file.contains(entry)) {
        return Err(format!("{}: {}", problem.file, problem.message));
    }
    let entry = library.entry(entry).ok_or("no such entry")?;
    let roles: BTreeSet<&str> = entry.package.iter().flat_map(|package| package.pads.values()).map(String::as_str).collect();
    let net = |role: &&str| match *role {
        name if name.starts_with("VDD") || matches!(name, "VBAT" | "VREF+" | "VLCD") => "+3V3".to_owned(),
        name if name.starts_with("VSS") || matches!(name, "VREF-" | "BOOT0") => "GND".to_owned(),
        name => name.to_owned(),
    };
    let nets: Vec<String> = roles.iter().map(net).collect();
    let pins: Vec<(&str, &str)> = roles.iter().copied().zip(nets.iter().map(String::as_str)).collect();
    let chip = PartSpec { params: entry.defaults(), ..part("U1", &entry.model, &pins) };
    let host = [("VBUS", "VBUS"), ("DP", "PA12"), ("DM", "PA11"), ("GND", "GND")];
    let mut parts = vec![
        chip,
        figure(part("BAT1", "Battery", &[("POS", "+3V3"), ("NEG", "GND")]), "volts", 3.3),
        PartSpec { external: true, ..part("PC1", "UsbHost", &host) },
    ];
    let oscillator =
        [("PH0", "PH1"), ("PF0", "PF1"), ("OSC_IN", "OSC_OUT"), ("PD0", "PD1")].into_iter().find(|(pad, _)| roles.contains(pad));
    let watch = has_lse.then_some(("PC14", "PC15"));
    for (reference, hertz, pads) in [("X1", hse * 1e6, oscillator.filter(|_| hse > 0.0)), ("X2", 32_768.0, watch)] {
        let Some((input, output)) = pads else { continue };
        parts.push(figure(part(reference, "Crystal", &[("OSC1", input), ("OSC2", output)]), "hz", hertz));
    }
    for name in ["VCAP_1", "VCAP_2"].into_iter().filter(|name| roles.contains(name)) {
        parts.push(figure(part(&format!("C-{name}"), "Capacitor", &[("1", name), ("2", "GND")]), "farads", 2.2e-6));
    }
    if entry.params["chip"]["units"].get("USB").is_some() {
        // these chips leave the pull-up at D+ to the board
        parts.push(figure(part("R-USB", "Resistor", &[("1", "+3V3"), ("2", "PA12")]), "ohms", 1500.0));
    }
    for pad in pulls {
        parts.push(figure(part(&format!("R-{pad}"), "Resistor", &[("1", "+3V3"), ("2", pad)]), "ohms", 4700.0));
    }
    let nets: BTreeSet<String> = parts.iter().flat_map(|p| p.pins.iter().filter_map(|p| p.net.clone())).collect();
    let nets = nets.into_iter().collect();
    Ok(BoardSpec { name: "chip".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() })
}

/// A thermistor at room temperature at each of these pads, as on printer boards: 100 k to ground, 4.7 k to the supply.
pub fn warm(spec: &mut BoardSpec, pads: &[&str]) {
    for pad in pads {
        spec.parts.push(figure(part(&format!("R-{pad}"), "Resistor", &[("1", "+3V3"), ("2", pad)]), "ohms", 4700.0));
        spec.parts.push(figure(part(&format!("NTC-{pad}"), "Resistor", &[("1", pad), ("2", "GND")]), "ohms", 100_000.0));
    }
}

/// A board with one processor and the computer at the other end of its USB cable.
pub struct Desk {
    pub machine: Machine,
    pub computer: Computer,
    open: Option<usize>,
}

impl Desk {
    pub fn new(spec: &BoardSpec, programs: &[Program]) -> Result<Self, String> {
        let mut machine = Machine::new(spec, linked::model, programs)?;
        let computer = Computer::new(&mut machine, spec.processors.iter().map(String::as_str));
        Ok(Self { machine, computer, open: None })
    }
    /// `board` with this firmware.
    pub fn with(spec: &BoardSpec, firmware: &Path) -> Result<Self, String> {
        let program = Program { processor: spec.processors[0].clone(), file: firmware.into(), ..Program::default() };
        Self::new(spec, &[program])
    }
    /// Lets time pass and opens the first serial port that appears.
    pub fn run(&mut self, ms: u64) -> Result<(), String> {
        self.computer.run_for(&mut self.machine, ms * MS)?;
        if self.open.is_none() {
            self.open = self.computer.ports().iter().position(|port| port.ready);
            if let Some(port) = self.port() {
                port.configure(Line { baud: 115_200, dtr: true, rts: true });
            }
        }
        Ok(())
    }
    pub fn port(&mut self) -> Option<&mut usb::Port> {
        self.computer.port(self.open?)
    }
    /// What has come over the serial port since the last call.
    pub fn heard(&mut self) -> String {
        self.port().map_or_default(|port| String::from_utf8_lossy(&port.take()).into_owned())
    }
    /// Sends a line and collects what comes back until it contains `wanted`.
    pub fn ask(&mut self, line: &str, wanted: &str, patience_ms: u64) -> Result<String, String> {
        self.port().ok_or("there is no serial port")?.send(format!("{line}\n").as_bytes());
        self.wait(wanted, patience_ms)
    }
    pub fn wait(&mut self, wanted: &str, patience_ms: u64) -> Result<String, String> {
        let mut text = String::new();
        for _ in 0..patience_ms.div_ceil(10) {
            self.run(10)?;
            text += &self.heard();
            if text.contains(wanted) {
                return Ok(text);
            }
        }
        Err(format!("no '{wanted}' within {patience_ms} ms, only: {text}"))
    }
    /// The state of the only processor.
    pub fn status(&self) -> Value {
        let all = self.machine.status();
        all.as_object().and_then(|all| all.values().next()).cloned().unwrap_or_default()
    }
}
