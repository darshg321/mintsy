//! Trouble behind a part that the library does not have follows from that gap, and only that trouble.
use board::{BoardSpec, Ctx, Fabric, Finding, Gives, Kind, Part, PartSpec, PinSpec, Severity};

struct Supply(f64);
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        let out = ctx.pin("OUT").expect("OUT");
        ctx.drive(out, self.0, 0.05);
    }
}
/// Needs 3.3 V, and complains about its pin IN when that floats.
struct Chip;
impl Part for Chip {
    fn start(&mut self, ctx: &mut Ctx) {
        let (vcc, gnd) = (ctx.pin("VCC").expect("VCC"), ctx.pin("GND").expect("GND"));
        ctx.require_power(vcc, gnd, 2.7, 3.6);
        if let Some(pin) = ctx.pin("IN") {
            let label = ctx.pin_label(pin);
            ctx.report(Severity::Warning, Kind::Level, &[&label], || format!("{label} floats"));
        }
    }
}
fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    match spec.model.as_str() {
        "Supply" => Some(Box::new(Supply(spec.param_f64("volts", 5.0)))),
        "Chip" => Some(Box::new(Chip)),
        _ => None,
    }
}
fn part(reference: &str, model: &str, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    let pins = pins.iter().map(pin).collect();
    PartSpec { reference: reference.into(), model: model.into(), pins, ..PartSpec::default() }
}
fn unknown(reference: &str, pins: &[(&str, &str)], gives: &[(&str, Gives)]) -> PartSpec {
    let gives = gives.iter().map(|(pad, gives)| ((*pad).to_owned(), *gives)).collect();
    PartSpec { gives, ..part(reference, "Unmodelled", pins) }
}
/// What each finding about the chip U1 is blamed on.
fn blamed(others: Vec<PartSpec>) -> Vec<(Kind, Option<String>)> {
    let mut parts = vec![
        PartSpec { external: true, ..part("USB", "Supply", &[("OUT", "+5V"), ("GND", "GND")]) },
        part("U1", "Chip", &[("VCC", "+3V3"), ("GND", "GND"), ("IN", "/EN")]),
    ];
    parts.extend(others);
    let mut nets: Vec<String> = parts.iter().flat_map(|part| &part.pins).filter_map(|pin| pin.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let spec = BoardSpec { name: "test".into(), nets, parts, ..BoardSpec::default() };
    let mut fabric = Fabric::new(&spec, models).expect("board builds");
    for step in 1..=20 {
        // as whoever runs a board does
        fabric.advance_to(step * 100_000_000);
        fabric.inspect();
    }
    let findings = fabric.findings();
    let is_effect = |finding: &&Finding| finding.kind != Kind::Library;
    findings.iter().filter(is_effect).map(|f| (f.kind, f.cause.map(|cause| findings[cause].parts.join(" ")))).collect()
}

#[test]
fn a_supply_behind_an_unknown_regulator_is_not_the_fault_of_the_board() {
    let regulator = unknown("U2", &[("IN", "+5V"), ("GND", "GND"), ("OUT", "+3V3")], &[("OUT", Gives::Power)]);
    // a clamp whose symbol says nothing hangs on the same nets, and comes first in the list
    let clamp = unknown("D1", &[("1", "+5V"), ("2", "+3V3")], &[("1", Gives::Perhaps), ("2", Gives::Perhaps)]);
    let found = blamed(vec![clamp, regulator]);
    assert!(found.contains(&(Kind::Power, Some("U2".into()))), "{found:?}");
}

#[test]
fn a_dead_supply_stays_a_fault_when_unknown_parts_only_use_it() {
    // a sensor takes 3.3 V and drives a signal; it cannot make the supply
    let sensor = unknown("U3", &[("VDD", "+3V3"), ("INT", "+5V")], &[("INT", Gives::Signal)]);
    // a regulator that has no input voltage itself
    let regulator = unknown("U2", &[("IN", "/VIN"), ("OUT", "+3V3")], &[("OUT", Gives::Power)]);
    let found = blamed(vec![sensor, regulator]);
    assert!(found.contains(&(Kind::Power, None)), "{found:?}");
}

/// What an unknown regulator would hold at 3.3 V, leaks pull up to 5 V here.
#[test]
fn too_much_voltage_on_the_output_of_an_unknown_regulator_is_not_known_to_be_true() {
    let leak = || part("R1", "Resistor", &[("1", "+5V"), ("2", "+3V3")]);
    let regulator = unknown("U2", &[("IN", "+5V"), ("GND", "GND"), ("OUT", "+3V3")], &[("OUT", Gives::Power)]);
    let limits =
        |parts| blamed(parts).into_iter().filter(|(kind, _)| *kind == Kind::Limits).map(|(_, cause)| cause).collect::<Vec<_>>();
    assert_eq!(limits(vec![leak(), regulator]), [Some("U2".into())]);
    // a processor that nobody knows takes far more than what leaks in there; without it the leak is what the board does
    let taker = || PartSpec {
        takes: vec!["VDD".into()],
        ..unknown("U4", &[("VDD", "+3V3"), ("GND", "GND"), ("IO", "/IO")], &[("IO", Gives::Signal)])
    };
    let through = |ohms: f64| {
        let resistor = part("R1", "Resistor", &[("1", "+5V"), ("2", "+3V3")]);
        PartSpec { params: [("ohms".to_owned(), ohms.into())].into_iter().collect(), ..resistor }
    };
    assert_eq!(limits(vec![through(4700.0), taker()]), [Some("U4".into())]);
    assert_ne!(limits(vec![through(4700.0)]), [Some("U4".into())]);
    // what is really tied to 5 V stays there
    assert_ne!(limits(vec![through(0.01), taker()]), [Some("U4".into())]);
    // one that gets nothing itself is not to blame, so this is a mistake of the board
    let dead = unknown("U2", &[("IN", "/VIN"), ("GND", "GND"), ("OUT", "+3V3")], &[("OUT", Gives::Power)]);
    let found = limits(vec![leak(), dead]);
    assert!(found.len() == 1 && found[0].as_deref() != Some("U2"), "{found:?}");
}

#[test]
fn a_pin_that_an_unknown_part_holds_does_not_float_for_sure() {
    let found = blamed(vec![unknown("U4", &[("OUT", "/EN")], &[("OUT", Gives::Signal)])]);
    assert!(found.contains(&(Kind::Level, Some("U4".into()))), "{found:?}");
    // one that only listens there holds nothing. The chip has its supply here, which would explain the finding otherwise
    let mut supply = part("U2", "Supply", &[("OUT", "+3V3")]);
    supply.params.insert("volts".into(), 3.3.into());
    let found = blamed(vec![supply, unknown("U4", &[("IN", "/EN")], &[])]);
    assert!(found.contains(&(Kind::Level, None)), "{found:?}");
}
