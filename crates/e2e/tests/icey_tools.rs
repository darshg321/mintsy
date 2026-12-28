//! Icey with the tools and test scripts of its own project, unmodified. What each has to show is what the real board did:
//! "Evidence on hardware" in `firmware/README.md` of the project.
#![allow(clippy::unwrap_used)]
use e2e::icey::{printed, project, with_design};
use e2e::{Session, board, exec};
use serde_json::json;
use std::process::Command;

#[test]
fn the_projects_tool_fills_the_fpga() {
    let Some(project) = project() else { return };
    let Some(blink) = project.build("blink") else { return };
    let result = exec(&board("icey"), true, &project.tool(&["tools/iceyprog.py", "sram", blink.to_str().unwrap()]));
    assert!(printed(&result).contains("CDONE = 1 -> configured") && result["exit_code"] == 0, "{result}");
    let state = &result["state"];
    assert_eq!((&state["processors"]["U2"]["state"], &state["leds"]["LED2"]), (&json!("configured"), &json!("off")), "{state}");

    // LED1 blinks and the RGB LED goes through its colours
    // another design takes the way of the one in the board file, over U6
    let session = Session::load(&board("icey"), &[]);
    session.ask("program", &json!({ "processor": "U2", "file": blink }));
    let (mut first, mut colours) = (Vec::new(), Vec::new());
    for _ in 0..60 {
        session.ask("run", &json!({ "seconds": 0.05 }));
        let leds = session.state()["leds"].take();
        for (seen, now) in [(&mut first, &leds["LED1"]), (&mut colours, &leds["LED4"])] {
            if !seen.contains(now) {
                seen.push(now.clone());
            }
        }
    }
    assert_eq!(first.len(), 2, "LED1: {first:?}");
    assert!(colours.len() >= 3, "LED4: {colours:?}");
}

#[test]
fn stock_iceprog_does_not_know_this_board() {
    let Some(project) = project() else { return };
    let Some(blink) = project.build("blink") else { return };
    let program = ["iceprog", "-S", blink.to_str().unwrap()].map(str::to_owned);
    if Command::new("iceprog").arg("--help").output().is_err() {
        return println!("skipped: iceprog is missing");
    }
    let result = exec(&board("icey"), true, &program);
    assert_ne!(result["state"]["processors"]["U2"]["state"], "configured", "{result}");
    assert_ne!(result["state"]["leds"]["LED2"], "off", "{result}");
}

#[test]
fn the_flash_can_be_written_but_the_fpga_never_boots_from_it() {
    let Some(project) = project() else { return };
    let Some(blink) = project.build("blink") else { return };
    let icey = board("icey");
    assert!(printed(&exec(&icey, true, &project.tool(&["tools/iceyprog.py", "id"]))).contains("ef 40 18"));
    let result = exec(&icey, true, &project.tool(&["tools/iceyprog.py", "flash", blink.to_str().unwrap()]));
    assert!(printed(&result).contains("verify: OK"), "{result}");

    // the same image in the flash from the start: the FPGA asks for it and does not understand the answer
    let boots = |faults: &[&str]| {
        let session = Session::load(&icey, faults);
        session.ask("program", &json!({ "processor": "U2", "file": blink, "into": "U4" }));
        session.ask("run", &json!({ "seconds": 1.0 }));
        (session.state()["processors"]["U2"]["state"] == "configured", session.findings("U2"))
    };
    let (running, findings) = boots(&[]);
    assert!(!running);
    let kinds: Vec<&str> = findings.iter().filter_map(|f| f["kind"].as_str()).collect();
    assert!(kinds.iter().any(|kind| ["signal", "silent", "program"].contains(kind)), "nothing is said about U2: {findings:?}");
    // the board is right in everything else: with the two data lines exchanged it boots
    assert!(boots(&["swap U4.5 U4.2"]).0);
}

#[test]
fn a_design_talks_to_the_computer() {
    let Some(project) = project() else { return };
    let Some(uart) = project.build("uart_flash") else { return };
    let result = exec(&with_design("uart", &uart), false, &project.tool(&["examples/uart_flash/test.py"]));
    for wanted in ["b'hello world'", "button   : b'1'"] {
        assert!(printed(&result).contains(wanted), "{wanted}: {result}");
    }
}

/// The serial side of the USB chip rests on the wires of the flash, and gives way to the FPGA.
#[test]
fn a_design_reads_the_flash_beside_the_usb_chip() {
    let Some(project) = project() else { return };
    let Some(uart) = project.build("uart_flash") else { return };
    let result = exec(&with_design("uart-id", &uart), false, &project.tool(&["examples/uart_flash/test.py"]));
    assert!(printed(&result).contains("ef 40 18 (expect ef 40 18)"), "{result}");
}

