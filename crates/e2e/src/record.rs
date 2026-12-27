//! The script every board goes through and the record of it.
use crate::{Bench, FirmwareView, Port, Setup, status};
use board::{Fabric, Finding, Ns, Severity, TraceEvent};
use msp::Client;
use msp::messages::ApiVersion;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

/// USB enumeration must be over by then. Betaflight takes about a second to boot; a missing sensor costs retries.
const USB_LIMIT: Ns = 6_000_000_000;
/// Betaflight blinks an error code for several seconds before it does anything else when a sensor is missing.
const ANSWER_LIMIT: Ns = 15_000_000_000;
/// After this long the OSD logo is gone, the battery reading has settled and the GPS has been set up.
const WARM_MS: u64 = 7_000;
/// What the pilot does, see `Outcome::stirred`.
const ROLL_US: f64 = 1750.0;

/// Traffic on the wires in a stretch of time, counted by part or net.
#[derive(Debug, Clone, Default)]
pub struct Traffic {
    pub ns: Ns,
    pub spi_bytes: BTreeMap<String, u64>,
    /// Bytes on I2C by the part that answered; "nobody" when none did.
    pub i2c_bytes: BTreeMap<String, u64>,
    pub serial_bytes: BTreeMap<String, u64>,
    pub waves: BTreeMap<String, u64>,
    pub edges: BTreeMap<String, u64>,
    pub events: u64,
    /// Hash over every event with its time.
    pub fingerprint: u64,
}

impl Traffic {
    fn count(&mut self, board: &Fabric, events: &[TraceEvent], hasher: &mut DefaultHasher) {
        let mut add = |map: fn(&mut Self) -> &mut BTreeMap<String, u64>, name: &str| match map(self).get_mut(name) {
            Some(count) => *count += 1,
            None => drop(map(self).insert(name.to_owned(), 1)),
        };
        for event in events {
            match event {
                TraceEvent::Level { net, .. } => add(|t| &mut t.edges, board.net_name(*net)),
                TraceEvent::Spi { part, .. } => add(|t| &mut t.spi_bytes, board.part_name(*part)),
                TraceEvent::I2c { part, .. } => add(|t| &mut t.i2c_bytes, part.map_or("nobody", |p| board.part_name(p))),
                TraceEvent::Serial { net, .. } => add(|t| &mut t.serial_bytes, board.net_name(*net)),
                TraceEvent::Wave { net, .. } | TraceEvent::Clock { net, .. } => add(|t| &mut t.waves, board.net_name(*net)),
            }
            format!("{event:?}").hash(hasher);
        }
        self.events += events.len() as u64;
        self.fingerprint = hasher.finish();
    }

    /// Listens to the whole board for a while.
    pub fn listen(bench: &mut Bench, ms: u64) -> Result<Self, String> {
        let mut traffic = Self { ns: ms * 1_000_000, ..Self::default() };
        let mut hasher = DefaultHasher::new();
        bench.machine.board().set_trace(true);
        for _ in 0..ms {
            bench.run_ms(1)?;
            let events = bench.machine.board().take_trace();
            traffic.count(bench.machine.board(), &events, &mut hasher);
        }
        bench.machine.board().set_trace(false);
        Ok(traffic)
    }
}

/// What came of switching a board on.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub setup: Setup,
    /// Mistakes the importer sees without simulating.
    pub checks: Vec<Finding>,
    /// What the simulation found, up to the end of the script.
    pub findings: Vec<Finding>,
    /// Why the CPU locked up, if it did.
    pub lockup: Option<String>,
    /// When the computer had the serial port open.
    pub usb_at: Option<Ns>,
    /// When the firmware first answered on it, after the settings were saved.
    pub answers_at: Option<Ns>,
    /// Answers to `Setup::settings`.
    pub typed: Vec<String>,
    /// What the firmware says once everything has settled, and why it could not be asked.
    pub firmware: Option<FirmwareView>,
    pub silence: Option<String>,
    /// The same after the pilot moved the roll stick and the craft was tilted.
    pub stirred: Option<FirmwareView>,
    /// `Fabric::describe` when `firmware` was asked, and at the end.
    pub board: Value,
    pub board_after: Value,
    /// Status of the processor when `firmware` was asked.
    pub mcu: Value,
    pub traffic: Traffic,
    /// The ESC's view of the motors while the app's motor sliders are up, one different value per motor.
    pub esc_driven: Value,
    /// The firmware's view of the same moment, with the motor speeds it hears from the ESC.
    pub driven: Option<FirmwareView>,
    /// CLI answers: `status` and `flash_info`.
    pub cli: BTreeMap<&'static str, String>,
    pub registers: Vec<u64>,
    pub instructions: u64,
    pub simulated: Ns,
    pub wall_seconds: f64,
}

