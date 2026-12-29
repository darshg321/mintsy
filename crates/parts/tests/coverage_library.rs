//! Every entry of the parts library against its own figures: each regulator regulates, each switch switches and each
//! threshold is where the datasheet puts it. This is what the status `tested` stands for, together with the tests of
//! the models themselves. Logic chips are compared with their function tables gate by gate.
#![allow(clippy::unwrap_used)]
mod common;
use board::{BoardSpec, Fabric, PartSpec, PinSpec};
use common::{codes, part, volts};
use library::{Entry, Library, Rule};
use serde_json::{Map, Value, json};

/// Rules of real parts that use one of these models, with their entry.
fn rules(models: &[&str]) -> Vec<(&'static Entry, &'static Rule)> {
    linked::register();
    let library = Library::built_in().unwrap();
    let all = library.rules();
    let found: Vec<_> = all.filter(|(entry, rule)| !entry.generic && models.contains(&rule.model.as_str())).collect();
    assert!(!found.is_empty(), "{models:?}");
    found
}

/// The part under test, `U1`, with pins `ROLE=NET`, among other parts written as text.
fn bench(rule: &Rule, extra: &[(&str, f64)], pins: &[(&str, &str)], others: &[&str]) -> Fabric {
    let mut params: Map<String, Value> = rule.params.clone();
    params.extend(extra.iter().map(|(key, value)| ((*key).to_string(), json!(value))));
    let pin = |(at, (role, net)): (usize, &(&str, &str))| PinSpec {
        number: (at + 1).to_string(),
        name: (*role).into(),
        net: Some((*net).into()),
    };
    let pins = pins.iter().enumerate().map(pin).collect();
    let mut parts = vec![PartSpec { reference: "U1".into(), model: rule.model.clone(), params, pins, ..PartSpec::default() }];
    parts.extend(others.iter().map(|line| part(line)));
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let mut spec = BoardSpec { name: "test".into(), processors: vec!["U4".into()], nets, parts, faults: Vec::new() };
    board::needs::fit(&mut spec);
    Fabric::new(&spec, linked::model).unwrap()
}

fn number(rule: &Rule, key: &str) -> f64 {
    rule.params.get(key).and_then(Value::as_f64).unwrap_or_else(|| panic!("{key} missing in {:?}", rule.when))
}
#[track_caller]
fn near(entry: &Entry, what: &str, got: Option<f64>, wanted: f64, tolerance: f64) {
    assert!(got.is_some_and(|v| (v - wanted).abs() <= tolerance), "{}: {what} is {got:?}, expected {wanted}", entry.file);
}

#[test]
fn linear_regulators() {
    for (entry, rule) in rules(&["Ldo"]) {
        let wanted = rule.params.get("volts").and_then(Value::as_f64).unwrap_or(3.3);
        let (max, dropout) = (number(rule, "vin_max"), number(rule, "dropout"));
        let output = |vin: f64, load: &str| {
            let source = format!("B1 Battery POS=/IN NEG=GND volts:{vin} ohms:0.001");
            let pins = [("IN", "/IN"), ("EN", "/IN"), ("OUT", "/OUT"), ("GND", "GND")];
            bench(rule, &[("volts", wanted)], &pins, &[&source, "U4 MCU VSS=GND", load])
        };
        let light = "R1 Resistor 1=/OUT 2=GND ohms:1000";
        near(entry, "output", volts(&output(max, light), "/OUT"), wanted, 0.01);
        // at the current of the figure; where the document names none it counts at any current
        let amps = rule.params.get("dropout_amps").and_then(Value::as_f64).unwrap_or_else(|| {
            let points = rule.params.get("dropout_points").and_then(Value::as_array);
            points.and_then(|points| points.last()?.get(0)?.as_f64()).unwrap_or(1e-3)
        });
        // fed with no more than it is to give: less by the dropout, or nothing where it does not even work
        let works = wanted >= number(rule, "vin_min");
        let load = if works { format!("R1 Resistor 1=/OUT 2=GND ohms:{}", (wanted - dropout) / amps) } else { light.to_owned() };
        let left = if works { wanted - dropout } else { 0.0 };
        near(entry, "output in dropout", volts(&output(wanted, &load), "/OUT"), left, 0.02);
        assert!(codes(&output(max, light)).is_empty(), "{}", entry.file);
        // a dead short: the current limit holds
        let short = output(max, "R1 Resistor 1=/OUT 2=GND ohms:0.01");
        assert!(codes(&short).contains(&"power"), "{}: {:?}", entry.file, short.findings());
        assert!(volts(&short, "/OUT").is_some_and(|v| v < 0.05), "{}", entry.file);
    }
}

