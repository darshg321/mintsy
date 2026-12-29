//! A rotary encoder as firmware sees it: two lines with pull-ups.
mod common;
use board::{Fabric, Level, PinEvent};
use common::{board, events, pin, state};
use serde_json::json;

const MS: u64 = 1_000_000;

fn encoder(more: &str) -> Fabric {
    let encoder = format!("SW1 Encoder A=/A B=/B C=GND {more}");
    board(&[
        "U4 MCU VSS=GND VDD=+3V3 PA0=/A PA1=/B",
        "BAT1 Battery POS=+3V3 NEG=GND volts:3.3 ohms:0.02",
        "R1 Resistor 1=/A 2=+3V3 ohms:10e3",
        "R2 Resistor 1=/B 2=+3V3 ohms:10e3",
        &encoder,
    ])
}

/// Turns it and gives what the two lines do: when, which one, and whether it falls.
fn edges(fabric: &mut Fabric, turn: i32) -> Vec<(u64, char, bool)> {
    let (a, start) = (pin(fabric, "PA0"), fabric.now());
    events(fabric);
    fabric.set("SW1", "position", &json!(turn)).unwrap();
    fabric.advance_to(start + 1000 * MS);
    let edge = |event: PinEvent| match event {
        PinEvent::Level { at, pin, level } => {
            Some(((at - start) / 100_000, if pin == a { 'A' } else { 'B' }, level == Level::Low))
        }
        _ => None,
    };
    events(fabric).into_iter().filter_map(edge).collect()
}

/// PEC11R, page 3: to the right A closes and opens before B. Page 1: at 60 turns a minute and 24 clicks a turn one takes 41.7 ms.
#[test]
fn a_click_is_one_pulse_on_both_lines() {
    let mut fabric = encoder("bounce:false");
    fabric.advance_to(10 * MS);
    let right = edges(&mut fabric, 1);
    assert_eq!(right, [(0, 'A', true), (104, 'B', true), (208, 'A', false), (312, 'B', false)]);
    assert_eq!(edges(&mut fabric, 0), [(0, 'B', true), (104, 'A', true), (208, 'B', false), (312, 'A', false)], "and back");
    // two clicks one after the other, 41.6 ms apart
    let two = edges(&mut fabric, 2);
    assert_eq!((two.len(), two[4]), (8, (416, 'A', true)));
    assert_eq!(state(&fabric, "SW1")["position"], 2);
    for wrong in [json!(0.5), json!("left"), json!(1e9)] {
        assert!(fabric.set("SW1", "position", &wrong).is_err(), "{wrong}");
    }
}

/// What firmware does: looks every millisecond, believes a level that it has seen three times, and counts by the order of the lines.
#[test]
fn firmware_counts_the_clicks_though_the_contacts_bounce() {
    let mut fabric = encoder("");
    fabric.advance_to(10 * MS);
    let raw = edges(&mut fabric, 1);
    assert!(raw.len() > 4, "they bounce: {raw:?}");
    edges(&mut fabric, 0);
    let pins = ["PA0", "PA1"].map(|name| pin(&fabric, name));
    let (mut seen, mut steady, mut quarters) = ([[false; 2]; 3], [false; 2], 0);
    let mut count = |fabric: &mut Fabric, turn: i32| {
        fabric.set("SW1", "position", &json!(turn)).unwrap();
        for _ in 0..1000 {
            fabric.advance_to(fabric.now() + MS);
            seen = [seen[1], seen[2], pins.map(|pin| fabric.level(pin) == Level::Low)];
            if seen.iter().all(|look| *look == seen[0]) && seen[0] != steady {
                let place = |[a, b]: [bool; 2]| i32::from(a != b) + 2 * i32::from(b);
                quarters += (place(seen[0]) - place(steady) + 5).rem_euclid(4) - 1;
                steady = seen[0];
            }
        }
        quarters
    };
    assert_eq!(count(&mut fabric, 5), 20);
    assert_eq!(count(&mut fabric, -3), -12, "eight to the left");
}
