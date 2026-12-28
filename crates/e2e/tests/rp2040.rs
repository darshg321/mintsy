//! A bare RP2040 with its flash chip, a crystal, an LED and a USB cable, as every board with this chip has them. What runs first is the
//! chip's own ROM. With empty flash it shows itself as a disk (2.8.4 of the datasheet), and a program that is dropped there runs.
//!
//! The other tests run real programs, which are not part of BoardSim, and are skipped where these are missing; `.spike/rp2040/README`
//! says where they come from.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Ns, PartSpec, PinSpec, Program};
use machine::Machine;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use usb::{Computer, Trouble, control, find, read, write};

const MS: Ns = 1_000_000;
const SECOND: Ns = 1_000 * MS;

/// Blinks GPIO25, small enough to be the first 256 bytes of the flash, which the ROM loads and starts by itself (2.8.1.3):
/// takes IO_BANK0 and PADS_BANK0 out of reset, sets GPIO25_CTRL to SIO, then writes to GPIO_OUT_XOR after every 100000 rounds of
/// a loop of three cycles. Assembled with GNU as.
const BLINK: [u16; 32] = [
    0x4809, 0x490A, 0x6001, 0x480A, 0x6802, 0x400A, 0x428A, 0xD1FB, 0x4808, 0x2105, 0x6001, 0x4808, 0x2101, 0x0649, 0x6241,
    0x61C1, 0x4A06, 0x3A01, 0xD1FD, 0xE7FA, 0xF000, 0x4000, 0x0120, 0x0000, 0xC008, 0x4000, 0x40CC, 0x4001, 0x0000, 0xD000,
    0x86A0, 0x0001,
];

fn part(reference: &str, model: &str, params: &Value, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    let (reference, model) = (reference.into(), model.into());
    let params = params.as_object().unwrap().clone();
    PartSpec { reference, model, params, pins: pins.iter().map(pin).collect(), ..PartSpec::default() }
}

/// The parts of the minimal design in "Hardware design with RP2040". `flash_select` is the net at the select line of the flash.
fn board(flash_select: &str) -> BoardSpec {
    let chip = [
        ("IOVDD", "3V3"),
        ("USB_VDD", "3V3"),
        ("ADC_AVDD", "3V3"),
        ("VREG_VIN", "3V3"),
        ("VREG_VOUT", "1V1"),
        ("DVDD", "1V1"),
        ("GND", "GND"),
        ("TESTEN", "GND"),
        ("RUN", "RUN"),
        ("XIN", "XIN"),
        ("XOUT", "XOUT"),
        ("USB_DP", "DP"),
        ("USB_DM", "DM"),
        ("QSPI_SS", "SS"),
        ("QSPI_SCLK", "SCK"),
        ("QSPI_SD0", "SD0"),
        ("QSPI_SD1", "SD1"),
        ("QSPI_SD2", "SD2"),
        ("QSPI_SD3", "SD3"),
        ("GPIO0", "TX"),
        ("GPIO1", "RX"),
        ("GPIO25", "LED"),
    ];
    let flash = [
        ("VCC", "3V3"),
        ("GND", "GND"),
        ("CS", flash_select),
        ("CLK", "SCK"),
        ("DI", "SD0"),
        ("DO", "SD1"),
        ("WP", "SD2"),
        ("HOLD", "SD3"),
    ];
    let parts = vec![
        part("U1", "RP2040", &json!({ "run_ma": 9.0, "sleep_ma": 0.39, "dormant_ma": 0.18 }), &chip),
        part("U2", "W25Q128", &json!({ "capacity_kb": 2048 }), &flash),
        part("U3", "Ldo", &json!({ "volts": 3.3, "vin_max": 6.0 }), &[("IN", "VBUS"), ("OUT", "3V3"), ("GND", "GND")]),
        part("Y1", "Crystal", &json!({ "hz": 12e6 }), &[("OSC1", "XIN"), ("OSC2", "XTAL")]),
        part("R3", "Resistor", &json!({ "ohms": 1000 }), &[("1", "XTAL"), ("2", "XOUT")]),
        part("D1", "Led", &json!({ "vf": 1.9 }), &[("A", "LED"), ("K", "CATHODE")]),
        part("R1", "Resistor", &json!({ "ohms": 470 }), &[("1", "CATHODE"), ("2", "GND")]),
        // the button BOOTSEL and the one at RUN
        part("SW1", "Switch", &json!({}), &[("1", "BOOTSEL"), ("2", "GND")]),
        part("R2", "Resistor", &json!({ "ohms": 1000 }), &[("1", "BOOTSEL"), ("2", "SS")]),
        part("SW2", "Switch", &json!({}), &[("1", "RUN"), ("2", "GND")]),
        PartSpec {
            external: true,
            ..part("PC1", "UsbHost", &json!({}), &[("VBUS", "VBUS"), ("DP", "DP"), ("DM", "DM"), ("GND", "GND")])
        },
    ];
    let mut nets: Vec<String> = parts.iter().flat_map(|part| part.pins.iter().filter_map(|pin| pin.net.clone())).collect();
    nets.sort();
    nets.dedup();
    BoardSpec { name: "rp2040".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() }
}

