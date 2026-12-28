//! Circuits that never come to rest: the board has to go on, say so once, and take a limited amount of work for each stretch of time.
//! The work is counted, not timed, so these tests are the same on every computer.
#![allow(clippy::unwrap_used)]
mod common;
use board::{Fabric, Kind, Level};
use common::{board, pin};

const MS: u64 = 1_000_000;

/// Work for `ns` of board time.
fn work(fabric: &mut Fabric, ns: u64) -> u64 {
    let before = fabric.work();
    fabric.advance_to(fabric.now() + ns);
    fabric.work() - before
}

/// Gates whose inputs and outputs all meet through 1 k, among them inverters that feed themselves.
fn ring(family: &str, function: &str) -> Fabric {
    let mut lines =
        vec!["U4 MCU VSS=GND PA0=/VCC PA1=/P PA2=/IN PA3=/OUT".to_owned(), "RL Resistor 1=/VCC 2=GND ohms:10000".to_owned()];
    let mut chip = format!("U1 Logic VCC=/VCC GND=GND family:{family} function:\"{function}\"");
    let pins = ["A", "Y"].into_iter().map(str::to_owned).chain((1..=6).flat_map(|gate| [format!("{gate}A"), format!("{gate}Y")]));
    for (n, pin) in pins.enumerate() {
        chip += &format!(" {pin}=/N{n}");
        lines.push(format!("R{n} Resistor 1=/N{n} 2=/P ohms:1000"));
    }
    lines.push(chip);
    // a gate that has nothing to do with it
    lines.push("U2 Logic VCC=/VCC GND=GND 1A=/IN 1Y=/OUT family:LVC function:\"04\"".to_owned());
    board(&lines.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn inverters_that_feed_themselves() {
    let families = [
        ("HC", "04"),
        ("HC", "14"),
        ("LVC", "1G04"),
        ("LVC", "1G14"),
        ("LVC", "2G04"),
        ("AUP", "1G04"),
        ("HC", "4049"),
        ("AHC", "04"),
    ];
    for (family, function) in families {
        let mut fabric = ring(family, function);
        let [supply, middle, input, output] = ["PA0", "PA1", "PA2", "PA3"].map(|name| pin(&fabric, name));
        fabric.drive(input, 0.0, 30.0);
        fabric.drive(middle, 3.3, 0.05);
        fabric.drive(supply, 3.3, 0.05);
        assert!(work(&mut fabric, 500 * MS) < 10_000, "{family}{function}: nothing changes");
        assert!(!fabric.findings().iter().any(|finding| finding.message.contains("without end")), "{:?}", fabric.findings());
        // now it oscillates, the other gate works all the same, and there is one finding
        fabric.release(middle);
        for high in [true, false, true, false] {
            assert!(work(&mut fabric, MS) < 100_000, "{family}{function}");
            fabric.drive(input, if high { 3.3 } else { 0.0 }, 30.0);
            assert_eq!(fabric.level(output), if high { Level::Low } else { Level::High }, "{family}{function}");
        }
        let endless =
            |fabric: &Fabric| fabric.findings().iter().filter(|finding| finding.message.contains("without end")).count();
        assert_eq!(endless(&fabric), 1, "{family}{function}: {:#?}", fabric.findings());
        assert!(work(&mut fabric, 100 * MS) < 2_000_000, "{family}{function}");
        assert_eq!(endless(&fabric), 1);
        // the same moment for the supply: this did not come back
        fabric.drive(middle, 3.3, 0.05);
        fabric.release(middle);
        fabric.release(supply);
        for _ in 0..1000 {
            assert!(work(&mut fabric, 1000) < 100_000, "{family}{function}");
        }
        // and it comes to rest when it is held again
        fabric.drive(supply, 3.3, 0.05);
        fabric.drive(middle, 0.0, 0.05);
        fabric.advance_to(fabric.now() + 20 * MS);
        assert!(work(&mut fabric, 100 * MS) < 1000, "{family}{function} is at rest");
    }
}

/// A ring so long that no net changes twice while the culprits are looked for, and a processor that hears all of it.
#[test]
fn a_ring_of_many_gates() {
    for gates in [65, 353] {
        let net = |n: usize| format!("/N{}", n % gates);
        let mcu: Vec<String> = (0..gates).map(|n| format!("P{n}={}", net(n))).collect();
        let mut lines = vec![format!("U4 MCU VSS=GND VCC=/VCC {}", mcu.join(" "))];
        for (chip, first) in (0..gates).step_by(6).enumerate() {
            let pins: Vec<String> = (0..6.min(gates - first))
                .map(|n| format!("{0}A={1} {0}Y={2}", n + 1, net(first + n), net(first + n + 1)))
                .collect();
            lines.push(format!("U1{chip} Logic VCC=/VCC GND=GND family:LVC function:\"04\" {}", pins.join(" ")));
        }
        let mut fabric = board(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        let [supply, start] = ["VCC", "P0"].map(|name| pin(&fabric, name));
        fabric.drive(start, 0.0, 1.0);
        fabric.drive(supply, 3.3, 0.05);
        fabric.advance_to(10 * MS);
        fabric.release(start);
        assert!(work(&mut fabric, 100 * MS) < 2_000_000, "{gates} gates");
        let endless = fabric.findings().iter().filter(|finding| finding.message.contains("without end")).count();
        assert!(endless > 0, "{gates} gates: {:#?}", fabric.findings());
    }
}

/// One finding of its kind, at the nets that swing, with the voltages between which they do.
#[test]
fn the_finding_names_what_swings() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND PA0=/VCC PA1=/LOOP",
        "U1 Logic VCC=/VCC GND=GND 1A=/LOOP 1Y=/BACK family:LVC function:\"04\"",
        "R1 Resistor 1=/BACK 2=/LOOP ohms:1000",
    ]);
    let [supply, start] = ["PA0", "PA1"].map(|name| pin(&fabric, name));
    fabric.drive(supply, 3.3, 0.05);
    fabric.drive(start, 0.0, 30.0);
    fabric.advance_to(10 * MS);
    fabric.release(start);
    fabric.advance_to(20 * MS);
    let found: Vec<_> = fabric
        .findings()
        .iter()
        .filter(|finding| finding.kind == Kind::Level && finding.message.contains("without end"))
        .collect();
    let [finding] = found[..] else { panic!("{:#?}", fabric.findings()) };
    assert!(finding.is_about("/LOOP") && finding.is_about("/BACK") && finding.is_about("U1"), "{finding:#?}");
    assert!(finding.evidence.iter().all(|shown| shown.shows.starts_with("0.") && shown.shows.contains("3.")), "{finding:#?}");
}