#[test]
fn buck_converters() {
    for (entry, rule) in rules(&["Buck", "BuckSw"]) {
        let (vref, min, max) = (number(rule, "vref"), number(rule, "vin_min"), number(rule, "vin_max"));
        // twice the reference, through two equal resistors
        let output = |vin: f64| {
            let source = format!("B1 Battery POS=/IN NEG=GND volts:{vin} ohms:0.001");
            let (switch, coil) = if rule.model == "Buck" { ("VOUT", "/OUT") } else { ("SW", "/SW") };
            let pins = [("VIN", "/IN"), (switch, coil), ("FB", "/FB"), ("GND", "GND")];
            let others = [
                source.as_str(),
                "U4 MCU VSS=GND",
                "L1 Ferrite 1=/SW 2=/OUT ohms:0.05",
                "R1 Resistor 1=/OUT 2=/FB ohms:10000",
                "R2 Resistor 1=/FB 2=GND ohms:10000",
            ];
            volts(&bench(rule, &[], &pins, &others), "/OUT")
        };
        let wanted = 2.0 * vref;
        if wanted < max * 0.7 {
            near(entry, "output", output(max * 0.9), wanted, wanted * 0.01);
        }
        near(entry, "output below lockout", output(min * 0.8).or(Some(0.0)), 0.0, 0.01);
    }
}

/// What a data sheet allows is no finding, whatever other chips stand: the highest input, on the enable pin too where that
/// takes it, and the output voltage at FB of a version with a fixed output. A volt more than it survives is one.
#[test]
fn converters_are_judged_by_their_own_limits() {
    for (entry, rule) in rules(&["Buck", "BuckSw"]) {
        let (vref, max, most) = (number(rule, "vref"), number(rule, "vin_max"), number(rule, "vin_abs"));
        let fixed = vref > 2.0;
        let limits = |vin: f64| {
            let source = format!("B1 Battery POS=/IN NEG=GND volts:{vin} ohms:0.001");
            let low = rule.params.get("en_low").and_then(Value::as_bool) == Some(true);
            let enable = if low { "GND" } else { ["/3V3", "/IN"][usize::from(number(rule, "en_abs") >= most)] };
            let (switch, coil) = if rule.model == "Buck" { ("VOUT", "/OUT") } else { ("SW", "/SW") };
            let feedback = if fixed { "/OUT" } else { "/FB" };
            let pins = [("VIN", "/IN"), (switch, coil), ("FB", feedback), ("EN", enable), ("GND", "GND")];
            let top = format!("R1 Resistor 1=/OUT 2=/FB ohms:{}", 10_000.0 * (3.3 / vref - 1.0).max(0.1));
            let others = [
                source.as_str(),
                "B2 Battery POS=/3V3 NEG=GND volts:3.3",
                "U4 MCU VSS=GND",
                "L1 Ferrite 1=/SW 2=/OUT ohms:0.05",
                &top,
                "R2 Resistor 1=/FB 2=GND ohms:10000",
            ];
            let fabric = bench(rule, &[], &pins, &others);
            let wanted = if fixed { vref } else { 3.3 };
            if vin == max && max > 1.3 * wanted {
                near(entry, "output", volts(&fabric, "/OUT"), wanted, wanted * 0.01);
            }
            fabric.findings().iter().filter(|f| f.kind.name() == "limits").map(|f| f.message.clone()).collect::<Vec<_>>()
        };
        assert_eq!(limits(max), [""; 0], "{} at {max} V", entry.file);
        assert!(!limits(most + 1.0).is_empty(), "{} at {most} V and one more", entry.file);
    }
}

