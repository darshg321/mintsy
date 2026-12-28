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
    // the blue LED is on when the FPGA has its design
    assert_eq!((session.led("D3").as_str(), session.led("D4").as_str(), session.led("D5").as_str()), ("on", "off", "off"));
    session.ask("hold", &json!({ "part": "SW1" }));
    session.run(0.01);
    assert_eq!((session.led("D4").as_str(), session.led("D5").as_str()), ("on", "off"), "one button");
    session.ask("release", &json!({ "part": "SW1" }));
    session.run(0.01);
    assert_eq!(session.led("D4"), "off");
}

/// iceprog writes the flash through the FT2232H, reads it back, and lets the FPGA start from it.
#[test]
fn iceprog_writes_the_flash() {
    let Some(mirror) = design("pll_uart_mirror").filter(|_| is_here("icebreaker")) else { return };
    if Command::new("iceprog").arg("--help").output().is_err() {
        return missing("iceprog");
    }
    let program = ["iceprog", mirror.to_str().unwrap()].map(str::to_owned);
    let result = exec(&board("icebreaker"), true, &program);
    let text = printed(&result);
    // W25Q128JV datasheet, table 8.1: manufacturer EF, device 7018 for the -IM and -JM versions, 4018 for -IQ and -JQ
    assert!(text.contains("flash ID: 0xEF"), "{result}");
    assert!(text.contains("VERIFY OK") && text.contains("cdone: high") && result["exit_code"] == 0, "{result}");
    assert_eq!(result["state"]["processors"]["U6"]["state"], "configured", "{result}");
}

/// `pll_uart_mirror.v` sends back what it hears at 115200 baud, on a clock made by the PLL of the 12 MHz module.
#[test]
fn a_design_answers_over_the_second_channel_of_the_usb_chip() {
    let Some(mirror) = design("pll_uart_mirror").filter(|_| is_here("icebreaker")) else { return };
    let session = Session::load(&board("icebreaker"), &[]);
    session.ask("program", &json!({ "processor": "U6", "file": mirror, "into": "U5" }));
    session.run(0.3);
    assert_eq!(session.processor("U6"), "configured");
    session.ask("serial write", &json!({ "text": "hello iCEBreaker", "baud": 115_200 }));
    let heard = session.ask("serial read", &json!({ "until": "iCEBreaker", "seconds": 2 }));
    assert!(heard["found"] == true && heard["text"].as_str().unwrap().contains("hello iCEBreaker"), "{heard}");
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