struct Random(u32);
impl Random {
    fn below(&mut self, limit: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 % limit
    }
    fn of<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u32) as usize]
    }
}

/// A chip of any family and function with its pins on any nets, supplies included.
fn chip(random: &mut Random, number: u32, nets: &[String]) -> String {
    const PINS: [&str; 30] = [
        "A", "B", "Y", "1A", "1B", "1Y", "2A", "2B", "2Y", "3A", "3Y", "4A", "4Y", "OE", "1OE", "2OE", "DIR", "CLK", "CP", "D",
        "Q", "1D", "1Q", "1CLK", "1CP", "SER", "SRCLK", "RCLK", "QA", "QH",
    ];
    let family = random.of(&["HC", "HCT", "LVC", "AUP", "TTL", "AHC", "4000"]);
    let function =
        random.of(&["04", "14", "00", "02", "86", "125", "126", "74", "595", "1G04", "1G14", "1G125", "2G07", "245", "157"]);
    let supply = random.of(&["/VCC", "/VCC", "/VCC", "/AUX"]);
    let mut line = format!("U{number} Logic VCC={supply} GND=GND family:{family} function:\"{function}\"");
    for pin in PINS {
        if random.below(4) > 0 {
            line += &format!(" {pin}={}", random.of(nets));
        }
    }
    line
}

#[test]
fn random_circuits_take_a_limited_amount_of_work() {
    let mut random = Random(0x2F6E_2B1D);
    let (mut endless, mut most, mut most_alone) = (0, 0, 0);
    for circuit in 0..100 {
        let mut nets: Vec<String> = (0..3 + random.below(8)).map(|n| format!("/N{n}")).collect();
        nets.extend(["/VCC", "/AUX", "GND"].map(String::from));
        let mcu: Vec<String> = nets.iter().take(nets.len() - 1).enumerate().map(|(n, net)| format!("P{n}={net}")).collect();
        let mut lines = vec![format!("U4 MCU VSS=GND {}", mcu.join(" "))];
        lines.extend((10..11 + random.below(4)).map(|number| chip(&mut random, number, &nets)));
        for n in 0..2 + random.below(12) {
            // now and then a short circuit
            let ohms = random.of(&["0.01", "33", "330", "1000", "1000", "4700", "10000", "100000"]);
            lines.push(format!("R{n} Resistor 1={} 2={} ohms:{ohms}", random.of(&nets), random.of(&nets)));
        }
        if random.below(3) == 0 {
            lines.push(format!("D1 Diode A={} K={}", random.of(&nets), random.of(&nets)));
            lines.push("U9 Ldo IN=/VCC OUT=/AUX GND=GND volts:1.8".into());
        }
        let mut fabric = board(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        let pins: Vec<_> = (0..mcu.len()).map(|n| pin(&fabric, &format!("P{n}"))).collect();
        fabric.drive(pins[pins.len() - 2], 3.3, 0.05);
        for step in 0..15 {
            let pin = *random.of(&pins);
            match random.below(4) {
                0 => fabric.release(pin),
                1 => fabric.drive(pin, 3.3, 0.05),
                2 => fabric.drive(pin, 0.0, 30.0),
                _ => fabric.drive(pin, 3.3, 30.0),
            }
            let used = work(&mut fabric, MS);
            most = most.max(used);
            assert!(used < 3_000_000, "circuit {circuit}, step {step}: {used}\n{}", lines.join("\n"));
            // left to itself it takes little, even if it never comes to rest
            let used = work(&mut fabric, 50 * MS) / 50;
            most_alone = most_alone.max(used);
            assert!(used < 100_000, "circuit {circuit}, after step {step}: {used}\n{}", lines.join("\n"));
        }
        endless += usize::from(fabric.findings().iter().any(|finding| finding.message.contains("without end")));
    }
    println!("{endless} without rest, most work {most} after a change and {most_alone} later");
    assert!(endless > 20, "only {endless} of these circuits have no rest, so this tests little");
}
