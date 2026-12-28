//! Two busy cores and state machines, with the shortcuts for loops that change nothing (`rounds.rs`, `idle.rs` of `cortexm`, `pio.rs`) and
//! without: everything outside has to happen in the same nanosecond.
use super::*;
use board::{BoardSpec, Ctx, Part, PinSpec};
use cortexm::Width;
use std::cell::RefCell;

const CHIP: &str = "U1";
/// One core answers GPIO0 to 3 with a table on GPIO8 to 15, through a FIFO and a state machine. The other one moves GPIO16 while GPIO4 is
/// high, and otherwise takes a lock, gives it back and divides.
const CORE1: ([(u32, u32); 4], [u16; 5]) =
    // loop: ldr r3,[r5]; ands r3,r1; ldrb r3,[r0,r3]; strb r3,[r2]; b loop
    ([(0, TABLE), (1, 15), (2, 0x5020_0010), (5, 0xD000_0004)], [0x682B, 0x400B, 0x5CC3, 0x7013, 0xE7FA]);
const CORE0: ([(u32, u32); 6], [u16; 14]) = (
    [(0, 0xD000_0100), (1, 0x2000_2000), (2, 1 << 16), (4, 0xD000_0060), (5, 0xD000_0004), (6, 1)],
    [
        0x6803, 0x2B00, 0xD0FC, // loop: ldr r3,[r0]; cmp r3,#0; beq loop
        0x680B, 0x604B, 0x6006, // ldr r3,[r1]; str r3,[r1,#4]; str r6,[r0]
        0x6023, 0x6066, 0x6923, // a division: str r3,[r4]; str r6,[r4,#4]; ldr r3,[r4,#16]
        0x682F, 0x097F, 0xD3F3, // ldr r7,[r5]; lsrs r7,r7,#5; bcc loop
        0x61AA, 0xE7F1, // str r2,[r5,#24]; b loop
    ],
);
const TABLE: u32 = 0x2000_1000;

thread_local! {
    /// What the outputs did: when, which, and the level.
    static HEARD: RefCell<Vec<(Ns, u32, Level)>> = const { RefCell::new(Vec::new()) };
}

struct Supply;
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        for (name, volts) in [("IOVDD", 3.3), ("GND", 0.0)] {
            let pin = ctx.pin(name).unwrap();
            ctx.drive(pin, volts, 0.01);
        }
    }
}
/// Moves the inputs at any time, from a few hundred nanoseconds to some tens of microseconds after the last one, and notes the outputs.
struct Outside(u64);
impl Part for Outside {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.after(2_000_000, 0);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _: u32) {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let random = self.0 >> 24;
        // GPIO4 is mostly low
        let pin = if random % 8 == 0 { 4 } else { random % 4 };
        let pin = ctx.pin(&format!("GPIO{pin}")).unwrap();
        ctx.drive(pin, if random & 64 == 0 { 3.3 } else { 0.0 }, 30.0);
        let delay = [200 + (random >> 8) % 500, 2_000 + (random >> 8) % 60_000][(random >> 7 & 1) as usize];
        ctx.after(delay, 0);
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        let at = ctx.at();
        HEARD.with_borrow_mut(|heard| heard.push((at, pin.0, level)));
    }
}
fn part(reference: &str, model: &str, pins: &[String]) -> PartSpec {
    let pin = |name: &String| PinSpec { number: name.clone(), name: name.clone(), net: Some(name.clone()) };
    PartSpec { reference: reference.into(), model: model.into(), pins: pins.iter().map(pin).collect(), ..PartSpec::default() }
}

/// The program as it lies in memory: the registers are loaded from a table behind it.
fn assemble(base: u32, (registers, body): (&[(u32, u32)], &[u16])) -> Vec<u8> {
    let start = registers.len() * 2;
    let table = (start + body.len() * 2).next_multiple_of(4);
    let mut code: Vec<u16> = Vec::new();
    for (index, (register, _)) in registers.iter().enumerate() {
        let here = (base + index as u32 * 2 + 4) & !3;
        let offset = (base + (table + index * 4) as u32 - here) / 4;
        code.push(0x4800 | (register << 8 | offset) as u16);
    }
    code.extend(body);
    let mut bytes: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    bytes.resize(table, 0);
    bytes.extend(registers.iter().flat_map(|(_, value)| value.to_le_bytes()));
    bytes
}

