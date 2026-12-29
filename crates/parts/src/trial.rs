//! A part alone on a bench: supplies from the middle of the range that its entry gives, everything else pulled up to at most
//! 3.3 V, as a first look at whether an entry and its model work at all.
use board::{BoardSpec, Fabric, I2cResult, PartSpec, PinId, PinSpec, Severity};
use library::{Rule, models};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Trial {
    /// How it is wired, for whoever wonders about an answer.
    pub wiring: &'static str,
    /// Volts at each supply.
    pub supplies: Map<String, Value>,
    /// It counts as supplied, after half a second.
    pub runs: bool,
    /// Those of its I2C addresses at which it answers.
    pub answers_at: Vec<u8>,
    pub silent_at: Vec<u8>,
    /// What the board noticed about it meanwhile.
    pub findings: Vec<String>,
    /// Voltage left at its supply half a second after that was switched off: a part must not feed itself.
    pub keeps_volts: f64,
}

impl Trial {
    /// What an entry or model that works never does. The rest of a trial is worth reading, but may be as it should be: the bench
    /// has no crystal and no feedback.
    pub fn problems(&self) -> Vec<String> {
        let mut found = Vec::new();
        if !self.runs {
            found.push(format!("it does not run with {}", Value::Object(self.supplies.clone())));
        }
        if self.runs && self.answers_at.is_empty() && !self.silent_at.is_empty() {
            let list: Vec<String> = self.silent_at.iter().map(|address| format!("0x{address:02X}")).collect();
            found.push(format!("it does not answer at any of its I2C addresses: {}", list.join(", ")));
        }
        if self.keeps_volts > 0.1 {
            found.push(format!("it keeps its own supply at {:.2} V after that was switched off", self.keeps_volts));
        }
        found
    }
}

const HALF_A_SECOND: u64 = 500_000_000;
const ENOUGH_ADDRESSES: usize = 16;

/// The supply of the bench: a program that drives pins. Nobody has a model for it, so the board leaves it to us.
const BENCH: &str = "BENCH";
/// What every signal is pulled up to.
const PULL: &str = "/PULL-UP";
/// More than the 1 k that `Ctx::joined` still counts as a wire: an address pin must not look tied to SDA.
const PULL_OHMS: f64 = 4.7e3;
const WIRING: &str = "supplies in the middle of their range, every other pin through 4.7 k to 3.3 V or the lowest supply; address pins are \
     high therefore, and nothing is connected to the outputs";

fn resistor(reference: String, a: &str, b: &str, ohms: f64) -> PartSpec {
    let pin = |number: &str, net: &str| PinSpec { number: number.into(), name: number.into(), net: Some(net.into()) };
    let params = std::iter::once(("ohms".to_owned(), ohms.into())).collect();
    PartSpec { reference, model: "Resistor".into(), params, pins: vec![pin("1", a), pin("2", b)], ..PartSpec::default() }
}

/// The middle of the range in the figures: `supply_vddio` for the pin VDDIO, else `supply`, else `vin_min` and `vin_max`.
fn volts_for(role: &str, params: &Map<String, Value>) -> Option<f64> {
    let own = format!("supply_{}", role.to_ascii_lowercase());
    let range = [own.as_str(), "supply"].iter().find_map(|name| params.get(*name)?.as_array());
    let limit = |list: &[&str]| list.iter().find_map(|name| params.get(*name)?.as_f64());
    let range = range
        .and_then(|range| Some((range.first()?.as_f64()?, range.get(1)?.as_f64()?)))
        .or_else(|| limit(&["vin_min", "volts_min"]).zip(limit(&["vin_max", "volts_max"])));
    range.map(|(low, high)| ((low + high) / 2.0 * 100.0).round() / 100.0)
}

/// `None` for models without supplies, which nothing can be said about in this way: passives, plugs. Processors need a program.
pub fn trial(rule: &Rule) -> Result<Option<Trial>, String> {
    let model = models::need(&rule.model)?;
    if model.supplies.is_empty() || model.external || model.processor {
        return Ok(None);
    }
    let known = model.supplies.iter().any(|(role, _)| volts_for(role, &rule.params).is_some());
    let rails: &[f64] = if known { &[3.3] } else { &[3.3, 1.8, 5.0] };
    let mut last = Trial::default();
    for rail in rails {
        last = run(model, rule, *rail)?;
        if last.runs {
            break;
        }
    }
    Ok(Some(last))
}