/// An enable pin that is left open switches on what its data sheet says so of, and is reported on the others.
#[test]
fn an_open_enable_pin_does_what_the_datasheet_says() {
    for (entry, rule) in rules(&["Buck", "BuckSw", "Ldo"]) {
        let Some(on) = rule.params.get("en_float").and_then(Value::as_bool) else { continue };
        let vin = number(rule, "vin_max") * 0.9;
        let source = format!("B1 Battery POS=/IN NEG=GND volts:{vin} ohms:0.001");
        let output = ["VOUT", "SW", "OUT"][["Buck", "BuckSw", "Ldo"].iter().position(|m| *m == rule.model).unwrap()];
        let input = if rule.model == "Ldo" { "IN" } else { "VIN" };
        let pins = [(input, "/IN"), (output, "/OUT"), ("FB", "/OUT"), ("EN", "/EN"), ("GND", "GND")];
        let volts_param = [("volts", rule.params.get("volts").and_then(Value::as_f64).unwrap_or(3.3))];
        let extra: &[(&str, f64)] = if rule.model == "Ldo" { &volts_param } else { &[] };
        let fabric = bench(rule, extra, &pins, &[&source, "U4 MCU VSS=GND", "R1 Resistor 1=/OUT 2=GND ohms:10000"]);
        assert_eq!(volts(&fabric, "/OUT").is_some_and(|v| v > 0.3), on, "{}: {:?}", entry.file, volts(&fabric, "/OUT"));
        let told = fabric.findings().iter().any(|f| f.message.contains("enable pin is not connected"));
        assert_eq!(told, !on, "{}: {:#?}", entry.file, fabric.findings());
    }
}

/// The versions of one part with different figures, by part number. SPX, XC6206 page 5, LP5912 7.5, NCP718 page 7, MAX809 page 10.
#[test]
fn versions_have_the_figures_of_their_own() {
    let library = Library::built_in().unwrap();
    let figure = |part: &str, key: &str| {
        let ways = library.rules().filter(|(entry, _)| !entry.generic);
        let mut captured = ways.filter_map(|(_, rule)| {
            let ids = rule.when.iter().flat_map(|condition| &condition.id);
            ids.filter_map(|id| library::pattern::matches(id, part)).next().map(|captures| library.params(rule, &captures))
        });
        captured.next().unwrap_or_else(|| panic!("{part}"))[key].as_f64()
    };
    for (part, key, wanted) in [
        ("XC6206P332MR-G", "amps_max", 0.2),
        ("XC6206P182MR-G", "amps_max", 0.08),
        ("LP5912-3.3DRVR", "dropout", 0.095),
        ("LP5912-1.8DRVR", "dropout", 0.17),
        ("NCP718ASN330T1G", "volts", 3.3),
        ("NCP718BSN180T1G", "volts", 1.8),
        ("TPS562201DDCR", "amps_max", 3.2),
        ("TPS2065CDBVR-2", "amps_max", 1.53),
        ("MAX809STRG", "volts", 2.93),
        ("MAX809SN232T1G", "volts", 2.32),
        ("MAX809SN293D1T1G", "delay_ms", 2.15),
        ("TPS3840PL42DBVR", "hysteresis", 0.2),
        ("TPS3840PL30DBVR", "hysteresis", 0.1),
    ] {
        assert_eq!(figure(part, key), Some(wanted), "{key} of {part}");
    }
}

