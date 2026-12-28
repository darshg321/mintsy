//! What the copper of the board does while it runs: whether it takes part, and how edges arrive.
use super::{Answer, Wait, act::again, meter::rounded};
use crate::World;
use crate::args::Args;
use board::{Air, EdgeAt, Rate};
use kicad::Physics;
use physics::radiate::{Standard, limit};
use serde_json::{Value, json};

type Result = std::result::Result<Answer, String>;

pub fn physics(world: &mut World, args: &Args) -> Result {
    let wanted = match args.text("level") {
        None => {
            let laid = world.board().is_laid();
            return Ok(Answer::Now(json!({
                "physics": world.loaded.physics,
                "acts": laid,
                "meaning": if laid { "edges take time, ring and couple, supplies sag, as the layout has it" } else { "wires are ideal" },
            })));
        }
        Some("ideal") => Physics::Ideal,
        Some(_) => Physics::Real,
    };
    again(world, |plan| (plan.changes.physics, plan.skips_copper) = (Some(wanted), false))
}

pub fn edge(world: &mut World, args: &Args) -> Result {
    let name = world.net(args.must("net"))?;
    let pin = world.pin_on(&name).ok_or_else(|| format!("nothing is on {name}"))?;
    let up = args.text("way") != Some("down");
    let with_volts = args.flag("volts");
    let board = world.board();
    if !board.is_laid() {
        return Err("the wires of this board are ideal: `physics real` puts its copper in, if it has a layout".into());
    }
    let net = board.net_of(pin).ok_or_else(|| format!("nothing is on {name}"))?;
    let edge = board.edge(net, up).ok_or_else(|| {
        format!("nothing is known about edges on {name}: it is a supply, has no copper, or no pin has moved it yet")
    })?;
    let line = |at: &EdgeAt| {
        let changes: Vec<Value> =
            at.changes.iter().map(|(ns, high)| json!([rounded(*ns), if *high { "high" } else { "low" }])).collect();
        let mut line = json!({
            "pin": board.pin_label(at.pin), "net": board.net_of(at.pin).map(|net| board.net_name(net)),
            "sees": changes, "lowest": rounded(at.lowest), "highest": rounded(at.highest),
        });
        if with_volts {
            line["step_ns"] = json!(at.curve.step_ns);
            line["volts"] = json!(at.curve.volts);
        }
        line
    };
    Ok(Answer::Now(json!({
        "from": board.pin_label(edge.from), "ohms": rounded(edge.ohms), "rise_ns": rounded(edge.rise_ns), "volts": rounded(edge.high),
        "arrives": edge.pins.iter().map(line).collect::<Vec<_>>(),
        "neighbours": edge.neighbours.iter().map(line).collect::<Vec<_>>(),
        "about": "\"sees\" has the changes that an input takes for real, in ns after the edge: one is right. Neighbours: what they get while they rest low.",
    })))
}

/// How far above a limit an estimate has to be with its whole range before it counts as a failure.
fn verdict(margin: [f64; 3]) -> &'static str {
    let [least, _, most] = margin;
    if least > 0.0 {
        "fails, even at the lower end of the estimate"
    } else if most > 0.0 {
        "may fail: the limit lies within the range of the estimate"
    } else {
        "passes, even at the upper end of the estimate"
    }
}

pub fn spectrum(world: &mut World, args: &Args) -> Result {
    if !world.board().is_laid() {
        return Err(
            "the wires of this board are ideal and radiate nothing: `physics real` puts its copper in, if it has a layout".into(),
        );
    }
    let time = (args.number("ms").unwrap_or(200.0).max(1.0) * 1e6) as board::Ns;
    let (full, until) = (args.flag("all"), world.now() + time);
    world.board().traffic(); // from now on
    Ok(Wait::until(until, move |world| Ok(radiated(world, full))))
}

fn radiated(world: &mut World, full: bool) -> Value {
    let Some(spectrum) = world.board().spectrum() else { return json!({}) };
    let limits = [("CISPR 32 class B", Standard::Cispr32B), ("FCC part 15 class B", Standard::FccB)];
    // by how much a field is above the lower one of the limits, where that is worst
    let worst = |field: &[board::Field]| {
        let margins = spectrum.hertz.iter().zip(field).filter_map(|(hertz, field)| {
            let limit = limits.iter().filter_map(|(_, standard)| limit(*standard, *hertz)).fold(f64::INFINITY, f64::min);
            limit.is_finite().then(|| (*hertz, limit, field.map(|level| level - limit)))
        });
        margins.max_by(|a, b| a.2[1].total_cmp(&b.2[1]))
    };
    let line = |field: &[board::Field]| {
        let Some((hertz, limit, margin)) = worst(field) else { return json!({}) };
        json!({
            "mhz": rounded(hertz / 1e6), "dbuv_per_m": (limit + margin[1]).round(), "between": [(limit + margin[0]).round(), (limit + margin[2]).round()],
            "limit": limit, "over": margin[1].round(),
        })
    };
    let mut wires: Vec<_> = spectrum.wires.iter().filter_map(|wire| Some((worst(&wire.field)?.2[1], wire))).collect();
    wires.sort_by(|a, b| b.0.total_cmp(&a.0));
    let board = world.board();
    let shown: Vec<Value> = wires
        .iter()
        .take(if full { usize::MAX } else { 8 })
        .map(|(_, wire)| {
            let mut own = line(&wire.field);
            own["net"] = json!(board.net_name(wire.traffic.net));
            own["from"] = json!(board.pin_label(wire.traffic.pin));
            own["does"] = json!(match wire.traffic.rate {
                Rate::Clock { hertz, share } => format!("clock of {:.3} MHz, {:.1} % of the time", hertz / 1e6, share * 100.0),
                Rate::Data { edges } => format!("{edges:.0} edges per second"),
            });
            own
        })
        .collect();
    let mut result = line(&spectrum.total);
    result["verdict"] = json!(worst(&spectrum.total).map(|(.., margin)| verdict(margin)));
    result["limits"] = json!(limits.map(|(name, _)| name));
    result["wires"] = json!(shown);
    result["counted_over_seconds"] = json!(spectrum.time as f64 * 1e-9);
    result["about"] = json!(
        "Estimated field at 3 m, strongest direction, from the edges that happened, their waveforms and the cables that are plugged in. It is no measurement: `between` is the range. Not in it: USB data, sound buses, switching regulators, the radio itself."
    );
    if full {
        result["spectrum"] = json!(
            spectrum
                .hertz
                .iter()
                .zip(&spectrum.total)
                .map(|(hertz, field)| {
                    json!([
                        rounded(hertz / 1e6),
                        field[0].round(),
                        field[1].round(),
                        field[2].round(),
                        limit(limits[0].1, *hertz),
                        limit(limits[1].1, *hertz)
                    ])
                })
                .collect::<Vec<_>>()
        );
    }
    result
}

