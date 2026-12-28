//! Multimeter, thermometer and power meter.
use super::look::volts;
use super::{Answer, Wait};
use crate::args::Args;
use crate::session::seconds;
use crate::world::World;
use board::{Ns, PartReading, PinReading};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

type Result<T = Answer> = std::result::Result<T, String>;

/// Three digits that count, and at least a microampere or microwatt.
pub fn rounded(value: f64) -> f64 {
    if value.abs() < 1e-6 {
        return 0.0;
    }
    let digit = 10_f64.powf(value.abs().log10().floor() - 2.0).max(1e-6);
    let rounded = (value / digit).round() * digit;
    // without the noise of binary fractions
    format!("{rounded:.6}").parse().unwrap_or(rounded)
}

fn pin(reading: &PinReading) -> Value {
    let mut entry =
        json!({ "pin": reading.number, "net": reading.net, "volts": volts(reading.volts), "amps": rounded(reading.amps) });
    if reading.name != reading.number {
        entry["name"] = json!(reading.name);
    }
    entry
}

/// Chips that run, and whose own supply current no figure of the library gives: they seem to take nothing.
fn without_figures(world: &World, takes_nothing: impl Fn(&str) -> bool) -> Vec<String> {
    let chips = world.loaded.coverage.iter().filter(|part| part.kind == kicad::Kind::Chip);
    let known = |reference: &str| world.loaded.spec.parts.iter().find(|part| part.reference == reference).is_some_and(has_figure);
    let unknown = chips.filter(|part| !known(&part.reference) && takes_nothing(&part.reference));
    unknown.map(|part| part.reference.clone()).collect()
}
/// Whether its entry says what it takes from its supply: "`supply_ua`", "`active_ma`", "`supply_amps`".
fn has_figure(part: &board::PartSpec) -> bool {
    part.params.keys().any(|key| key.ends_with("_ua") || key.ends_with("_ma") || key == "supply_amps")
}

/// The estimate of a temperature is for chips that a board cools, not for batteries and motors.
fn is_plug(world: &World, part: &str) -> bool {
    world.loaded.spec.parts.iter().any(|own| own.external && own.reference == part)
}

/// What a person can put the probes on.
pub fn measure(world: &mut World, args: &Args) -> Result {
    let at = args.must("at");
    let now = json!(seconds(world.now()));
    let part = world.loaded.spec.parts.iter().find(|part| part.reference.eq_ignore_ascii_case(at));
    if let Some(part) = part.map(|part| part.reference.clone()) {
        if args.text("against").is_some() {
            return Err(format!("{part} is a part: `against` needs one of its pins, like {part}.1"));
        }
        let reading = world.board().measure(&part).ok_or_else(|| format!("{part} cannot be measured"))?;
        let pins: Vec<Value> = reading.pins.iter().filter(|pin| pin.net.is_some()).map(pin).collect();
        let mut result = json!({
            "part": part, "watts": rounded(reading.watts), "celsius": reading.celsius.round(), "pins": pins, "time": now,
        });
        if is_plug(world, &part) {
            result["celsius"] = Value::Null;
        }
        result["celsius_range"] = json!(reading.celsius_range.map(f64::round));
        if is_plug(world, &part) {
            result["celsius_range"] = Value::Null;
        }
        let is_unknown = |own: &str| own == part && reading.powered;
        if !without_figures(world, is_unknown).is_empty() {
            result["note"] = json!("the library has no figure for what this chip itself takes from its supply");
        }
        return Ok(Answer::Now(result));
    }
    let net = world.net(at)?;
    let against = args.text("against").map(|net| world.net(net)).transpose()?;
    let here = world.volts(&net);
    let mut result = json!({ "at": net, "volts": volts(here), "time": now });
    if let Some(against) = against {
        let there = world.volts(&against);
        result["volts"] = volts(here.zip(there).map(|(here, there)| here - there));
        result["against"] = json!(against);
    }
    // at a pin the current into the part shows as well
    if let Some((part, wanted)) = at.rsplit_once('.')
        && let Some(reading) = world.board().measure(part)
        && let Some(pin) = reading.pins.iter().find(|pin| pin.number == wanted || pin.name == wanted)
    {
        result["amps"] = json!(rounded(pin.amps));
    }
    if result["volts"].is_null() {
        result["note"] = json!("floating: nothing drives it");
    }
    Ok(Answer::Now(result))
}

/// Sums of what a part showed at several moments.
#[derive(Default)]
struct Sum {
    count: f64,
    powered: bool,
    watts: f64,
    celsius: f64,
    /// Out of a source, at its highest voltage.
    amps: f64,
    volts: f64,
}