/// Motor slider positions, one per motor so that crossed wires show.
pub const SLIDERS: [u16; 4] = [1100, 1200, 1300, 1400];
/// The craft is held with its right side down by this many degrees.
pub const TILT_DEG: f64 = 30.0;

pub fn run(setup: &Setup) -> Result<Outcome, String> {
    let began = Instant::now();
    let mut bench = Bench::new(setup)?;
    let mut outcome = Outcome { setup: setup.clone(), checks: bench.checks.clone(), ..Outcome::default() };
    if let Err(reason) = play(&mut bench, &mut outcome) {
        outcome.lockup = Some(reason);
    }
    let machine = &mut bench.machine;
    if outcome.board.is_null() {
        outcome.board = machine.board().describe();
        outcome.mcu = status(machine);
    }
    outcome.board_after = machine.board().describe();
    outcome.findings = machine.board().findings().to_vec();
    let last = status(machine);
    outcome.registers = last["registers"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    outcome.instructions = last["instructions"].as_u64().unwrap_or(0);
    outcome.simulated = machine.now();
    outcome.wall_seconds = began.elapsed().as_secs_f64();
    Ok(outcome)
}

fn play(bench: &mut Bench, outcome: &mut Outcome) -> Result<(), String> {
    outcome.usb_at = bench.run_until(USB_LIMIT, 1_000_000, |m| Port(m).is_open())?;
    if outcome.usb_at.is_some() && !outcome.setup.settings.is_empty() {
        match bench.type_settings(&outcome.setup.settings, USB_LIMIT)? {
            Ok(answers) => outcome.typed = answers,
            Err(reason) => outcome.silence = Some(reason),
        }
    }
    if outcome.usb_at.is_some() {
        outcome.answers_at = first_answer(bench)?;
    }
    bench.run_ms(WARM_MS)?;
    outcome.board = bench.machine.board().describe();
    outcome.mcu = status(&bench.machine);
    outcome.traffic = Traffic::listen(bench, 100)?;
    if outcome.usb_at.is_none() {
        outcome.silence = Some("the USB port never opened".into());
        return Ok(());
    }
    match FirmwareView::ask(&mut bench.machine) {
        Ok(view) => outcome.firmware = Some(view),
        Err(error) => {
            outcome.silence = Some(error.to_string());
            return Ok(());
        }
    }
    stir(bench, outcome)?;
    if let Err(error) = sliders(bench, outcome).and_then(|()| type_commands(bench, outcome)) {
        outcome.silence = Some(error);
    }
    Ok(())
}

/// When the firmware first answers. The port opens much earlier, in the middle of the start-up.
fn first_answer(bench: &mut Bench) -> Result<Option<Ns>, String> {
    let limit = bench.machine.now() + ANSWER_LIMIT;
    while bench.machine.now() < limit {
        let mut client = Client::new(Port(&mut bench.machine));
        client.set_timeout_ms(100);
        match client.get::<ApiVersion>() {
            Ok(_) => return Ok(Some(bench.machine.now())),
            Err(msp::Error::Link(reason)) => return Err(reason),
            Err(_) => {}
        }
    }
    Ok(None)
}

/// Move everything a sensor can see: roll stick, attitude and height.
fn stir(bench: &mut Bench, outcome: &mut Outcome) -> Result<(), String> {
    let board = bench.machine.board();
    let (sin, cos) = TILT_DEG.to_radians().sin_cos();
    // a part that a fault removed cannot be moved, which is no reason to stop
    let _ = board.set("RX1", "roll", &json!((ROLL_US - 1500.0) / 500.0));
    let _ = board.set("U2", "accel_g", &json!([0.0, sin, cos]));
    let _ = board.set("U1", "altitude_m", &json!(120.0));
    bench.run_ms(2000)?;
    outcome.stirred = FirmwareView::ask(&mut bench.machine).ok();
    Ok(())
}

fn sliders(bench: &mut Bench, outcome: &mut Outcome) -> Result<(), String> {
    let mut client = Client::new(Port(&mut bench.machine));
    client.set_motors(&SLIDERS).map_err(|e| format!("motor sliders: {e}"))?;
    bench.run_ms(300)?;
    outcome.driven = FirmwareView::ask(&mut bench.machine).ok();
    outcome.esc_driven = bench.part("ESC1");
    let mut client = Client::new(Port(&mut bench.machine));
    client.set_motors(&[1000; 4]).map_err(|e| format!("motor sliders: {e}"))
}

fn type_commands(bench: &mut Bench, outcome: &mut Outcome) -> Result<(), String> {
    let mut client = Client::new(Port(&mut bench.machine));
    let mut cli = client.cli().map_err(|e| format!("CLI: {e}"))?;
    for command in ["status", "flash_info"] {
        outcome.cli.insert(command, cli.run(command).map_err(|e| format!("{command}: {e}"))?);
    }
    Ok(())
}

impl Outcome {
    /// Live state of a part when the firmware was asked. `Null` if there is no such part.
    pub fn part(&self, reference: &str) -> &Value {
        &self.board["parts"][reference]["state"]
    }
    pub fn powered(&self, reference: &str) -> bool {
        self.board["parts"][reference]["powered"] == true
    }
    /// Volts on a net, `None` when it floats.
    pub fn volts(&self, net: &str) -> Option<f64> {
        self.board["nets"][net]["volts"].as_f64()
    }
    pub fn errors(&self) -> Vec<&Finding> {
        self.findings.iter().filter(|f| f.severity == Severity::Error).collect()
    }
    /// Findings of the simulation that name a part, pin or net.
    pub fn about(&self, reference: &str) -> Vec<&Finding> {
        self.findings.iter().filter(|f| f.refs.iter().any(|r| r == reference)).collect()
    }
    pub fn finding(&self, code: &str) -> Option<&Finding> {
        self.findings.iter().find(|f| f.code == code)
    }
    pub fn state(&self) -> &str {
        self.mcu["state"].as_str().unwrap_or("?")
    }

    /// One readable page, for people and for failing tests.
    pub fn page(&self) -> String {
        use std::fmt::Write;
        let mut out = format!("{} with faults {:?}\n", self.setup.file, self.setup.faults);
        let mut line = |text: std::fmt::Arguments| {
            let _ = writeln!(out, "  {text}");
        };
        let speed = self.simulated as f64 / 1e9 / self.wall_seconds.max(1e-3);
        line(format_args!("{:.1} s simulated in {:.1} s: {speed:.2}x real time", self.simulated as f64 / 1e9, self.wall_seconds));
        line(format_args!(
            "mcu {} boot {} vdd {} resets {}",
            self.state(),
            self.mcu["boot"],
            self.mcu["vdd"],
            self.mcu["resets"]
        ));
        line(format_args!("clock {} hclk {} usb {}", self.mcu["clock"], self.mcu["hclk_hz"], self.mcu["usb"]));
        let [open, answers] = [self.usb_at, self.answers_at].map(|t| t.map(|t| t / 1_000_000));
        line(format_args!(
            "usb open at {open:?} ms, answers at {answers:?} ms, silence {:?}, lockup {:?}",
            self.silence, self.lockup
        ));
        for net in ["+BATT", "VBUS", "+5V", "+3.3V", "/ICM_3V3"] {
            line(format_args!("{net} {:?}", self.volts(net)));
        }
        if let Some(parts) = self.board["parts"].as_object() {
            for (reference, part) in parts.iter().filter(|(_, p)| !p["state"].is_null()) {
                let mut state = part["state"].clone();
                for bulky in ["chars", "attributes", "brightness", "font"] {
                    let _ = state.as_object_mut().and_then(|s| s.remove(bulky));
                }
                line(format_args!("{reference} {} powered {} {state}", part["model"], part["powered"]));
            }
        }
        line(format_args!("typed {:?}", self.typed));
        line(format_args!("traffic {:?}", self.traffic));
        line(format_args!("firmware {:#?}", self.firmware));
        line(format_args!("blockers {:?}", self.firmware.as_ref().map(FirmwareView::blockers)));
        line(format_args!("stirred {:?}", self.stirred));
        line(format_args!("esc driven {}", self.esc_driven));
        line(format_args!("telemetry {:?}", self.driven.as_ref().map(|f| &f.telemetry)));
        for (command, answer) in &self.cli {
            line(format_args!("--- {command}\n{answer}"));
        }
        for (kind, findings) in [("check", &self.checks), ("finding", &self.findings)] {
            for f in findings {
                line(format_args!(
                    "{kind} {:?} {} {:?} x{} at {} ns: {}",
                    f.severity, f.code, f.refs, f.count, f.first_ns, f.message
                ));
            }
        }
        out
    }
}
