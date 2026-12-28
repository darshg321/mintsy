//! Boards that nobody would design: any parts of the library, with their pins on any nets, supplies that come and go, short circuits.
//! Whatever they do, a stretch of board time has to end after a limited amount of work, which is counted and not timed.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Fabric, PartSpec, PinId, PinSpec};
use library::{Library, Rule, models};

const MS: u64 = 1_000_000;
/// Rounds in a millisecond in which something was changed, and on average in the time after that.
const MOST: u64 = 3_000_000;
const MOST_ALONE: u64 = 100_000;

struct Random(u32);
impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % limit
    }
    fn of<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

fn pin(number: usize, name: &str, net: &str) -> PinSpec {
    PinSpec { number: number.to_string(), name: name.into(), net: Some(net.into()) }
}

/// A part of the library. Its supplies are on supply nets and its grounds on ground, mostly.
fn any_part(random: &mut Random, rule: &Rule, reference: String, nets: &[String]) -> Option<PartSpec> {
    let model = models::need(&rule.model).ok()?;
    if model.processor {
        return None; // needs a program
    }
    let pins = model.roles.iter().enumerate().filter_map(|(at, role)| {
        let is_supply = model.supplies.iter().any(|(plus, _)| plus == role);
        let is_ground = role.contains("GND") || model.supplies.iter().any(|(_, minus)| minus == role);
        let net = match random.below(20) {
            0 => return None, // not soldered
            1 => random.of(nets).as_str(),
            _ if is_supply => *random.of(&["/VCC", "/VCC", "/5V"]),
            _ if is_ground => "GND",
            _ => random.of(nets).as_str(),
        };
        Some(pin(at + 1, role, net))
    });
    let pins = pins.collect();
    Some(PartSpec {
        reference,
        model: model.name.into(),
        params: rule.params.clone(),
        pins,
        external: model.external,
        ..PartSpec::default()
    })
}

fn any_board(random: &mut Random, rules: &[&Rule]) -> BoardSpec {
    let mut nets: Vec<String> = (0..4 + random.below(10)).map(|n| format!("/N{n}")).collect();
    nets.extend(["/VCC", "/5V", "GND"].map(String::from));
    let hands = nets.iter().enumerate().map(|(n, net)| pin(n + 1, net, net)).collect();
    let mut parts = vec![PartSpec { reference: "HANDS".into(), model: "HANDS".into(), pins: hands, ..PartSpec::default() }];
    let count = 1 + random.below(6);
    parts.extend((0..count).filter_map(|n| {
        let rule = random.of(rules);
        any_part(random, rule, format!("U{n}"), &nets)
    }));
    for n in 0..2 + random.below(12) {
        let ohms = *random.of(&[0.01, 33.0, 330.0, 1e3, 1e3, 4.7e3, 1e4, 1e5]);
        let params = std::iter::once(("ohms".to_owned(), ohms.into())).collect();
        let pins = vec![pin(1, "1", random.of(&nets)), pin(2, "2", random.of(&nets))];
        parts.push(PartSpec { reference: format!("R{n}"), model: "Resistor".into(), params, pins, ..PartSpec::default() });
    }
    BoardSpec { name: "any".into(), nets, parts, processors: vec!["HANDS".into()], faults: Vec::new() }
}

/// What it is, for whoever has to look at it.
fn shown(spec: &BoardSpec) -> String {
    let part = |part: &PartSpec| {
        let pins: Vec<String> =
            part.pins.iter().map(|pin| format!("{}={}", pin.name, pin.net.as_deref().unwrap_or("-"))).collect();
        format!("{} {} {} {}", part.reference, part.model, part.params.get("ohms").unwrap_or_default(), pins.join(" "))
    };
    spec.parts.iter().map(part).collect::<Vec<_>>().join("\n")
}

#[test]
fn no_board_can_stop_the_program() {
    linked::register();
    let library = Library::built_in().unwrap();
    let rules: Vec<&Rule> = library.rules().map(|(_, rule)| rule).collect();
    let mut random = Random(0x5EED_CAFE);
    let (mut most, mut alone, mut restless) = (0, 0, 0);
    // RANDOM_BOARDS=5000 looks further than there is time for every day
    let count = std::env::var("RANDOM_BOARDS").ok().and_then(|count| count.parse().ok()).unwrap_or(120);
    for number in 0..count {
        let spec = any_board(&mut random, &rules);
        let mut board = Fabric::new(&spec, linked::model).unwrap();
        let hands: Vec<PinId> = board.pins(board.processors()[0]).map(|(pin, _)| pin).collect();
        board.drive(hands[hands.len() - 1], 0.0, 0.05);
        for (at, volts) in [(3, 3.3), (2, 5.0)] {
            board.drive(hands[hands.len() - at], volts, 0.05);
        }
        for step in 0..12 {
            let pin = hands[random.below(hands.len() - 1)];
            match random.below(5) {
                0 => board.release(pin),
                1 => board.drive(pin, 3.3, 0.05),
                2 => board.drive(pin, 5.0, 1.0),
                3 => board.drive(pin, 0.0, 30.0),
                _ => board.drive(pin, 3.3, 30.0),
            }
            let before = board.work();
            board.advance_to(board.now() + MS);
            let after = board.work();
            board.advance_to(board.now() + 50 * MS);
            let (used, later) = (after - before, (board.work() - after) / 50);
            (most, alone) = (most.max(used), alone.max(later));
            assert!(
                used < MOST && later < MOST_ALONE,
                "board {number}, step {step}: {used}, then {later} each ms\n{}",
                shown(&spec)
            );
        }
        restless += usize::from(board.findings().iter().any(|finding| finding.message.contains("without end")));
    }
    println!("{restless} boards without rest; most work {most} after a change, {alone} in each ms later");
}