fn run(model: &models::Model, rule: &Rule, usual: f64) -> Result<Trial, String> {
    let params = &rule.params;
    let is_supply = |role: &str| model.supplies.iter().any(|(plus, _)| *plus == role);
    let is_ground = |role: &str| model.supplies.iter().any(|(_, minus)| *minus == role) || role.contains("GND");
    // those of the first package: a model can have pins that this chip does not
    let package = rule.package.first().map(|package| package.pads.values().map(String::as_str).collect::<BTreeSet<_>>());
    let roles: Vec<&str> = package.map_or_else(|| model.roles.to_vec(), |roles| roles.into_iter().collect());
    let is_there = |(plus, _): &&(&str, &str)| roles.contains(plus);
    let first = model.supplies.iter().find(is_there).map_or("", |(plus, _)| *plus);
    let volts = |role: &str| volts_for(role, params).unwrap_or(usual);
    let lowest = model.supplies.iter().filter(|(plus, _)| roles.contains(plus)).map(|(plus, _)| volts(plus)).fold(3.3, f64::min);
    let (mut parts, mut pins, mut sources) = (Vec::new(), Vec::new(), vec![(PULL.to_owned(), lowest)]);
    for (at, role) in roles.iter().enumerate() {
        if ["NC", "DNC", "RESV"].contains(role) {
            pins.push(PinSpec { number: (at + 1).to_string(), name: (*role).to_owned(), net: None });
            continue;
        }
        let net = if is_ground(role) { "GND".to_owned() } else { format!("/{role}") };
        if is_supply(role) {
            sources.push((net.clone(), volts(role)));
            parts.push(resistor(format!("RL{at}"), &net, "GND", 10e3));
        } else if !is_ground(role) {
            parts.push(resistor(format!("R{at}"), &net, PULL, PULL_OHMS));
        }
        pins.push(PinSpec { number: (at + 1).to_string(), name: (*role).to_owned(), net: Some(net) });
    }
    let supplies = sources[1..].iter().map(|(net, volts)| (net.trim_start_matches('/').to_owned(), (*volts).into())).collect();
    let bus = [["/SCL", "/SCK"], ["/SDA", "/SDI"]]
        .map(|names| pins.iter().find_map(|pin| pin.net.clone().filter(|net| names.contains(&net.as_str()))));
    let part = PartSpec { reference: "U1".into(), model: model.name.into(), params: params.clone(), pins, ..PartSpec::default() };
    parts.push(part);
    let mut wires: Vec<String> = sources.iter().map(|(net, _)| net.clone()).chain(bus.iter().flatten().cloned()).collect();
    wires.push("GND".to_owned());
    wires.sort();
    wires.dedup();
    let pin = |net: &String| PinSpec { number: net.clone(), name: net.clone(), net: Some(net.clone()) };
    parts.push(PartSpec {
        reference: BENCH.into(),
        model: BENCH.into(),
        pins: wires.iter().map(pin).collect(),
        ..PartSpec::default()
    });
    let mut nets: Vec<String> = parts.iter().flat_map(|part| &part.pins).filter_map(|pin| pin.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let mut spec = BoardSpec { name: "trial".into(), processors: vec![BENCH.into()], nets, parts, faults: Vec::new() };
    board::needs::fit(&mut spec);
    let mut fabric = Fabric::new(&spec, crate::model).map_err(|error| error.to_string())?;
    let at = |fabric: &Fabric, net: &str| -> Option<PinId> { fabric.pin_of(*fabric.processors().first()?, net) };
    let drive = |fabric: &mut Fabric, net: &str, volts: f64| {
        if let Some(pin) = at(fabric, net) {
            fabric.drive(pin, volts, 0.05);
        }
    };
    drive(&mut fabric, "GND", 0.0);
    sources.iter().for_each(|(net, volts)| drive(&mut fabric, net, *volts));
    fabric.advance_to(HALF_A_SECOND);

    let mut trial =
        Trial { wiring: WIRING, supplies, runs: fabric.describe()["parts"]["U1"]["powered"] == true, ..Trial::default() };
    if let [Some(clock), Some(data)] = bus.map(|net| net.and_then(|net| at(&fabric, &net))) {
        let addresses = params.get("i2c_addresses").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64);
        for address in addresses.take(ENOUGH_ADDRESSES).map(|address| address as u8) {
            let answer = fabric.i2c_start(Some(clock), Some(data), address, false);
            fabric.i2c_stop(Some(clock));
            fabric.advance_to(fabric.now() + 1_000_000);
            if answer == I2cResult::Ack { trial.answers_at.push(address) } else { trial.silent_at.push(address) }
        }
    }
    // nobody at an address is a finding of the bench, not of the part
    let about = fabric.findings().iter().filter(|finding| finding.severity > Severity::Info && finding.is_about("U1"));
    trial.findings = about.map(|finding| finding.message.clone()).collect();
    // Left alone, the common end of the pull-ups would join every output to every input, and gates would become an oscillator
    drive(&mut fabric, PULL, 0.0);
    for (net, _) in &sources[1..] {
        if let Some(pin) = at(&fabric, net) {
            fabric.release(pin);
        }
    }
    fabric.advance_to(fabric.now() + HALF_A_SECOND);
    trial.keeps_volts = fabric.describe()["nets"][format!("/{first}")]["volts"].as_f64().unwrap_or(0.0);
    Ok(trial)
}