/// Runs for so long; `plain` without any shortcut. What was seen outside, and how much of a loop the cores were in at the end.
fn run(plain: bool, seed: u64, time: Ns) -> (Vec<(Ns, u32, Level)>, [u64; 2]) {
    let names: Vec<String> = (0..17).map(|pad| format!("GPIO{pad}")).collect();
    let supply = ["IOVDD", "GND"].map(String::from);
    let spec = BoardSpec {
        name: "test".into(),
        processors: vec![CHIP.into()],
        nets: supply.iter().chain(&names).cloned().collect(),
        parts: vec![
            part(CHIP, "RP2040", &[&supply[..], &names].concat()),
            part("PS", "Supply", &supply),
            part("X1", "Outside", &names),
        ],
        faults: Vec::new(),
    };
    HEARD.take();
    SEED.set(seed);
    let models: board::ModelFactory = |spec| match spec.model.as_str() {
        "Supply" => Some(Box::new(Supply)),
        "Outside" => Some(Box::new(Outside(SEED.get()))),
        _ => None,
    };
    let mut board = Box::new(Fabric::new(&spec, models).unwrap());
    let part = board.part(CHIP).unwrap();
    let mut chip = Rp2040::new(&mut board, part, &spec.parts[0], None).unwrap();
    chip.run_until(&mut board, 1_900_000).unwrap();
    assert_eq!(chip.held, Held::Running);
    chip.with(&mut board, |chip| {
        let table: Vec<u8> = (0..16_u8).map(|n| n.wrapping_mul(0x1D) ^ 0x5A).collect();
        for (base, bytes) in [
            (0x2000_0100, assemble(0x2000_0100, (&CORE0.0, &CORE0.1))),
            (0x2000_0200, assemble(0x2000_0200, (&CORE1.0, &CORE1.1))),
            (TABLE, table),
        ] {
            for (address, byte) in (base..).zip(bytes) {
                chip.mem.write_u8(address, byte).unwrap();
            }
        }
        let soc = &mut chip.soc;
        let now = soc.now;
        soc.line.set_hz(now, 125_000_000);
        // out of reset; GPIO8 to 15 belong to PIO0, GPIO16 to the cores
        let mut set = |address: u32, value: u32| _ = soc.master_write(&mut chip.mem, address, Width::Word, value).unwrap();
        set(0x4000_C000, 0);
        (8..16).for_each(|pad| set(0x4001_4004 + pad * 8, 6));
        set(0x4001_4004 + 16 * 8, 5);
        // out pins, 8 for one machine, and an empty loop for another: jmp 1
        set(0x5020_0048, 0x6008);
        set(0x5020_004C, 0x0001);
        set(0x5020_00CC, 0);
        set(0x5020_00D0, 8 << 25 | 1 << 19 | 1 << 17);
        set(0x5020_00DC, 8 << 20 | 8);
        set(0x5020_00F0, 0x0001);
        set(0x5020_0000, 0b11);
        soc.sio_write(0x24, 1 << 16);
        soc.pio[0].oe = 0xFF00;
        soc.gpio.oe[crate::gpio::function::PIO0] = 0xFF00;
        soc.gpio_update();
        soc.pio[0].set_plain(plain);
        for (core, pc) in chip.cores.iter_mut().flatten().zip([0x2000_0100, 0x2000_0200]) {
            core.cpu.reset(&chip.mem);
            core.cpu.set_pc(pc);
            core.cpu.set_plain(plain);
        }
    });
    // in pieces of any length, as programs with other processors have it
    let mut piece = seed;
    let mut now = chip.now();
    while now < time {
        piece = piece.wrapping_mul(0x5_DEEC_E66D).wrapping_add(11);
        now = (now + 1 + (piece >> 16) % 90_000).min(time);
        chip.run_until(&mut board, now).unwrap();
        assert_eq!(chip.lockup, None);
    }
    (HEARD.take(), [0, 1].map(|core| chip.cpu(core).unwrap().instructions()))
}
thread_local! {
    static SEED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[test]
fn loops_that_are_skipped_change_nothing_outside() {
    for seed in 1..=6 {
        let time = 8_000_000;
        let start = std::time::Instant::now();
        let (slow, slow_work) = run(true, seed * 0x9E37_79B9_7F4A_7C15, time);
        let took = start.elapsed();
        let (quick, work) = run(false, seed * 0x9E37_79B9_7F4A_7C15, time);
        println!("{} changes, {took:.0?} without and {:.0?} with shortcuts", slow.len(), start.elapsed() - took);
        assert!(slow.len() > 300, "{}", slow.len());
        let first = slow.iter().zip(&quick).position(|(a, b)| a != b);
        assert_eq!((first, slow.len()), (None, quick.len()), "{:?}", first.map(|n| (&slow[n], &quick[n])));
        assert_eq!(work, slow_work);
    }
}
