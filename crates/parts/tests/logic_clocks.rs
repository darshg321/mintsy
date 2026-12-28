//! Clocks that run by themselves on their way through gates, buffers and flip-flops. They pass as one announcement where
//! that is right and as edges where it is not.
mod common;
use board::{Clock, Fabric, Level, PinEvent, PinId};
use common::{board, events, pin};

const MEGA: Clock = Clock { start: 0, rising: true, hertz: 1_000_000, divider: 1 };

/// A 74LVC chip with an MCU pin on every net.
fn bench(function: &str, pins: &str) -> Fabric {
    let nets = pins.split(' ').filter_map(|word| word.split_once('=')).map(|(_, net)| net).filter(|net| *net != "GND");
    let mut nets: Vec<String> = nets.map(|net| format!("{net}={net}")).collect();
    nets.sort();
    nets.dedup();
    let mcu = format!("U4 MCU VSS=GND {}", nets.join(" "));
    let chip = format!("U1 Logic {pins} VCC=VCC GND=GND family:LVC function:\"{function}\"");
    let mut fabric = board(&[&mcu, "U9 MCU VCC=VCC GND=GND", &chip]);
    let ground = pin(&fabric, "VSS");
    fabric.drive(ground, 0.0, 0.05);
    fabric
}
fn supply(fabric: &mut Fabric, volts: f64) {
    let part = fabric.part("U9").expect("supply");
    let vcc = fabric.pin_of(part, "VCC").expect("pin");
    fabric.drive(vcc, volts, 0.05);
}
fn set(fabric: &mut Fabric, net: &str, high: bool) {
    let pin = pin(fabric, net);
    fabric.drive(pin, if high { 3.3 } else { 0.0 }, 30.0);
}
fn clock_at(fabric: &Fabric, net: &str) -> Option<Clock> {
    fabric.clock(pin(fabric, net))
}
fn edges(fabric: &mut Fabric, pin: PinId) -> usize {
    events(fabric).iter().filter(|event| matches!(event, PinEvent::Level { pin: own, .. } if *own == pin)).count()
}

#[test]
fn a_gate_opens_and_closes_for_a_clock() {
    // function, level of B that lets the clock through, output upside down, output while the gate is closed
    for (function, open, opposite, closed) in [
        ("08", true, false, Level::Low),
        ("00", true, true, Level::High),
        ("32", false, false, Level::High),
        ("02", false, true, Level::Low),
    ] {
        for rising in [true, false] {
            let clock = Clock { rising, ..MEGA };
            let mut fabric = bench(function, "1A=1A 1B=1B 1Y=1Y");
            supply(&mut fabric, 3.3);
            set(&mut fabric, "1B", !open);
            let input = pin(&fabric, "1A");
            fabric.send_clock(input, 3.3, clock);
            let output = pin(&fabric, "1Y");
            let passed = Some(Clock { rising: rising != opposite, ..clock });
            for _ in 0..2 {
                assert_eq!((clock_at(&fabric, "1Y"), fabric.level(output)), (None, closed), "74LVC{function} closed");
                fabric.advance_to(fabric.now() + 10_250);
                set(&mut fabric, "1B", open);
                assert_eq!(clock_at(&fabric, "1Y"), passed, "74LVC{function} open");
                fabric.advance_to(fabric.now() + 10_000);
                set(&mut fabric, "1B", !open);
            }
            set(&mut fabric, "1B", open);
            fabric.drive(input, 3.3, 30.0);
            let wanted = if opposite { Level::Low } else { Level::High };
            assert_eq!((clock_at(&fabric, "1Y"), fabric.level(output)), (None, wanted), "74LVC{function} after the clock");
            assert!(fabric.findings().iter().all(|f| f.is_about("U9") || f.refs == ["U9"]), "{:?}", fabric.findings());
        }
    }
}

#[test]
fn a_selector_changes_over_between_clock_and_level() {
    // 74LVC1G97-like use of a 74LVC157: B while S is high, else A
    let mut fabric = bench("157", "1A=1A 1B=1B 1Y=1Y S=S G=GND");
    supply(&mut fabric, 3.3);
    for net in ["1A", "S"] {
        set(&mut fabric, net, false);
    }
    let input = pin(&fabric, "1B");
    fabric.send_clock(input, 3.3, MEGA);
    assert_eq!(clock_at(&fabric, "1Y"), None);
    set(&mut fabric, "S", true);
    assert_eq!(clock_at(&fabric, "1Y"), Some(MEGA));
    set(&mut fabric, "S", false);
    set(&mut fabric, "1A", true);
    assert_eq!((clock_at(&fabric, "1Y"), fabric.level(pin(&fabric, "1Y"))), (None, Level::High));
}

#[test]
fn a_clock_that_ran_before_the_supply_came_is_passed_on() {
    let mut fabric = bench("08", "1A=1A 1B=1B 1Y=1Y");
    set(&mut fabric, "1B", true);
    let input = pin(&fabric, "1A");
    fabric.send_clock(input, 3.3, MEGA);
    fabric.advance_to(5_000);
    assert_eq!(clock_at(&fabric, "1Y"), None, "no supply");
    for _ in 0..2 {
        supply(&mut fabric, 3.3);
        assert_eq!(clock_at(&fabric, "1Y"), Some(MEGA));
        supply(&mut fabric, 0.0);
        assert_eq!((clock_at(&fabric, "1Y"), fabric.level(pin(&fabric, "1Y"))), (None, Level::Floating));
    }
}

#[test]
fn two_clocks_that_meet_in_a_gate_count_edge_by_edge() {
    // two clocks of 1 MHz, a quarter of a period apart, through an XOR make 2 MHz
    let mut fabric = bench("86", "1A=1A 1B=1B 1Y=1Y");
    supply(&mut fabric, 3.3);
    let [a, b, y] = ["1A", "1B", "1Y"].map(|net| pin(&fabric, net));
    fabric.send_clock(a, 3.3, MEGA);
    fabric.send_clock(b, 3.3, Clock { start: 250, ..MEGA });
    fabric.advance_to(1_000);
    events(&mut fabric);
    fabric.advance_to(101_000);
    assert_eq!((clock_at(&fabric, "1Y"), edges(&mut fabric, y)), (None, 400));
}

#[test]
fn a_flip_flop_halves_a_clock_behind_a_gate() {
    // the gate of one chip feeds the flip-flop of another, whose output goes back to its data input
    let mut fabric = board(&[
        "U4 MCU VSS=GND VCC=VCC 1A=1A 1B=1B 1Q=1Q",
        "U1 Logic 1A=1A 1B=1B 1Y=1CLK VCC=VCC GND=GND family:LVC function:\"08\"",
        "U2 Logic 1CLK=1CLK 1D=1D 1QN=1D 1Q=1Q 1PRE=VCC 1CLR=VCC VCC=VCC GND=GND family:LVC function:\"74\"",
    ]);
    let [ground, vcc, input, output] = ["VSS", "VCC", "1A", "1Q"].map(|net| pin(&fabric, net));
    fabric.drive(ground, 0.0, 0.05);
    fabric.drive(vcc, 3.3, 0.05);
    set(&mut fabric, "1B", false);
    fabric.send_clock(input, 3.3, Clock { hertz: 8_000_000, ..MEGA });
    events(&mut fabric);
    fabric.advance_to(10_000);
    assert_eq!(edges(&mut fabric, output), 0, "the gate is closed");
    set(&mut fabric, "1B", true);
    fabric.advance_to(110_000);
    // 4 MHz for 100 us
    assert!(edges(&mut fabric, output).abs_diff(800) <= 1);
}
