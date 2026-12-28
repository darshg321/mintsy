use crate::bench::{ICEPROG, OTHER, bitstream, board, models, part, power, spec, state};
use board::{Level, Program};
use machine::Machine;
use serde_json::json;
use std::collections::BTreeMap;
use usb::{Pins, Programmer};

fn names(lines: [&str; 3]) -> BTreeMap<String, String> {
    let names = ["cs", "creset", "cdone"].into_iter().zip(lines);
    names.map(|(line, pad)| (line.to_owned(), pad.to_owned())).collect()
}
fn pins(lines: [&str; 3]) -> Pins {
    Pins::from_names(&names(lines)).expect("pins")
}

#[test]
fn an_fpga_gets_its_bitstream() {
    assert_eq!(pins(ICEPROG), Pins::default(), "what iceprog uses");
    let data = bitstream(104_090);
    for lines in [ICEPROG, OTHER] {
        let mut fabric = board(lines, data.len(), vec![]);
        let mut tool = Programmer::open(&mut fabric, "U6", pins(lines), 6_000_000).expect("opens");
        tool.load(&data).expect("loads");
        tool.close().expect("closes");
        // the reset first, then the select line; both low when the reset ends; 8 clocks with the select line high
        let log = state(&fabric, "U2");
        let steps: Vec<(u64, &str)> =
            log.as_array().expect("log").iter().map(|e| (e[0].as_u64().unwrap_or(0), e[1].as_str().unwrap_or(""))).collect();
        let names: Vec<&str> = steps.iter().map(|step| step.1).collect();
        let tail = ["creset 0", "cs 0", "creset 1", "cs 1", "cs 0", "104090 bytes", "cs 1"];
        assert_eq!(names[names.len() - 7..], tail, "{names:?}");
        let times: Vec<u64> = steps[steps.len() - 7..].iter().map(|step| step.0).collect();
        assert!(times[2] - times[1] >= 1000 && times[3] - times[2] >= 1200, "an UP5K needs 1.2 ms: {times:?}");
        // 6 MHz (30 MHz / 5): 104090 bytes take 139 ms
        assert!((138_000..160_000).contains(&(times[5] - times[4])), "{times:?}");
        assert_eq!(fabric.contents("U2").map(|got| got == &data), Some(true));
        // the design runs on when the tool is gone
        let done = fabric.pin_of(fabric.processors()[0], lines[2]).expect("pin");
        assert_eq!(fabric.level(done), Level::High);
    }
}

/// An FPGA whose lines are somewhere else is never reset, which is what stock `iceprog` does on such a board.
#[test]
fn the_wrong_pins_are_noticed() {
    let data = bitstream(1000);
    let mut fabric = board(["ADBUS4", "ADBUS5", "ADBUS6"], data.len(), vec![]);
    let mut tool = Programmer::open(&mut fabric, "U6", Pins::default(), 6_000_000).expect("opens");
    let error = tool.load(&data).expect_err("CDONE cannot rise");
    assert!(error.contains("CDONE stays low"), "{error}");
    let log = state(&fabric, "U2").to_string();
    assert!(!log.contains("creset 0"), "{log}");

    let names = |cs: &str, creset: &str| {
        let names = [("cs", cs), ("creset", creset)].map(|(line, pad)| (line.to_owned(), pad.to_owned()));
        Pins::from_names(&names.into_iter().collect()).err().unwrap_or_default()
    };
    assert!(names("ADBUS1", "ADBUS7").contains("ADBUS3 to ADBUS7"));
    assert!(names("ADBUS3", "BDBUS4").contains("same channel"));
    assert!(names("ADBUS7", "ADBUS7").contains("same pad"));
    assert!(names("D3", "ADBUS7").contains("cs cannot be on D3"));
}

#[test]
fn a_flash_is_written_and_compared() {
    let mut fabric = board(OTHER, 0, vec![]);
    let mut tool = Programmer::open(&mut fabric, "U6", pins(OTHER), 15_000_000).expect("opens");
    assert_eq!(tool.flash_id(), Ok([0xEF, 0x40, 0x18]));
    let data = bitstream(70_000);
    tool.write_flash(0x1_0080, &data).expect("writes");
    tool.close().expect("closes");
    let memory = fabric.contents("U4").expect("memory");
    assert_eq!(memory[0x1_0080..0x1_0080 + 70_000], data);
    assert!(memory[..0x1_0000].iter().all(|byte| *byte == 0xFF) && memory[0x1_0000..0x1_0080].iter().all(|byte| *byte == 0xFF));
}

#[test]
fn a_chip_without_the_engine() {
    let host = [("VBUS", "VBUS2"), ("DP", "DP2"), ("DM", "DM2"), ("GND", "GND")];
    let mut second = part("PC2", "UsbHost", &json!({}), &host);
    second.external = true;
    linked::register();
    let library = library::Library::built_in().expect("library");
    let entry = library.entry("ft232r").expect("entry");
    let pads = [("VREGIN", "VCC"), ("VCCIO", "VCC"), ("GND", "GND"), ("DP", "DP2"), ("DM", "DM2"), ("DBUS0", "D0")];
    let chip = part("U9", "Ftdi", &serde_json::Value::Object(entry.defaults()), &pads);
    let mut fabric = board(ICEPROG, 0, vec![second, chip]);
    let error = Programmer::open(&mut fabric, "U9", Pins::default(), 6_000_000).err().unwrap_or_default();
    assert!(error.contains("channel A of U9 has no MPSSE"), "{error}");
    let error = Programmer::open(&mut fabric, "U4", Pins::default(), 6_000_000).err().unwrap_or_default();
    assert!(error.contains("not on the bus"), "{error}");
}

/// `[program.U2]` with `over = "U6"`: the board file alone gets a bitstream into the FPGA.
#[test]
fn a_board_file_loads_a_bitstream_through_a_usb_chip() {
    let data = bitstream(104_090);
    let file = std::env::temp_dir().join(format!("boardsim-over-{}.bin", std::process::id()));
    std::fs::write(&file, &data).expect("writes");
    let program =
        |pins| Program { processor: "U2".into(), file: file.clone(), over: Some("U6".into()), pins, ..Program::default() };
    // with the pins of the board, and with those of iceprog, which are not connected to the FPGA here
    let mut results = Vec::new();
    for pins in [names(OTHER), BTreeMap::new()] {
        let mut machine = Machine::new(&spec(OTHER, data.len(), vec![]), models, &[program(pins)]).expect("machine");
        power(machine.board());
        usb::load_programs(&mut machine);
        let missing = machine.board().findings().iter().find(|f| f.kind == board::Kind::Program).map(|f| f.message.clone());
        let done = machine.board().processors()[0];
        let done = machine.board().pin_of(done, OTHER[2]).expect("pin");
        results.push((
            machine.board().level(done),
            missing.is_some_and(|text| text.contains("CDONE is high while the FPGA is in reset")),
        ));
        assert!(machine.now() < 1_000_000_000, "{}", machine.now());
    }
    std::fs::remove_file(&file).expect("removes");
    assert_eq!(results, [(Level::High, false), (Level::Low, true)]);
}