/// Each boost converter makes twice its reference, or its fixed voltage, from just above its lockout.
#[test]
fn boost_converters() {
    for (entry, rule) in rules(&["Boost"]) {
        let (min, max, out_max) = (number(rule, "vin_min"), number(rule, "vin_max"), number(rule, "out_max"));
        let vref = rule.params.get("vref").and_then(Value::as_f64);
        let fixed = rule.params.get("volts").and_then(Value::as_f64);
        let wanted = fixed.unwrap_or((out_max * 0.8).max(min * 1.2).min(out_max * 0.95));
        let output = |vin: f64| {
            let source = format!("B1 Battery POS=/IN NEG=GND volts:{vin} ohms:0.001");
            let upper = format!("R1 Resistor 1=/OUT 2=/FB ohms:{}", 10_000.0 * (wanted / vref.unwrap_or(1.0) - 1.0));
            let mut pins = vec![("SW", "/SW"), ("GND", "GND")];
            pins.extend(rule.package.iter().any(|p| p.pads.values().any(|role| role == "VIN")).then_some(("VIN", "/IN")));
            pins.extend(rule.package.iter().any(|p| p.pads.values().any(|role| role == "EN")).then_some(("EN", "/IN")));
            pins.extend(vref.map(|_| ("FB", "/FB")));
            let own = rule.package.iter().any(|p| p.pads.values().any(|role| role == "VOUT"));
            pins.extend(own.then_some(("VOUT", "/OUT")));
            let diode = if own { "R9 Resistor 1=/OUT 2=GND ohms:10000" } else { "D1 Diode A=/SW K=/OUT vf:0.35 amps_max:5" };
            let others = [
                &source,
                "U4 MCU VSS=GND",
                "L1 Ferrite 1=/IN 2=/SW ohms:0.02",
                diode,
                &upper,
                "R2 Resistor 1=/FB 2=GND ohms:10000",
            ];
            volts(&bench(rule, &[], &pins, &others), "/OUT")
        };
        let vin = (wanted * 0.6).clamp(min * 1.05, max);
        near(entry, "output", output(vin), wanted, wanted * 0.01);
        // below the lockout a diode still lets the input through, a switch does not
        assert!(output(min * 0.8).unwrap_or(0.0) <= min * 0.8, "{}", entry.file);
    }
}

/// Each charger with 500 mA set charges a half full cell with that, and stops at its own voltage.
#[test]
fn power_path_chargers() {
    for (entry, rule) in rules(&["PowerPathCharger"]) {
        let charge = format!("R1 Resistor 1=/ISET 2=GND ohms:{}", number(rule, "charge_factor") / 0.5);
        let limit = format!("R2 Resistor 1=/ILIM 2=GND ohms:{}", number(rule, "limit_factor") / 1.0);
        let make = |cell: &str| {
            let pins = [
                ("IN", "/IN"),
                ("OUT", "/OUT"),
                ("BAT", "/BAT"),
                ("GND", "GND"),
                ("TS", "/TS"),
                ("CE", "GND"),
                ("EN1", "GND"),
                ("EN2", "/IN"),
                ("ISET", "/ISET"),
                ("ILIM", "/ILIM"),
                ("SYSOFF", "GND"),
                ("TD", "GND"),
            ];
            let others = [
                "B1 Battery POS=/IN NEG=GND volts:6 ohms:0.01",
                "U4 MCU VSS=GND",
                &charge,
                &limit,
                cell,
                "R3 Resistor 1=/TS 2=GND ohms:10000",
                "R4 Resistor 1=/OUT 2=GND ohms:100",
            ];
            let mut fabric = bench(rule, &[], &pins, &others);
            fabric.advance_to(5_000_000);
            fabric
        };
        let fabric = make("BT1 Battery POS=/BAT NEG=GND volts:3.7 ohms:0.05");
        let state = common::state(&fabric, "U1");
        near(entry, "charge current", state["charge_amps"].as_f64(), 0.5, 0.005);
        let out = match rule.params.get("out_above_cell").and_then(Value::as_f64) {
            Some(above) if above > 0.0 => 3.7 + 0.5 * 0.05 + above,
            _ => number(rule, "out_volts"),
        };
        near(entry, "output", volts(&fabric, "/OUT"), out, 0.01);
        let wanted = number(rule, "volts");
        let near_full = make(&format!("BT1 Battery POS=/BAT NEG=GND volts:{} ohms:0.1", wanted - 0.02));
        near(entry, "constant voltage", volts(&near_full, "/BAT"), wanted, 0.003);
        assert!(codes(&fabric).is_empty(), "{}: {:#?}", entry.file, fabric.findings());
    }
}