/// The program goes into the flash chip by itself, because the chip has no memory of its own.
fn start(program: Option<&Path>) -> Machine {
    let program = program.map(|file| Program { processor: "U1".into(), file: file.into(), ..Program::default() });
    Machine::new(&board("SS"), linked::model, program.as_slice()).unwrap()
}

/// A program of the outside world, if somebody has put it there.
fn program(name: &str) -> Option<PathBuf> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tools/pico").join(name);
    if !file.is_file() {
        e2e::missing(file.display());
        return None;
    }
    Some(file)
}

fn status(machine: &Machine) -> Value {
    machine.status()["U1"].clone()
}
fn led(machine: &mut Machine) -> bool {
    machine.board().state("D1")["lit"].as_bool().unwrap()
}
/// How often the LED changes in so many milliseconds.
fn blinks(machine: &mut Machine, ms: u64) -> u32 {
    let (mut was, mut count) = (led(machine), 0);
    for _ in 0..ms {
        machine.run_for(MS).unwrap();
        let is = led(machine);
        count += u32::from(is != was);
        was = is;
    }
    count
}
fn problems(machine: &mut Machine) -> Vec<String> {
    let findings = machine.board().findings().iter();
    findings.filter(|finding| finding.severity == board::Severity::Error).map(|finding| finding.message.clone()).collect()
}

/// The checksum that the ROM wants behind the first 252 bytes: CRC-32 with the polynomial 04C11DB7, not reflected (2.8.1.3.1).
fn first_page(code: &[u16]) -> Vec<u8> {
    let mut page: Vec<u8> = code.iter().flat_map(|half| half.to_le_bytes()).collect();
    page.resize(252, 0);
    let mut crc = u32::MAX;
    for byte in &page {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = crc << 1 ^ if crc >> 31 != 0 { 0x04C1_1DB7 } else { 0 };
        }
    }
    page.extend(crc.to_le_bytes());
    page
}

/// USB mass storage, bulk-only transport 1.0: a SCSI command, its data in one of the two directions, and the state.
fn scsi(machine: &mut Machine, command: &[u8], out: &[u8], wanted: usize) -> Vec<u8> {
    let mut wrapper = [0; 31];
    wrapper[..4].copy_from_slice(b"USBC");
    wrapper[4] = command[0];
    wrapper[8..12].copy_from_slice(&(wanted.max(out.len()) as u32).to_le_bytes());
    wrapper[12] = if wanted > 0 { 0x80 } else { 0 };
    wrapper[14] = command.len() as u8;
    wrapper[15..15 + command.len()].copy_from_slice(command);
    write(machine, "U1", 2, &wrapper, SECOND).unwrap();
    let data = if wanted > 0 { read(machine, "U1", 0x81, 64, wanted, 2 * SECOND).unwrap() } else { Vec::new() };
    if !out.is_empty() {
        write(machine, "U1", 2, out, 2 * SECOND).unwrap();
    }
    match read(machine, "U1", 0x81, 64, 13, SECOND) {
        Ok(state) => assert_eq!((&state[..4], state[12]), (&b"USBS"[..], 0), "{command:02x?}"),
        // after the last block of a program the chip starts it at once
        Err(why) => assert_eq!(why, Trouble::Gone, "{command:02x?}"),
    }
    data
}
fn read_block(machine: &mut Machine, number: u32) -> Vec<u8> {
    let [a, b, c, d] = number.to_be_bytes();
    scsi(machine, &[0x28, 0, a, b, c, d, 0, 0, 1, 0], &[], 512)
}
fn write_block(machine: &mut Machine, number: u32, data: &[u8]) {
    let [a, b, c, d] = number.to_be_bytes();
    scsi(machine, &[0x2A, 0, a, b, c, d, 0, 0, 1, 0], data, 0);
}

