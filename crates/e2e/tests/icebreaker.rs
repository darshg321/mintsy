//! iCEBreaker, a board of other people, with the makers' own example designs and with iceprog, the tool they tell people to use.
//! `tools/fetch-board.sh icebreaker` and `tools/build-icebreaker.sh` get what these tests need.
#![allow(clippy::unwrap_used)]
use e2e::icey::printed;
use e2e::{Session, board, exec, is_here, missing};
use serde_json::json;
use std::path::PathBuf;
use std::process::Command;

/// One of the makers' designs, built.
fn design(name: &str) -> Option<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let file = root.join(format!(".ref/firmware/icebreaker/{name}.bin"));
    if !file.is_file() {
        missing(file.display());
        return None;
    }
    file.canonicalize().ok()
}

/// `blink_count_shift.v`: LEDR_N and LEDG_N show the number of pressed buttons in binary, red the upper digit; the button on the
/// board is one of four, the others sit on a Pmod that can be broken off.
#[test]
fn the_design_in_the_flash_starts_and_sees_the_button() {
    if !is_here("icebreaker") || design("blink_count_shift").is_none() {
        return;
    }
    let session = Session::load(&board("icebreaker"), &[]);
    session.run(0.3);
    assert_eq!(session.processor("U6"), "configured");
    // D3 is on when the FPGA has its design. The values of these LEDs are BLU, GRN and RED
    assert_eq!((session.led("D3").as_str(), session.led("D4").as_str(), session.led("D5").as_str()), ("blue", "off", "off"));
    session.ask("hold", &json!({ "part": "SW1" }));
    session.run(0.01);
    assert_eq!((session.led("D4").as_str(), session.led("D5").as_str()), ("green", "off"), "one button");
    session.ask("release", &json!({ "part": "SW1" }));
    session.run(0.01);
    assert_eq!(session.led("D4"), "off");
}

/// iceprog writes the flash through the FT2232H, reads it back, and lets the FPGA start from it. It keeps its clock and data pins as
/// outputs while the FPGA starts (`set_cs_creset` in its source has the direction 0x03), so that both drive the same wires for a
/// moment. That finding is true, real boards just survive it.
#[test]
fn iceprog_writes_the_flash() {
    let Some(mirror) = design("pll_uart_mirror").filter(|_| is_here("icebreaker")) else { return };
    if Command::new("iceprog").arg("--help").output().is_err() {
        return missing("iceprog");
    }
    let icebreaker = board("icebreaker");
    let iceprog = |words: &[&str]| {
        let result =
            exec(&icebreaker, true, &[&["iceprog"], words].concat().iter().map(|word| (*word).to_owned()).collect::<Vec<_>>());
        assert_eq!(result["exit_code"], 0, "{result}");
        result
    };
    // W25Q128JV datasheet, section 8.1: Winbond is EF, and 40 18 the version with 128 Mbit
    let answer = iceprog(&["-t"]);
    assert!(printed(&answer).contains("flash ID: 0xEF 0x40 0x18"), "{answer}");
    let written = iceprog(&[mirror.to_str().unwrap()]);
    assert!(printed(&written).contains("VERIFY OK") && printed(&written).contains("cdone: high"), "{written}");
    assert_eq!(written["state"]["processors"]["U6"]["state"], "configured", "{written}");
}

/// `pll_uart_mirror.v` sends back what it hears at 115200 baud, on a clock made by the PLL from the 12 MHz module. It has no buffer, so
/// of characters without a gap it loses one now and then. Which one was found out with Icarus Verilog and the same source: the
/// "a" of "iCEBreaker", at a bit time of 8680.6 ns.
#[test]
fn a_design_answers_over_the_second_channel_of_the_usb_chip() {
    let Some(mirror) = design("pll_uart_mirror").filter(|_| is_here("icebreaker")) else { return };
    let session = Session::load(&board("icebreaker"), &[]);
    session.ask("program", &json!({ "processor": "U6", "file": mirror, "into": "U5" }));
    session.run(0.3);
    assert_eq!(session.processor("U6"), "configured");
    session.ask("serial write", &json!({ "text": "hello iCEBreaker", "port": "channel B" }));
    let heard = session.ask("serial read", &json!({ "until": "ker\n", "seconds": 2, "port": "channel B" }));
    assert_eq!(heard["text"], "hello iCEBreker\n", "{heard}");
}

/// The board works on thousands of desks, so nothing may be called broken here.
#[test]
fn a_good_board_is_called_good() {
    if !is_here("icebreaker") {
        return;
    }
    let session = Session::load(&board("icebreaker"), &[]);
    session.run(1.0);
    let findings = session.ask("findings", &json!({ "all": true }));
    let bad = |finding: &&serde_json::Value| finding["severity"] == "error";
    let bad: Vec<_> = findings["findings"].as_array().unwrap().iter().filter(bad).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}