#[test]
fn load_switches() {
    for (entry, rule) in rules(&["LoadSwitch"]) {
        let low = rule.params.get("active_low") == Some(&json!(true));
        let supply = number(rule, "volts_max").min(5.0);
        let source = format!("B1 Battery POS=/IN NEG=GND volts:{supply} ohms:0.001");
        for enable in [false, true] {
            let pins = [("IN", "/IN"), ("OUT", "/OUT"), ("EN", if enable { "/IN" } else { "GND" }), ("GND", "GND")];
            let fabric = bench(rule, &[], &pins, &[&source, "U4 MCU VSS=GND", "R1 Resistor 1=/OUT 2=GND ohms:100"]);
            let drop = supply / 100.0 * number(rule, "rds_on");
            let wanted = if enable == low { 0.0 } else { supply - drop };
            near(entry, "output", volts(&fabric, "/OUT").or(Some(0.0)), wanted, 0.002);
        }
    }
}

#[test]
fn supervisors() {
    for (entry, rule) in rules(&["Supervisor"]) {
        // the TPS3840 has its threshold in the name
        let threshold = rule.params.get("volts").and_then(Value::as_f64).unwrap_or(3.0);
        let high = rule.params.get("active_high") == Some(&json!(true));
        for (supply, reset) in [(threshold - 0.03, true), (threshold + 0.25, false)] {
            let source = format!("B1 Battery POS=/V NEG=GND volts:{supply} ohms:0.001");
            let pins = [("VDD", "/V"), ("RESET", "/R"), ("GND", "GND")];
            let mut fabric =
                bench(rule, &[("volts", threshold)], &pins, &[&source, "U4 MCU VSS=GND", "R1 Resistor 1=/R 2=/V ohms:100000"]);
            fabric.advance_to(500_000_000);
            near(entry, "reset", volts(&fabric, "/R"), if reset == high { supply } else { 0.0 }, 0.05);
        }
    }
}

#[test]
fn transistors() {
    for (entry, rule) in rules(&["NMosfet", "PMosfet"]) {
        let p_channel = rule.model == "PMosfet";
        for (drive, on) in [(0.8, false), (1.3, true)] {
            let gate = number(rule, "vgs_th") * drive;
            // a P-channel device sits at the supply and is driven down from there
            let (source, load, gate) = if p_channel { ("/V", "GND", 5.0 - gate) } else { ("GND", "/V", gate) };
            let gate = format!("B2 Battery POS=/G NEG=GND volts:{gate} ohms:0.001");
            let load = format!("R1 Resistor 1=/D 2={load} ohms:10000");
            let supply = "B1 Battery POS=/V NEG=GND volts:5 ohms:0.001";
            let fabric = bench(rule, &[], &[("G", "/G"), ("S", source), ("D", "/D")], &[supply, &gate, "U4 MCU VSS=GND", &load]);
            near(entry, "drain", volts(&fabric, "/D"), if on == p_channel { 5.0 } else { 0.0 }, 0.02);
        }
    }
    for (entry, rule) in rules(&["Npn", "Pnp"]) {
        let pnp = rule.model == "Pnp";
        let (emitter, load) = if pnp { ("/V", "GND") } else { ("GND", "/V") };
        // 5 mA through the load; the guaranteed gain is enough with a tenth of that into the base, a hundredth of it is not
        for (base_ohms, on) in [(8_200.0, true), (8_200.0 * 100.0, false)] {
            let base = format!("R2 Resistor 1=/B 2={load} ohms:{base_ohms}");
            let load = format!("R1 Resistor 1=/C 2={load} ohms:1000");
            let supply = "B1 Battery POS=/V NEG=GND volts:5 ohms:0.001";
            let fabric = bench(rule, &[], &[("B", "/B"), ("C", "/C"), ("E", emitter)], &[supply, "U4 MCU VSS=GND", &load, &base]);
            let across = volts(&fabric, "/C").map(|v| if pnp { 5.0 - v } else { v });
            assert!(across.is_some_and(|v| (v < 0.2) == on), "{}: {across:?} across it with {base_ohms} ohms", entry.file);
        }
    }
}

