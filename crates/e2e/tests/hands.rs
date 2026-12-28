//! Hands on real boards that run their own firmware: buttons are pressed, cables and batteries pulled out and put back. All of it
//! goes through the commands, as the command line, an agent and the page do it.
#![allow(clippy::unwrap_used)]
use control::{Desk, Keep};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

struct Hands(Arc<Desk>);

impl Hands {
    /// Switches a board on, or says that its project is not on this computer.
    fn on(board: &str, project: &str) -> Option<Self> {
        let home = std::env::var_os("HOME")?;
        if !Path::new(&home).join("coding").join(project).is_file() {
            println!("skipped: {project} is missing");
            return None;
        }
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards").join(board);
        control::keep_apart();
        let hands = Self(Desk::new(Keep::Here, None));
        hands.ask("load", &json!({ "board": file, "paused": true, "name": format!("hands-{board}-{}", std::process::id()) }));
        Some(hands)
    }
    fn ask(&self, command: &str, given: &Value) -> Value {
        let answer = self.0.call(command, given.as_object().unwrap().clone());
        answer.unwrap_or_else(|error| panic!("{command} {given}: {error}"))
    }
    fn part(&self, command: &str, part: &str) -> Value {
        self.ask(command, &json!({ "part": part }))
    }
    fn run(&self, seconds: f64) {
        self.ask("run", &json!({ "seconds": seconds }));
    }
    fn volts(&self, net: &str) -> f64 {
        self.ask("measure", &json!({ "at": net }))["volts"].as_f64().unwrap_or(0.0)
    }
    fn state(&self, processor: &str) -> String {
        self.ask("state", &json!({}))["processors"][processor]["state"].as_str().unwrap_or_default().to_owned()
    }
    fn led(&self, led: &str) -> String {
        self.ask("state", &json!({}))["leds"][led].as_str().unwrap_or_default().to_owned()
    }
    fn usb_devices(&self) -> usize {
        self.ask("usb", &json!({}))["devices"].as_array().map_or(0, Vec::len)
    }
}

/// `was` and `is` of something that changed.
fn moved(change: &Value) -> (Value, Value) {
    (change["was"].clone(), change["is"].clone())
}

#[test]
fn ultisense() {
    let Some(hands) = Hands::on("ultisense", "ultisense/Ultisense.kicad_sch") else { return };
    hands.run(3.0);
    assert_eq!((hands.state("U1").as_str(), hands.usb_devices()), ("running", 1));

    // the button at the enable pin holds the chip in reset, and it boots again afterwards
    let pressed = hands.part("press", "SW3");
    assert_eq!(pressed["while_pressed"]["processors"]["U1"]["is"]["state"], "held in reset", "{pressed}");
    assert!(pressed["after_release"]["printed"].to_string().contains("entry 0x"), "the ROM speaks: {pressed}");
    assert_eq!(hands.state("U1"), "running");
    // that was a finger, not a mistake of the board
    let about = hands.ask("findings", &json!({ "about": "U1" }));
    let silent = |f: &Value| f["kind"] == "silent" && f["severity"] != "info";
    assert!(!about["findings"].as_array().unwrap().iter().any(silent), "{about}");

    // BOOT held while RESET is pressed: the ROM waits for a download
    hands.part("hold", "SW2");
    hands.part("press", "SW3");
    assert_eq!(hands.state("U1"), "waiting for a download");
    hands.part("release", "SW2");
    hands.part("press", "SW3");
    assert_eq!(hands.state("U1"), "running");

    // the cell lasts as long as its charge allows at this rate: 1000 mAh, 60 % full
    hands.part("unplug", "J1");
    let power = hands.ask("consumption", &json!({}));
    let (amps, hours) = (&power["supplies"][0]["amps"], &power["hours_of_battery_at_most"]["BAT1"]);
    let expected = 0.6 / amps.as_f64().unwrap();
    assert!((hours.as_f64().unwrap() / expected - 1.0).abs() < 0.05, "{expected}: {power}");
    hands.part("plug", "J1");

    // on the battery alone it goes on, but no computer sees it
    hands.run(1.0);
    assert_eq!(hands.usb_devices(), 1);
    hands.part("unplug", "J1");
    assert_eq!((hands.state("U1").as_str(), hands.usb_devices()), ("running", 0));
    assert!(hands.volts("+3V3") > 3.2);
    // with neither it is dark, and comes back with either
    let dark = hands.part("unplug", "BAT1");
    assert_eq!(hands.state("U1"), "no power");
    assert!(dark["changed"]["lost_supply"].as_array().is_some_and(|parts| !parts.is_empty()), "{dark}");
    // the cell brings it back, and with the cable the computer sees it again
    hands.part("plug", "BAT1");
    hands.part("plug", "J1");
    hands.run(2.0);
    assert_eq!((hands.state("U1").as_str(), hands.usb_devices()), ("running", 1));

    // The cable alone is not enough: the charger lets 500 mA through (EN1 high, EN2 low), and the speakers alone take more.
    // The board starts again and again, and the simulation has to say which supply fails.
    hands.part("unplug", "J1");
    hands.part("unplug", "BAT1");
    hands.part("plug", "J1");
    hands.run(1.0);
    let findings = hands.ask("findings", &json!({ "about": "+5V" }));
    let fails = |f: &Value| f["kind"] == "power" && f["severity"] == "error";
    assert!(findings["findings"].as_array().unwrap().iter().any(fails), "{findings}");
}