/// A discharge into a contact.
pub fn strike(world: &mut World, args: &Args) -> Result {
    let name = world.net(args.must("net"))?;
    let kilovolts = args.number("kv").unwrap_or(4.0).clamp(-30.0, 30.0);
    let pin = world.pin_on(&name).ok_or_else(|| format!("nothing is on {name}"))?;
    let board = world.board();
    if !board.is_laid() {
        return Err("the wires of this board are ideal, so nothing is known about where a discharge goes: `physics real`".into());
    }
    let struck = board.strike(pin, kilovolts)?;
    let seen: Vec<Value> = struck
        .iter()
        .map(|at| json!({ "pin": board.pin_label(at.pin), "volts": rounded(at.volts), "changes_seen": at.changes, "breaks": at.breaks }))
        .collect();
    Ok(Answer::Now(json!({
        "net": name, "kilovolts": kilovolts, "reaches": seen,
        "about": "A contact discharge as in IEC 61000-4-2. A chip that breaks goes on working here, with a finding. Not in it: what a discharge does to the ground and the supplies.",
    })))
}

/// The field around the board.
pub fn field(world: &mut World, args: &Args) -> Result {
    let strength = args.number("volts_per_metre");
    let air = strength
        .filter(|strength| *strength > 0.0)
        .map(|volts_per_metre| Air { volts_per_metre, hertz: args.number("mhz").unwrap_or(900.0).clamp(0.01, 6000.0) * 1e6 });
    let nets = world.loaded.spec.nets.clone();
    if strength.is_some() {
        world.board().surround(air);
    }
    let board = world.board();
    let Some(air) = board.surroundings() else {
        return Ok(Answer::Now(json!({ "field": null, "about": "no field around the board" })));
    };
    let mut found: Vec<(f64, String)> = Vec::new();
    for net in nets {
        let Some(pin) = world.pin_on(&net) else { continue };
        let board = world.board();
        if let Some(id) = board.net_of(pin) {
            found.push((board.picked_up(id), net));
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let most: Vec<Value> =
        found.iter().take(8).map(|(volts, net)| json!({ "net": net, "millivolts": rounded(volts * 1e3) })).collect();
    Ok(Answer::Now(json!({
        "volts_per_metre": air.volts_per_metre, "mhz": air.hertz / 1e6, "picked_up": most,
        "about": "Peak voltage that each wire picks up. Converters see it in what they measure.",
    })))
}

/// Two fresh boards like this one, with ideal wires and with its copper, for the same time: what goes wrong on only one of them?
pub fn compare(world: &mut World, args: &Args) -> Result {
    let time = (args.number("ms").unwrap_or(500.0).clamp(1.0, 60_000.0) * 1e6) as board::Ns;
    let mut found = Vec::new();
    for physics in [Physics::Ideal, Physics::Real] {
        let changes = kicad::Changes { physics: Some(physics), ..world.plan.changes.clone() };
        let loaded =
            kicad::load_with(&world.plan.path, kicad::Source::Schematic, &changes).map_err(|error| format!("{error:#}"))?;
        let mut machine = machine::Machine::new(&loaded.spec, parts::model, &loaded.programs)?;
        circuit::lay(&loaded, machine.board());
        let ended = machine.run_for(time).err();
        found.push((ended, machine.board().findings().to_vec()));
    }
    let [(ideal_end, ideal), (real_end, real)] = &found[..] else { return Err("nothing was run".into()) };
    let only = |own: &[board::Finding], other: &[board::Finding]| -> Vec<Value> {
        let is_new = |finding: &&board::Finding| !other.iter().any(|old| old.brief() == finding.brief());
        own.iter().filter(is_new).map(|finding| json!({ "finding": finding.brief(), "says": finding.text() })).collect()
    };
    let (gone, new) = (only(ideal, real), only(real, ideal));
    let same = gone.is_empty() && new.is_empty() && ideal_end == real_end;
    Ok(Answer::Now(json!({
        "same": same, "only_with_copper": new, "only_with_ideal_wires": gone,
        "ended": { "ideal": ideal_end, "real": real_end }, "ran_ms": time as f64 / 1e6,
        "about": "Two fresh boards with the programs, faults and plugs of this one. What was set, pressed or sent since it runs is not in them.",
    })))
}