#[test]
fn diodes_and_clamps() {
    for (entry, rule) in rules(&["Diode"]) {
        let supply = "B1 Battery POS=/V NEG=GND volts:5 ohms:0.001";
        let load = "R1 Resistor 1=/OUT 2=GND ohms:1000";
        let forward = bench(rule, &[], &[("A", "/V"), ("K", "/OUT")], &[supply, "U4 MCU VSS=GND", load]);
        let drop = volts(&forward, "/OUT").map(|v| 5.0 - v);
        assert!(drop.is_some_and(|v| v > 0.2 && v < 0.8), "{}: {drop:?}", entry.file);
        let reverse = bench(rule, &[], &[("K", "/V"), ("A", "/OUT")], &[supply, "U4 MCU VSS=GND", load]);
        near(entry, "reverse", volts(&reverse, "/OUT"), 0.0, 0.001);
    }
    // working voltage and nominal voltage come from the name; take 12 V
    for (entry, rule) in rules(&["DiodeArray"]).into_iter().filter(|(_, rule)| !rule.params.contains_key("junctions")) {
        let named = |key: &str| rule.when[0].id.iter().any(|id| id.contains(&format!("{{{key}}}")));
        let extra: Vec<(&str, f64)> = ["standoff", "zener"].into_iter().filter(|key| named(key)).map(|key| (key, 12.0)).collect();
        // the middle of the breakdown range: SMAJ12 13.3 to 14.7 V (Diodes, SMAJ5.0(C)A-SMAJ200(C)A, page 3), SMBJ12 13.3 to 15.3 V
        // (DS19002, page 3)
        let limit = if named("standoff") {
            if rule.when[0].id.iter().all(|id| id.starts_with("SMBJ")) { 14.3 } else { 14.0 }
        } else if named("zener") {
            12.0
        } else {
            number(rule, "volts")
        };
        let supply = "B1 Battery POS=/V NEG=GND volts:40 ohms:0.001";
        let others = [supply, "U4 MCU VSS=GND", "R1 Resistor 1=/V 2=/OUT ohms:10000"];
        let fabric = bench(rule, &extra, &[("K", "/OUT"), ("A", "GND")], &others);
        near(entry, "clamped", volts(&fabric, "/OUT"), limit, 0.1);
    }
}

/// Pairs, protection arrays and RGB LEDs: each junction conducts at its own voltage, from its anode to its cathode.
#[test]
fn junction_arrays() {
    for (entry, rule) in rules(&["DiodeArray"]) {
        for junction in rule.params.get("junctions").and_then(Value::as_array).into_iter().flatten() {
            let role = |key: &str| junction[key].as_str().unwrap_or_else(|| panic!("{}: {key}", entry.file));
            let vf = junction["vf"].as_f64().unwrap();
            let supply = format!("B1 Battery POS=/V NEG=GND volts:{} ohms:0.001", (vf + 6.0).max(12.0));
            let others = [supply.as_str(), "U4 MCU VSS=GND", "R1 Resistor 1=/V 2=/A ohms:10000"];
            let fabric = bench(rule, &[], &[(role("a"), "/A"), (role("k"), "GND")], &others);
            near(entry, &format!("{junction}"), volts(&fabric, "/A"), vf + 0.01, 0.02);
        }
    }
}

