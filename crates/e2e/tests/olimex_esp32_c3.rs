//! Olimex's ESP32-C3-DevKit-Lipo, a board of other people, with the release of MicroPython: what somebody types at its prompt over USB
//! reaches the pins, and esptool talks to the chip. `tools/fetch-board.sh olimex-esp32-c3` and `tools/fetch-olimex-esp32-c3.sh`
//! get what these tests need.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board};
use serde_json::json;

fn on(faults: &[&str]) -> Option<Session> {
    e2e::is_here("olimex-esp32-c3").then(|| Session::load(&board("olimex-esp32-c3"), faults))
}

/// Types a line at the prompt and returns what comes back within a third of a second, the echo included.
fn enter(session: &Session, line: &str) -> String {
    session.ask("serial write", &json!({ "text": line }));
    session.run(0.3);
    heard(session)
}
fn heard(session: &Session) -> String {
    session.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned()
}

#[test]
fn the_prompt_moves_the_pins() {
    let Some(session) = on(&[]) else { return };
    session.run(2.0);
    // the port of the computer opens when it finds the device, which may be after the greeting
    let greeting = format!("{}{}", heard(&session), enter(&session, "import sys; print(sys.implementation)"));
    assert!(greeting.contains("ESP32C3 module with ESP32-C3"), "{greeting}");
    assert!((session.volts("+3.3V") - 3.3).abs() < 0.1, "{}", session.volts("+3.3V"));

    // the LED hangs between 3.3 V and GPIO8
    enter(&session, "from machine import Pin, ADC; led = Pin(8, Pin.OUT); led.value(0)");
    assert_eq!(session.led("LED1"), "green");
    enter(&session, "led.value(1)");
    assert_eq!(session.led("LED1"), "off");

    let button = "button = Pin(9, Pin.IN); print('button', button.value())";
    assert!(enter(&session, button).contains("\nbutton 1"));
    session.ask("hold", &json!({ "part": "BUT1" }));
    assert!(enter(&session, "print('button', button.value())").contains("\nbutton 0"));
    session.ask("release", &json!({ "part": "BUT1" }));
}

/// Nothing is wired to the I2C bus: a scan finds nobody, and that takes the time of 112 addresses at 100 kHz.
#[test]
fn nobody_answers_on_the_empty_bus() {
    let Some(session) = on(&[]) else { return };
    session.run(2.0);
    heard(&session);
    let scan = "from machine import I2C, Pin; bus = I2C(0, scl=Pin(3), sda=Pin(7), freq=100000); print('found', bus.scan())";
    let text = enter(&session, scan);
    assert!(text.contains("\nfound []"), "{text}");
}

/// The button of the board is the boot button: held while the board gets power, the chip waits for a download.
#[test]
fn the_boot_button_asks_for_a_download() {
    let Some(session) = on(&[]) else { return };
    session.ask("hold", &json!({ "part": "BUT1" }));
    session.run(1.0);
    assert_eq!(session.processor("U3"), "waiting for a download");
    assert!(session.has_finding("program", "U3"));
}