impl Sum {
    fn add(&mut self, reading: &PartReading) {
        let highest = reading.pins.iter().max_by(|a, b| a.volts.unwrap_or(0.0).total_cmp(&b.volts.unwrap_or(0.0)));
        self.count += 1.0;
        self.powered |= reading.powered;
        self.watts += reading.watts;
        self.celsius += reading.celsius;
        self.volts += highest.and_then(|pin| pin.volts).unwrap_or(0.0);
        self.amps -= highest.map_or(0.0, |pin| pin.amps);
    }
}

/// Parts in the short form.
const MOST: usize = 10;
/// Less than this is not worth a line there.
const LITTLE_WATTS: f64 = 1e-3;
const USUAL: Ns = 100_000_000;

/// Where the power comes from and goes to, averaged over a moment as a meter does.
pub fn consumption(world: &mut World, args: &Args) -> Result {
    let time = args.nanoseconds("seconds")?.unwrap_or(USUAL);
    let full = args.flag("full");
    let sums: Rc<RefCell<BTreeMap<String, Sum>>> = Rc::default();
    let own = sums.clone();
    let look = move |world: &mut World| {
        let parts = world.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect::<Vec<_>>();
        let meter = world.board().meter();
        for part in parts {
            if let Some(reading) = meter.read(&part) {
                own.borrow_mut().entry(part).or_default().add(&reading);
            }
        }
        false
    };
    let first = look.clone();
    first(world);
    let then = move |world: &mut World| Ok(Answer::Now(account(world, &sums.borrow(), time, full)));
    if time == 0 {
        return then(world);
    }
    Ok(Answer::Later(Wait { until: world.now() + time, early: Some(Box::new(look)), then: Box::new(then) }))
}

fn account(world: &mut World, sums: &BTreeMap<String, Sum>, time: Ns, full: bool) -> Value {
    let value = |part: &str| world.loaded.spec.parts.iter().find(|own| own.reference == part).map(|own| own.value.clone());
    let mut sources = Vec::new();
    let mut charged = Vec::new();
    let mut sinks = Vec::new();
    for (part, sum) in sums {
        let watts = sum.watts / sum.count;
        if world.supplies().contains(part) {
            // what a battery is charged with stays in it, but not as heat
            let (volts, amps) = (rounded(sum.volts / sum.count), rounded(sum.amps.abs() / sum.count));
            let line = json!({ "part": part, "is": value(part), "volts": volts, "amps": amps, "watts": rounded(watts.abs()) });
            if watts < 0.0 {
                sources.push((part, line));
            } else if watts > LITTLE_WATTS {
                charged.push(line);
            }
        } else {
            let celsius = (!is_plug(world, part)).then(|| (sum.celsius / sum.count).round());
            let mut line = json!({ "part": part, "is": value(part), "watts": rounded(watts), "celsius": celsius });
            if full {
                // into the pin with the highest voltage
                line["amps"] = json!(rounded(sum.amps.abs() / sum.count));
            }
            sinks.push((watts, line));
        }
    }
    sinks.sort_by(|a, b| b.0.total_cmp(&a.0));
    let total: f64 = sinks.iter().map(|(watts, _)| watts).sum();
    let shown = sinks.iter().take_while(|(watts, _)| full || *watts >= LITTLE_WATTS).take(if full { usize::MAX } else { MOST });
    let mut batteries = Map::new();
    for (part, _) in &sources {
        let state = world.state_of(part);
        let [capacity, level, amps] = ["capacity_mah", "level", "amps"].map(|key| state[key].as_f64());
        if let (Some(capacity), Some(level), Some(amps)) = (capacity, level, amps.filter(|amps| *amps > 1e-6)) {
            batteries.insert((*part).clone(), json!(rounded(capacity * level / 100.0 / 1000.0 / amps)));
        }
    }
    let mut result = json!({
        "supplies": sources.iter().map(|(_, line)| line).collect::<Vec<_>>(), "parts": shown.map(|(_, line)| line).collect::<Vec<_>>(),
        "watts_in_all_parts": rounded(total), "averaged_over_seconds": seconds(time), "time": seconds(world.now()),
    });
    let unknown = without_figures(world, |part| sums.get(part).is_some_and(|sum| sum.powered));
    if !unknown.is_empty() {
        let names = unknown.join(", ");
        result["not_counted"] =
            json!(format!("the library has no figure for what these chips take, so the board needs more: {names}"));
    }
    if !charged.is_empty() {
        result["being_charged"] = charged.into();
    }
    if !batteries.is_empty() {
        let key = if unknown.is_empty() { "hours_of_battery_at_this_rate" } else { "hours_of_battery_at_most" };
        result[key] = batteries.into();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_are_as_exact_as_a_meter() {
        for (value, shown) in
            [(0.123_456, 0.123), (12.345, 12.3), (4.999_9, 5.0), (0.000_012_34, 0.000_012), (-0.5678, -0.568), (3e-8, 0.0)]
        {
            assert!((rounded(value) - shown).abs() < 1e-12, "{value}: {}", rounded(value));
        }
    }
}