#[test]
fn amplifiers_and_comparators() {
    for (entry, rule) in rules(&["OpAmp", "Comparator"]) {
        let supply = number(rule, "volts_max").min(12.0).max(number(rule, "volts_min"));
        let source = format!("B1 Battery POS=/V NEG=GND volts:{supply} ohms:0.001");
        let input = format!("B2 Battery POS=/A NEG=GND volts:{} ohms:0.001", supply * 0.4);
        if rule.model == "OpAmp" {
            let pins = [("V+", "/V"), ("V-", "GND"), ("1IN+", "/A"), ("1IN-", "/OUT"), ("1OUT", "/OUT")];
            let fabric = bench(rule, &[], &pins, &[&source, &input, "U4 MCU VSS=GND"]);
            near(entry, "follower", volts(&fabric, "/OUT"), supply * 0.4, 0.001);
            continue;
        }
        for (plus, minus, wanted) in [("/A", "GND", supply), ("GND", "/A", 0.0)] {
            let pins = [("V+", "/V"), ("V-", "GND"), ("1IN+", plus), ("1IN-", minus), ("1OUT", "/OUT")];
            let fabric = bench(rule, &[], &pins, &[&source, &input, "U4 MCU VSS=GND", "R1 Resistor 1=/OUT 2=/V ohms:10000"]);
            near(entry, "output", volts(&fabric, "/OUT"), wanted, 0.1);
        }
    }
}

/// Each logic part in each of its packages powers up in a family that fits it, and has the pins its tables name.
#[test]
fn logic_chips_start() {
    linked::register();
    let library = Library::built_in().unwrap();
    for (entry, rule) in rules(&["Logic"]) {
        for function in rule.when.iter().flat_map(|when| &when.logic) {
            let family = match function.as_str() {
                f if f.contains('G') || f.contains('T') => "LVC",
                f if f.len() >= 4 => "4000",
                _ => "HC",
            };
            let name = if family == "4000" { format!("CD{function}") } else { format!("74{family}{function}") };
            let params = library.logic(&name).unwrap_or_else(|| panic!("{}: {name}", entry.file));
            let pads = &rule.package.last().unwrap().pads;
            let net = |role: &str| {
                if role.starts_with("VCC") {
                    "/V".to_string()
                } else if role == "GND" {
                    "GND".into()
                } else {
                    format!("/{role}")
                }
            };
            let pins = pads.iter().filter(|(_, role)| *role != "NC");
            let pins =
                pins.map(|(pad, role)| PinSpec { number: pad.clone(), name: role.clone(), net: Some(net(role)) }).collect();
            let chip = PartSpec { reference: "U1".into(), model: "Logic".into(), params, pins, ..PartSpec::default() };
            let parts = vec![chip, part("B1 Battery POS=/V NEG=GND volts:3.3 ohms:0.001")];
            let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
            nets.sort();
            nets.dedup();
            let spec = BoardSpec { name: "test".into(), nets, parts, ..BoardSpec::default() };
            let fabric = Fabric::new(&spec, linked::model).unwrap();
            assert!(common::powered(&fabric, "U1"), "{name}");
            assert!(codes(&fabric).is_empty(), "{name}: {:#?}", fabric.findings());
            // every signal pad of the package is an input or an output of some table
            let state = common::state(&fabric, "U1");
            let count = |key: &str| state[key].as_object().map_or(0, Map::len);
            let signals = pads.values().filter(|role| !role.starts_with("VCC") && *role != "GND" && *role != "NC").count();
            let both_ways = if function.ends_with("45") { signals } else { count("inputs") + count("outputs") };
            assert_eq!(both_ways, signals, "{name}: {state}");
        }
    }
}