/// 2.8.4.2: 256 bytes per block, family E48BFF56, address of the page.
fn uf2(address: u32, index: u32, count: u32, data: &[u8]) -> Vec<u8> {
    let head = [0x0A32_4655_u32, 0x9E5D_5157, 0x2000, address, 256, index, count, 0xE48B_FF56];
    let mut block: Vec<u8> = head.iter().flat_map(|word| word.to_le_bytes()).collect();
    block.extend_from_slice(data);
    block.resize(508, 0);
    block.extend_from_slice(&0x0AB1_6F30_u32.to_le_bytes());
    block
}

#[test]
fn an_empty_chip_is_a_disk_that_takes_a_program() {
    let mut machine = start(None);
    let device = find(&mut machine, "U1").unwrap();
    // 2.8.4 and 2.8.5.1
    assert_eq!((device.vendor, device.product, device.name.as_str()), (0x2E8A, 0x0003, "RP2 Boot"));
    let classes: Vec<_> = device.interfaces.iter().map(|interface| interface.class).collect();
    assert_eq!(classes, [[8, 6, 0x50], [0xFF, 0, 0]]);
    assert_eq!(&scsi(&mut machine, &[0x12, 0, 0, 0, 36, 0], &[], 36)[8..19], b"RPI     RP2");

    // the partition, then the root directory of a FAT16 disk with 129 sectors for each of two tables
    let table = read_block(&mut machine, 0);
    let first = u32::from_le_bytes(table[0x1C6..0x1CA].try_into().unwrap());
    let boot = read_block(&mut machine, first);
    let number = |at: usize| u32::from(u16::from_le_bytes([boot[at], boot[at + 1]]));
    assert_eq!(&boot[0x2B..0x36], b"RPI-RP2    ");
    let root = first + number(0x0E) + u32::from(boot[0x10]) * number(0x16);
    let names = read_block(&mut machine, root);
    assert_eq!((&names[32..43], &names[64..75]), (&b"INDEX   HTM"[..], &b"INFO_UF2TXT"[..]));
    let files = root + number(0x11) * 32 / 512;
    let info = read_block(&mut machine, files + (u32::from(names[64 + 26]) - 2) * u32::from(boot[0x0D]));
    assert!(String::from_utf8_lossy(&info).contains("Board-ID: RPI-RP2"), "{}", String::from_utf8_lossy(&info));

    // two blocks, anywhere on the disk and in any order
    write_block(&mut machine, 1_001, &uf2(0x1000_0100, 1, 2, &[0x5A; 256]));
    write_block(&mut machine, 1_000, &uf2(0x1000_0000, 0, 2, &first_page(&BLINK)));
    // the ROM restarts the chip a moment after the last block
    machine.run_for(1_500 * MS).unwrap();
    let flash = machine.board().contents("U2").unwrap();
    assert_eq!((&flash[..256], &flash[256..512], flash[512]), (&first_page(&BLINK)[..], &[0x5A; 256][..], 0xFF));
    // the ring oscillator is the clock of a program that sets none: 300000 cycles of 6.5 MHz are 46 ms
    let count = blinks(&mut machine, 920);
    assert!((19..=21).contains(&count), "{count} changes");
    assert_eq!(problems(&mut machine), Vec::<String>::new());

    // held down at a reset, BOOTSEL brings the disk back
    machine.board().set("SW1", "closed", &json!(true)).unwrap();
    machine.board().set("SW2", "closed", &json!(true)).unwrap();
    machine.run_for(20 * MS).unwrap();
    assert_eq!(status(&machine)["state"], "held in reset");
    machine.board().set("SW2", "closed", &json!(false)).unwrap();
    assert_eq!(find(&mut machine, "U1").unwrap().product, 0x0003);
    assert_eq!(blinks(&mut machine, 200), 0);
}