#[test]
fn mini_air() {
    let Some(hands) = Hands::on("mini-air", "mini-air/PCB/Mini-Air-FC.kicad_sch") else { return };
    hands.run(3.0);
    assert_eq!((hands.state("U4").as_str(), hands.usb_devices()), ("running", 1));

    // the BOOT button does nothing while the firmware runs
    let pressed = hands.part("press", "SW2");
    let (was, is) = moved(&pressed["while_pressed"]["volts"]["/BOOT0"]);
    assert!(was.as_f64().unwrap() < 0.3 && is.as_f64().unwrap() > 3.0, "{pressed}");
    assert_eq!(pressed["after_release"], "as before");

    // it flies on when the cable is pulled, and is dark without the battery too
    hands.part("unplug", "U9");
    assert_eq!((hands.state("U4").as_str(), hands.usb_devices()), ("running", 0));
    hands.part("unplug", "J1");
    assert_eq!(hands.state("U4"), "no power");
    // held while the cable goes in, the button keeps the firmware from starting
    hands.part("hold", "SW2");
    hands.part("plug", "USB1");
    assert_ne!(hands.state("U4"), "running");
    hands.part("release", "SW2");
    hands.part("unplug", "USB1");
    hands.part("plug", "USB1");
    hands.run(3.0);
    assert_eq!((hands.state("U4").as_str(), hands.usb_devices()), ("running", 1));
}

#[test]
fn icey() {
    let Some(hands) = Hands::on("icey", "icey/PCB/Icey.kicad_sch") else { return };
    hands.run(0.5);
    assert_eq!(hands.state("U2"), "configured");
    assert!(hands.usb_devices() >= 1);

    let pressed = hands.part("press", "SW2");
    let (was, is) = moved(&pressed["while_pressed"]["volts"]["/BUTTON"]);
    assert!(was.as_f64().unwrap() > 3.0 && is.as_f64().unwrap() < 0.1, "{pressed}");
    // what the real board did, says firmware/README.md of the project: CDONE falls, LED2 lights up, and the FPGA stays blank
    assert_eq!(hands.led("LED2"), "off");
    hands.part("press", "SW3");
    assert_ne!(hands.state("U2"), "configured");
    assert!(hands.led("LED2") != "off" && hands.volts("U2.CDONE") < 0.5);

    // USB is its only supply
    hands.part("unplug", "USB2");
    assert_eq!((hands.state("U2").as_str(), hands.usb_devices()), ("no power", 0));
    hands.part("plug", "USB2");
    hands.run(0.5);
    assert!(hands.volts("+3V3") > 3.2 && hands.usb_devices() >= 1);
    assert_ne!(hands.state("U2"), "configured", "its design was in the FPGA only, and is gone");
}
