//! Hands on real boards that run their own firmware: buttons are pressed, cables and batteries pulled out and put back. All of it
//! goes through the commands, as the command line, an agent and the page do it.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board};
use serde_json::{Value, json};

/// Switches a board on, or says what of it is not on this computer.
fn on(name: &str) -> Option<Session> {
    e2e::is_here(name).then(|| Session::load(&board(name), &[]))
}

/// Whether something is said to be silent as if the board was to blame.
fn is_blamed(hands: &Session) -> bool {
    let findings = hands.ask("findings", &json!({ "all": true }));
    findings["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "silent" && f["severity"] != "info")
}

/// `was` and `is` of something that changed.
fn moved(change: &Value) -> (Value, Value) {
    (change["was"].clone(), change["is"].clone())
}

/// A finger may be on a button already when the board starts. One that was put there twice has left it when it comes up.
#[test]
fn a_button_that_is_held_from_the_start() {
    let Some(hands) = on("demo") else { return };
    let hold = || hands.ask("hold", &json!({ "part": "SW3", "react": 0 }));
    hold();
    hands.ask("reset", &json!({}));
    hold();
    hands.run(0.5);
    assert_eq!(hands.processor("U1"), "held in reset");
    assert!(!is_blamed(&hands), "somebody holds its reset button");
    hands.part("release", "SW3");
    hands.run(0.1);
    // now it is the board
    hands.ask("fault", &json!({ "fault": "short /RESET GND" }));
    hands.run(0.5);
    assert!(is_blamed(&hands), "nobody holds it any more");
}

#[test]
fn ultisense() {
    let Some(hands) = on("ultisense") else { return };
    hands.run(3.0);
    assert_eq!((hands.processor("U1").as_str(), hands.usb_devices()), ("running", 1));

    // the button at the enable pin holds the chip in reset, and it boots again afterwards
    let pressed = hands.part("press", "SW3");
    assert_eq!(pressed["while_pressed"]["processors"]["U1"]["is"]["state"], "held in reset", "{pressed}");
    assert!(pressed["after_release"]["printed"].to_string().contains("entry 0x"), "the ROM speaks: {pressed}");
    assert_eq!(hands.processor("U1"), "running");
    assert!(!is_blamed(&hands), "that was a finger, not a mistake of the board");

    // BOOT held while RESET is pressed: the ROM waits for a download
    hands.part("hold", "SW2");
    hands.part("press", "SW3");
    assert_eq!(hands.processor("U1"), "waiting for a download");
    hands.part("release", "SW2");
    hands.part("press", "SW3");
    assert_eq!(hands.processor("U1"), "running");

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
    assert_eq!((hands.processor("U1").as_str(), hands.usb_devices()), ("running", 0));
    assert!(hands.volts("+3V3") > 3.2);
    // with neither it is dark, and comes back with either
    let dark = hands.part("unplug", "BAT1");
    assert_eq!(hands.processor("U1"), "no power");
    assert!(dark["changed"]["lost_supply"].as_array().is_some_and(|parts| !parts.is_empty()), "{dark}");
    // the cell brings it back, and with the cable the computer sees it again
    hands.part("plug", "BAT1");
    hands.part("plug", "J1");
    hands.run(2.0);
    assert_eq!((hands.processor("U1").as_str(), hands.usb_devices()), ("running", 1));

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
    let Some(hands) = on("mini-air") else { return };
    hands.run(3.0);
    assert_eq!((hands.processor("U4").as_str(), hands.usb_devices()), ("running", 1));

    // the BOOT button does nothing while the firmware runs
    let pressed = hands.part("press", "SW2");
    let (was, is) = moved(&pressed["while_pressed"]["volts"]["/BOOT0"]);
    assert!(was.as_f64().unwrap() < 0.3 && is.as_f64().unwrap() > 3.0, "{pressed}");
    assert_eq!(pressed["after_release"], "as before");

    // it flies on when the cable is pulled, and is dark without the battery too
    hands.part("unplug", "U9");
    assert_eq!((hands.processor("U4").as_str(), hands.usb_devices()), ("running", 0));
    hands.part("unplug", "J1");
    assert_eq!(hands.processor("U4"), "no power");
    // held while the cable goes in, the button keeps the firmware from starting
    hands.part("hold", "SW2");
    hands.part("plug", "USB1");
    assert_ne!(hands.processor("U4"), "running");
    hands.part("release", "SW2");
    hands.part("unplug", "USB1");
    hands.part("plug", "USB1");
    hands.run(3.0);
    assert_eq!((hands.processor("U4").as_str(), hands.usb_devices()), ("running", 1));
}

#[test]
fn icey() {
    let Some(hands) = on("icey") else { return };
    hands.run(0.5);
    assert_eq!(hands.processor("U2"), "configured");
    assert!(hands.usb_devices() >= 1);

    let pressed = hands.part("press", "SW2");
    let (was, is) = moved(&pressed["while_pressed"]["volts"]["/BUTTON"]);
    assert!(was.as_f64().unwrap() > 3.0 && is.as_f64().unwrap() < 0.1, "{pressed}");
    // what the real board did, says firmware/README.md of the project: CDONE falls, LED2 lights up, and the FPGA stays blank
    assert_eq!(hands.led("LED2"), "off");
    hands.part("press", "SW3");
    assert_ne!(hands.processor("U2"), "configured");
    assert!(hands.led("LED2") != "off" && hands.volts("U2.CDONE") < 0.5);

    // USB is its only supply
    hands.part("unplug", "USB2");
    assert_eq!((hands.processor("U2").as_str(), hands.usb_devices()), ("no power", 0));
    hands.part("plug", "USB2");
    hands.run(0.5);
    assert!(hands.volts("+3V3") > 3.2 && hands.usb_devices() >= 1);
    assert_ne!(hands.processor("U2"), "configured", "its design was in the FPGA only, and is gone");
}

/// An encoder with a button is one part on the board and two for a hand: something to turn and something to press.
#[test]
fn a_knob_without_ends_turns_by_clicks() {
    let nets = [("/A", "A"), ("/B", "B"), ("GND", "C"), ("/PUSH", "S1"), ("/OTHER", "S2")];
    let net = |(net, pin): (&str, &str)| {
        format!("(net (name \"{net}\") (node (ref \"SW1\") (pin \"{pin}\") (pinfunction \"{pin}\") (pintype \"passive\")))")
    };
    let symbol = "(libsource (lib \"Device\") (part \"RotaryEncoder_Switch\"))";
    let parts = format!("(comp (ref \"SW1\") (value \"PEC11R\") {symbol})");
    let file = e2e::scratch().join(format!("knob-{}.net", std::process::id()));
    let nets: String = nets.into_iter().map(net).collect();
    std::fs::write(&file, format!("(export (version \"E\") (components {parts}) (nets {nets}))")).unwrap();
    let hands = Session::load(&file, &[]);
    std::fs::remove_file(&file).unwrap();
    let is = |part: &str| {
        let controls = hands.ask("controls", &json!({}));
        controls["controls"].as_array().unwrap().iter().find(|control| control["part"] == part).unwrap()["is"].clone()
    };
    assert_eq!((is("SW1/1"), is("SW1/2")), (json!("dial"), json!("button")));
    let turned = hands.ask("switch", &json!({ "part": "SW1", "position": -3 }));
    assert_eq!((&turned["switch"], &turned["position"]), (&json!("SW1/1"), &json!(-3)), "{turned}");
    assert_eq!(hands.ask("switch", &json!({ "part": "SW1" }))["position"], -2, "one click to the right");
    assert_eq!(hands.part("press", "SW1")["pressed"], "SW1/2");
    assert!(hands.attempt("switch", &json!({ "part": "SW1", "position": 0.5 })).unwrap_err().contains("clicks"));
}
