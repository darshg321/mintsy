//! A programming tool whose pins do not fit the board.
use crate::bench::{Bench, MS, part};
use board::PartSpec;
use serde_json::json;

/// A flash on the pads of the shifter, selected by the net `select`.
fn bus(select: &str) -> Vec<PartSpec> {
    let pins = [("VCC", "VCC"), ("GND", "GND"), ("CS", select), ("CLK", "ADBUS0"), ("DI", "ADBUS1"), ("DO", "ADBUS2")];
    let pull_up = [("1", select), ("2", "VCC")];
    vec![part("U4", "W25Q128", &json!({}), &pins), part("R9", "Resistor", &json!({ "ohms": 10e3 }), &pull_up)]
}
/// Asks the flash for its number as a tool does that has the select line on this pad of the data bus and a second
/// output on ADBUS7. What it reads, and the finding.
fn ask(extra: Vec<PartSpec>, pad: u8) -> (Vec<u8>, Option<String>) {
    let mut bench = Bench::configured(&[("ADBUS7", "")], extra);
    bench.wait(20 * MS); // the flash starts up
    bench.mpsse(4);
    let outputs = 0x83 | 1 << pad;
    let mut set = |low: u8| bench.write(1, &[0x80, low, outputs]);
    set(0x80 | 1 << pad);
    set(0x80);
    let id = bench.exchange(&[&[0x11, 0, 0, 0x9F][..], &[0x20, 2, 0, 0x20, 1, 0]].concat(), 5);
    let findings = bench.fabric.findings();
    (id[..3].to_vec(), findings.iter().find(|f| f.code == "programmer-pins").map(|f| f.message.clone()))
}

#[test]
fn a_tool_with_other_pins_is_told_so() {
    let (id, message) = ask(bus("ADBUS3"), 4);
    assert_eq!(id, [0xFF; 3], "the flash is not selected");
    let message = message.expect("a finding");
    let pad = |bit: usize| format!("U6 pin {} (ADBUS{bit})", bit + 1);
    assert!(message.contains(&format!("U4 pin 3 (CS) is on {}, which the program leaves alone", pad(3))), "{message}");
    assert!(message.contains(&format!("Instead it drives {}, which is on MCU pin", pad(4))), "{message}");
    assert!(message.contains(&format!("{}, which leads to no chip.", pad(7))), "{message}");
    let (_, message) = ask(bus("ELSEWHERE"), 4);
    assert!(message.is_some_and(|text| text.contains("U4 pin 3 (CS) is not connected to U6 at all")));
}

#[test]
fn a_tool_that_fits_is_left_in_peace() {
    assert_eq!(ask(bus("ADBUS3"), 3), (vec![0xEF, 0x40, 0x18], None));
    // selected for good (such a flash wants to see its select line fall once, but that is no matter of pins)
    let mut tied = bus("GND");
    tied.pop();
    assert_eq!(ask(tied, 4).1, None);
    // no SPI chip on these pads, as with a JTAG tool
    assert_eq!(ask(vec![], 4).1, None);
}