/// A bitstream goes into the flash over USB, then the FPGA reads it with one data line and with four. README: "quad read matches
/// single read", 5.97 against 1.50 MB/s. An empty flash would pass the comparison too, so its first bytes count.
#[test]
fn a_design_reads_from_the_flash_what_the_computer_wrote() {
    let Some(project) = project() else { return };
    let Some(reader) = project.build("flashtest") else { return };
    let step = |words: &[&str]| project.tool(words).join(" ");
    let image = reader.to_str().unwrap();
    let steps = [
        step(&["tools/iceyprog.py", "flash", image]),
        step(&["tools/iceyprog.py", "sram", image]),
        step(&["examples/flashtest/flashtest.py"]),
    ];
    let shell = ["sh".to_owned(), "-c".to_owned(), steps.join(" && ")];
    let result = exec(&with_design("flash", &reader), false, &shell);
    let text = printed(&result);
    for wanted in ["verify: OK", "ef 40 18 (W25Q128JV", "preamble at 0x0: present", "5.97 MB/s", "PASS"] {
        assert!(text.contains(wanted), "{wanted}: {result}");
    }
}

#[test]
fn a_design_finds_the_usb_host_chip() {
    let Some(project) = project() else { return };
    // built anew: the one in the project is older than its source
    let Some(bridge) = project.build("hwtest") else { return };
    let bus = exec(&with_design("bus", &bridge), false, &project.tool(&["examples/hwtest/hwtest.py", "bus"]));
    assert!(printed(&bus).contains("0x13") && !printed(&bus).contains('✘'), "MAX3421E: {bus}");
}

#[test]
fn a_design_uses_the_card() {
    let Some(project) = project() else { return };
    let Some(bridge) = project.build("hwtest") else { return };
    let icey = with_design("card", &bridge);
    for (test, wanted) in [("sd", "FAT32"), ("sdwrite", "✔")] {
        let result = exec(&icey, false, &project.tool(&["examples/hwtest/hwtest.py", test]));
        assert!(printed(&result).contains(wanted) && !printed(&result).contains('✘'), "{test}: {result}");
    }
}

/// "a Keychron C3 Pro (full-speed) enumerated, configured as a boot keyboard, and typed keys arrived correctly on the PC"
#[test]
fn keys_travel_through_the_fpga() {
    let Some((project, bridge)) = project().and_then(|p| p.build("hwtest").map(|design| (p, design))) else { return };
    let session = Session::load(&with_design("keys", &bridge), &[]);
    session.start(&project.tool(&["examples/hwtest/hwtest.py", "usb"]));
    let found = session.hears("Type on the keyboard");
    assert!(found.contains("full-speed") && found.contains("configured: boot keyboard") && !found.contains('✘'), "{found}");
    session.set("KEY1", "type", &json!("Hello, Icey 42!"));
    session.hears("Hello, Icey 42!");
    // the last key goes up before the next one goes down
    session.run(0.1);
    session.set("KEY1", "keys", &json!(["esc"]));
    let end = session.ends();
    assert!(end.contains("✔") && end.contains("15 key presses received"), "{end}");
}

/// The rest of `hwtest.py`: a finger on the buttons, and an eye on the LEDs.
#[test]
fn hands_and_eyes() {
    let Some((project, bridge)) = project().and_then(|p| p.build("hwtest").map(|design| (p, design))) else { return };
    let session = Session::load(&with_design("hands", &bridge), &[]);
    let start = |test: &str| session.start(&project.tool(&["examples/hwtest/hwtest.py", test]));

    // "Each lit alone: RGB0 = red, RGB1 = blue, RGB2 = green"
    start("rgb");
    for (number, colour) in ["red", "blue", "green"].into_iter().enumerate() {
        session.hears(&format!("now lit: RGB{number}"));
        session.run(0.1);
        assert_eq!(session.led("LED4"), colour, "RGB{number}");
    }
    session.ends();

    // "Blinks when BCBUS3 is driven as GPIO"
    start("led3");
    session.hears("blinking");
    session.run(0.25); // look in the middle, not at the change
    let mut seen = Vec::new();
    for _ in 0..6 {
        session.run(0.5);
        seen.push(session.led("LED3") != "off");
    }
    assert!(seen.windows(2).all(|pair| pair[0] != pair[1]), "half a second on, half a second off: {seen:?}");
    session.ends();
    assert_eq!(session.led("LED3"), "off");

    // "Presses and releases detected; LED1 lit while held". It listens for ten seconds by the clock on the wall.
    start("button");
    session.hears("released");
    session.part("hold", "SW2");
    session.hears("PRESSED");
    assert_eq!(session.led("LED1"), "red");
    session.part("release", "SW2");
    session.hears("released");
    assert_eq!(session.led("LED1"), "off");
    session.part("press", "SW2");
    assert!(session.ends().contains("2 press(es) seen"));

    // "Pressed: CDONE 1→0 and LED2 lit (FPGA then stays blank)"
    start("sw3");
    assert!(session.hears("Press SW3").contains("CDONE now = 1"));
    session.part("press", "SW3");
    assert!(session.ends().contains("✔"));
    assert_ne!(session.led("LED2"), "off");
}