#[test]
fn the_program_starts_only_from_a_flash_that_is_reached() {
    let file = std::env::temp_dir().join(format!("boardsim-rp2040-{}.bin", std::process::id()));
    std::fs::write(&file, first_page(&BLINK)).unwrap();
    let mut machine = start(Some(&file));
    assert!(blinks(&mut machine, 460) >= 8);
    let mut spec = board("ELSEWHERE");
    spec.parts.iter_mut().find(|part| part.reference == "U1").unwrap().pins.retain(|pin| !pin.name.starts_with("USB_D"));
    let program = Program { processor: "U1".into(), file: file.clone(), into: Some("U2".into()), ..Program::default() };
    let mut machine = Machine::new(&spec, linked::model, &[program]).unwrap();
    assert_eq!(blinks(&mut machine, 460), 0);
    assert_eq!(status(&machine)["in_rom"], true);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_board_without_the_core_supply_does_not_start() {
    let mut spec = board("SS");
    spec.parts.iter_mut().find(|part| part.reference == "U1").unwrap().pins.retain(|pin| pin.name != "VREG_VOUT");
    let mut machine = Machine::new(&spec, linked::model, &[]).unwrap();
    machine.run_for(100 * MS).unwrap();
    assert_eq!(status(&machine)["state"], "no power");
    let problems = problems(&mut machine);
    assert!(problems.iter().any(|problem| problem.contains("DVDD has 0.00 V instead of 1.1 V")), "{problems:?}");
}

#[test]
fn without_a_crystal_the_rom_waits_for_ever() {
    let mut spec = board("SS");
    spec.parts.retain(|part| part.reference != "Y1");
    let mut machine = Machine::new(&spec, linked::model, &[]).unwrap();
    assert_eq!(find(&mut machine, "U1").err(), Some(Trouble::Gone));
    let problems = problems(&mut machine);
    assert!(problems.iter().any(|problem| problem.contains("no crystal answers at XIN and XOUT")), "{problems:?}");
}

#[test]
fn micropython_answers() {
    let Some(file) = program("dl/mpy.uf2") else { return };
    let mut machine = start(Some(&file));
    let mut computer = Computer::new(&mut machine, ["U1"]);
    let ask = |computer: &mut Computer, machine: &mut Machine, text: &str, ms: u64| {
        if let Some(port) = computer.port(0) {
            board::SerialPort::send(port, text.as_bytes());
        }
        computer.run_for(machine, ms * MS).unwrap();
        computer.port(0).map(|port| String::from_utf8_lossy(&board::SerialPort::take(port)).into_owned()).unwrap_or_default()
    };
    ask(&mut computer, &mut machine, "", 2500);
    let heard = ask(&mut computer, &mut machine, "from machine import Pin\r\nPin(25, Pin.OUT).on(); print(6 * 7)\r\n", 300);
    assert!(heard.contains("\r\n42\r\n"), "{heard}");
    assert!(led(&mut machine));
    let clock = ask(&mut computer, &mut machine, "import machine; machine.freq()\r\n", 200);
    assert!(clock.contains("\r\n125000000\r\n"), "{clock}");
    // writing a file goes through the flash chip on the board and is still there after a reset
    ask(&mut computer, &mut machine, "f = open('note', 'w'); f.write('kept'); f.close()\r\n", 700);
    ask(&mut computer, &mut machine, "machine.reset()\r\n", 2500);
    let kept = ask(&mut computer, &mut machine, "print(open('note').read())\r\n", 300);
    assert!(kept.contains("\r\nkept\r\n"), "{kept}");
}

/// Programs of the pico-examples, by what they print on UART0 (GPIO0) when everything they check is right.
const EXAMPLES: &[(&str, u64, &str)] = &[
    ("hello_world/serial/hello_serial.elf", 200, "Hello, world!\r\n"),
    ("divider/hello_divider.elf", 200, "123456/-321 = -384 remainder 192"),
    (
        "interp/hello_interp/hello_interp.elf",
        300,
        "Affine Texture mapping (with texture wrap):\r\n0x00\r\n0x00\r\n0x01\r\n0x01\r\n0x12\r\n0x12\r\n0x13\r\n0x23",
    ),
    ("dma/hello_dma/hello_dma.elf", 200, "Hello, world! (from DMA)"),
    ("dma/control_blocks/dma_control_blocks.elf", 200, "DMA finished."),
    ("dma/sniff_crc/sniff_crc.elf", 200, "CRC32 check is good"),
    ("multicore/multicore_runner_queue/multicore_runner_queue.elf", 300, "Factorial 10 is 3628800\r\nFibonacci 10 is 55"),
    ("multicore/multicore_fifo_irqs/multicore_fifo_irqs.elf", 200, "core 0 got 123, core 1 got 321!"),
    ("pio/spi/pio_spi_loopback.elf", 300, "CPHA = 1, CPOL = 1"),
    ("pio/addition/pio_addition.elf", 200, " = "),
    ("pio/uart_rx/pio_uart_rx.elf", 300, "Starting PIO UART RX example"),
    ("system/narrow_io_write/narrow_io_write.elf", 200, "Should be 0xf00df00d: 0xf00df00d"),
    ("clocks/hello_resus/hello_resus.elf", 300, "Resus event fired"),
    ("watchdog/hello_watchdog/hello_watchdog.elf", 1000, "Rebooted by Watchdog!"),
    ("flash/program/flash_program.elf", 700, "Programming successful!"),
    ("flash/ssi_dma/flash_ssi_dma.elf", 200, "Data check ok"),
    ("flash/xip_stream/flash_xip_stream.elf", 600, "Data check OK"),
    ("rtc/hello_rtc/hello_rtc.elf", 200, "Hello RTC!"),
    ("timer/hello_timer/hello_timer.elf", 200, "Hello Timer!"),
];

#[test]
fn official_examples_say_what_they_should() {
    let mut wrong = Vec::new();
    for (name, ms, expected) in EXAMPLES {
        let Some(file) = program(&format!("examples/{name}")) else { return };
        let mut spec = board("SS");
        // somebody listens at the UART
        let bridge = [("VCC", "3V3"), ("GND", "GND"), ("DP", "DP2"), ("DM", "DM2"), ("TXD_A", "RX"), ("RXD_A", "TX")];
        spec.parts.push(part("U9", "UsbSerial", &json!({}), &bridge));
        let host = [("VBUS", "VBUS2"), ("DP", "DP2"), ("DM", "DM2"), ("GND", "GND")];
        spec.parts.push(PartSpec { external: true, ..part("PC2", "UsbHost", &json!({}), &host) });
        spec.nets.extend(["DP2", "DM2", "VBUS2"].map(String::from));
        let program = Program { processor: "U1".into(), file, into: Some("U2".into()), ..Program::default() };
        let mut machine = Machine::new(&spec, linked::model, &[program]).unwrap();
        // the program waits at the button RUN until the computer has recognised the bridge
        machine.board().set("SW2", "closed", &json!(true)).unwrap();
        machine.run_for(500 * MS).unwrap();
        machine.board().set("SW2", "closed", &json!(false)).unwrap();
        machine.run_for(ms * MS).unwrap_or_default(); // some end in a breakpoint
        let heard = machine.serial("U9", 0, |port| String::from_utf8_lossy(&port.take()).into_owned()).unwrap();
        if !heard.contains(expected) {
            wrong.push(format!("{name} said: {}", &heard[..heard.len().min(300)]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A real PIO program and the LED that it is for: `pio_ws2812` of the examples, 800000 bits a second at GPIO2.
#[test]
fn a_pio_program_colours_leds() {
    let Some(file) = program("examples/pio/ws2812/pio_ws2812.elf") else { return };
    let mut spec = board("SS");
    spec.parts.iter_mut().find(|part| part.reference == "U1").unwrap().pins.push(PinSpec {
        number: "GPIO2".into(),
        name: "GPIO2".into(),
        net: Some("PIXELS".into()),
    });
    spec.parts.push(part("D9", "Ws2812", &json!({ "count": 150 }), &[("VDD", "VBUS"), ("GND", "GND"), ("DIN", "PIXELS")]));
    spec.nets.push("PIXELS".into());
    let program = Program { processor: "U1".into(), file, ..Program::default() };
    let mut machine = Machine::new(&spec, linked::model, &[program]).unwrap();
    machine.run_for(1_000 * MS).unwrap();
    let state = machine.board().state("D9");
    // it begins with "random data" for 150 LEDs, new ones with every eighth pause of 10 ms: every 84.5 ms
    let frames = state["frames"].as_u64().unwrap();
    assert!((9..=12).contains(&frames), "{frames}");
    let colors: std::collections::BTreeSet<_> = state["colors"].as_array().unwrap().iter().map(ToString::to_string).collect();
    assert!(colors.len() > 2, "{colors:?}");
}

/// Control requests that a chip has to refuse do not upset it.
#[test]
fn the_rom_refuses_what_it_does_not_know() {
    let mut machine = start(None);
    find(&mut machine, "U1").unwrap();
    let refused = control(&mut machine, "U1", [0xC0, 0x77, 0, 0, 0, 0, 8, 0], &[], SECOND);
    assert_eq!(refused, Err(Trouble::Stall));
    assert_eq!(control(&mut machine, "U1", [0x80, 6, 0, 1, 0, 0, 18, 0], &[], SECOND).unwrap().len(), 18);
}

/// A Raspberry Pi Pico in a KiCad project: chip, flash, converter, LED, button and socket are inside of its entry in the library.
#[test]
fn a_pico_on_a_carrier_is_a_board_of_its_own() {
    let folder = std::env::temp_dir().join(format!("boardsim-pico-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let nets = [
        ("GND", vec![("U5", 3), ("U5", 8), ("R9", 2)]),
        ("/SIGNAL", vec![("U5", 20), ("R9", 1)]),
        ("+BATT", vec![("U5", 39)]),
        ("/VBUS", vec![("U5", 40)]),
    ];
    let net = |(code, (name, nodes)): (usize, &(&str, Vec<(&str, i32)>))| {
        let nodes: String = nodes.iter().map(|(part, pin)| format!("(node (ref \"{part}\") (pin \"{pin}\"))")).collect();
        format!("(net (code \"{code}\") (name \"{name}\") {nodes})")
    };
    let nets: String = nets.iter().enumerate().map(net).collect();
    let parts = [("U5", "RaspberryPi_Pico", "MCU_Module", "RaspberryPi_Pico"), ("R9", "10k", "Device", "R")];
    let parts: String = parts
        .map(|(name, value, lib, part)| {
            format!(
                "(comp (ref \"{name}\") (value \"{value}\") (libsource (lib \"{lib}\") (part \"{part}\") (description \"\")))"
            )
        })
        .concat();
    let netlist = format!("(export (version \"E\") (components {parts}) (nets {nets}))");
    std::fs::write(folder.join("carrier.net"), netlist).unwrap();
    std::fs::write(folder.join("blink.bin"), first_page(&BLINK)).unwrap();
    let wires = "wires = { VBUS = \"U5/J1.VBUS\", GND = \"U5/J1.GND\", DP = \"U5/J1.DP\", DM = \"U5/J1.DM\" }";
    let toml = format!(
        "[board]\nschematic = \"carrier.net\"\n[program.U5]\nfile = \"blink.bin\"\n[plugs.PC1]\nmodel = \"UsbHost\"\n{wires}\n"
    );
    let file = folder.join("board.toml");
    std::fs::write(&file, toml).unwrap();
    linked::register();
    let loaded = kicad::load_board(&file, kicad::Source::Schematic, &[]).unwrap();
    assert_eq!(loaded.programs[0].processor, "U5/U1");
    let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs).unwrap();
    machine.run_for(100 * MS).unwrap();
    // VBUS through the diode, then the converter
    let volts = |machine: &mut Machine, part: &str, pin: &str| {
        let board = machine.board();
        let pin = board.pin_of(board.part(part).unwrap(), pin).unwrap();
        board.volts(pin).unwrap()
    };
    assert!((4.3..4.95).contains(&volts(&mut machine, "U5", "VSYS")), "{}", volts(&mut machine, "U5", "VSYS"));
    assert!((3.25..3.35).contains(&volts(&mut machine, "U5/U2", "VOUT")));
    let lit = |machine: &mut Machine| machine.board().state("U5/D2")["lit"].as_bool().unwrap();
    let mut changes = 0;
    let mut was = lit(&mut machine);
    for _ in 0..460 {
        machine.run_for(MS).unwrap();
        changes += u32::from(std::mem::replace(&mut was, lit(&mut machine)) != was);
    }
    assert!((9..=11).contains(&changes), "{changes} changes");
    assert_eq!(problems(&mut machine), Vec::<String>::new());
    // with the button held and the supply switched off and on again it is a disk
    machine.board().set("U5/SW1", "closed", &json!(true)).unwrap();
    machine.board().plug("PC1", false).unwrap();
    machine.run_for(200 * MS).unwrap();
    machine.board().plug("PC1", true).unwrap();
    let found = find(&mut machine, "U5/U1");
    let volts = ["VBUS", "VSYS"].map(|pin| volts(&mut machine, "U5", pin));
    assert_eq!(found.map(|device| device.name), Ok("RP2 Boot".to_owned()), "{volts:?} {}", machine.status()["U5/U1"]);
    std::fs::remove_dir_all(folder).unwrap();
}
