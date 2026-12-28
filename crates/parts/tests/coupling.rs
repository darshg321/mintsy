//! Edges through capacitors: a wire with a pull-up and a capacitor to another wire, as at the reset of an Arduino.
use board::{BoardSpec, Fabric, Level, Ns, PinEvent};
use serde_json::json;
use testbench::{model, part, resistor};

const MS: Ns = 1_000_000;

struct Rig {
    fabric: Fabric,
}

impl Rig {
    fn new(farads: f64) -> Self {
        let parts = vec![
            resistor("R1", 10e3, "RESET", "+5V"),
            part("C1", "Capacitor", "", json!({ "farads": farads }), &[("1", "DTR"), ("2", "RESET")]),
            part("U1", "Mcu", "", json!({}), &[("DTR", "DTR"), ("RESET", "RESET"), ("GND", "GND"), ("V", "+5V")]),
        ];
        let nets = ["DTR", "RESET", "GND", "+5V"].map(String::from).to_vec();
        let spec = BoardSpec { name: "reset".into(), processors: vec!["U1".into()], nets, parts, faults: vec![] };
        let mut rig = Self { fabric: Fabric::new(&spec, model).unwrap() };
        rig.drive("GND", 0.0);
        rig.drive("V", 5.0);
        rig.drive("DTR", 5.0);
        rig.fabric.advance_to(50 * MS);
        rig.fabric.take_events(rig.fabric.part("U1").unwrap());
        rig
    }
    fn drive(&mut self, pin: &str, volts: f64) {
        let pin = self.fabric.pin_of(self.fabric.part("U1").unwrap(), pin).unwrap();
        self.fabric.drive(pin, volts, 50.0);
    }
    fn volts(&self, pin: &str) -> f64 {
        self.fabric.volts(self.fabric.pin_of(self.fabric.part("U1").unwrap(), pin).unwrap()).unwrap()
    }
    fn wait(&mut self, time: Ns) {
        self.fabric.advance_to(self.fabric.now() + time);
    }
}

#[test]
fn a_falling_edge_makes_a_pulse_that_ends_with_the_time_constant() {
    let mut rig = Rig::new(100e-9);
    assert!((rig.volts("RESET") - 5.0).abs() < 0.01);
    rig.drive("DTR", 0.0);
    rig.wait(1000);
    assert!(rig.volts("RESET") < 0.1, "{}", rig.volts("RESET"));
    // 10 k and 100 nF: after a time constant 63 % of the way
    rig.wait(MS);
    assert!((rig.volts("RESET") - 5.0 * 0.632).abs() < 0.3, "{}", rig.volts("RESET"));
    rig.wait(10 * MS);
    assert!((rig.volts("RESET") - 5.0).abs() < 0.06, "{}", rig.volts("RESET"));

    // a logic input sees one pulse: above 2 V again after 0.51 time constants
    let chip = rig.fabric.part("U1").unwrap();
    let reset = rig.fabric.pin_of(chip, "RESET").unwrap();
    let edges: Vec<(Ns, Level)> = rig
        .fabric
        .take_events(chip)
        .iter()
        .filter_map(|e| if let PinEvent::Level { at, pin, level } = e { (*pin == reset).then_some((*at, *level)) } else { None })
        .filter(|(_, level)| *level != Level::Floating)
        .collect();
    assert!(edges.len() == 2 && edges[0].1 == Level::Low && edges[1].1 == Level::High, "{edges:?}");
    let pulse = edges[1].0 - edges[0].0;
    assert!((400_000..720_000).contains(&pulse), "{pulse}");

    // back up it goes above the supply for a while
    rig.drive("DTR", 5.0);
    rig.wait(1000);
    assert!(rig.volts("RESET") > 9.5, "{}", rig.volts("RESET"));
    rig.wait(10 * MS);
    assert!((rig.volts("RESET") - 5.0).abs() < 0.06);
}

#[test]
fn a_button_can_be_pressed_in_the_middle_of_a_pulse() {
    let mut rig = Rig::new(100e-9);
    rig.drive("DTR", 0.0);
    rig.wait(MS);
    rig.drive("RESET", 0.0); // through 50 ohms, a time constant of 10 us
    rig.wait(200_000);
    assert!(rig.volts("RESET").abs() < 0.1, "{}", rig.volts("RESET"));
    let pin = rig.fabric.pin_of(rig.fabric.part("U1").unwrap(), "RESET").unwrap();
    rig.fabric.release(pin);
    // the pull-up alone moves the wire: that is no edge, and it is back at once
    rig.wait(1000);
    assert!((rig.volts("RESET") - 5.0).abs() < 0.06, "{}", rig.volts("RESET"));
    // and the next edge passes as before
    rig.drive("DTR", 5.0);
    rig.wait(20 * MS);
    rig.drive("DTR", 0.0);
    rig.wait(1000);
    assert!(rig.volts("RESET") < 0.1, "{}", rig.volts("RESET"));
}

#[test]
fn a_capacitor_to_ground_does_not_short_the_supply_at_the_start() {
    // neither name says what the net is
    let nets = ["COM", "V_IN"].map(String::from).to_vec();
    let mut parts = vec![
        part("C1", "Capacitor", "", json!({ "farads": 100e-6 }), &[("1", "V_IN"), ("2", "COM")]),
        part("PC1", "UsbHost", "", json!({}), &[("VBUS", "V_IN"), ("GND", "COM"), ("DP", ""), ("DM", "")]),
    ];
    parts.extend((1..9).map(|n| resistor(&format!("R{n}"), 10e3, "V_IN", "COM")));
    let spec = BoardSpec { name: "supply".into(), processors: vec![], nets, parts, faults: vec![] };
    let mut fabric = Fabric::new(&spec, model).unwrap();
    fabric.advance_to(100 * MS);
    assert!(fabric.findings().iter().all(|finding| finding.severity != board::Severity::Error), "{:?}", fabric.findings());
}

#[test]
fn a_clock_does_not_keep_the_board_busy() {
    let mut rig = Rig::new(10e-9);
    let before = rig.fabric.now();
    for n in 0..20_000 {
        rig.drive("DTR", if n % 2 == 0 { 0.0 } else { 5.0 });
        rig.wait(1000);
    }
    assert_eq!(rig.fabric.now() - before, 20 * MS);
    // and it is an open connection again
    rig.wait(200 * MS);
    assert!((rig.volts("RESET") - 5.0).abs() < 0.06);
}
