//! Runs a program linked for `0x8000_0000` with 16 MB of RAM until it writes to `0x1000_0008`, and says how long that took on the
//! simulated core and here. Bytes written to `0x1000_0000` go to the terminal.
//!
//! `cargo run --profile fast -p riscv --example speed -- PROGRAM.bin [c3]`
//! `TIMING=1,1,1,1,0` tries other figures: branch, jump, jump to a register, load, multiplication.

use riscv::{Access, Bus, BusError, Config, Core, Cpu, Cycles, Memory, Stop, Timing, Width};
use std::time::Instant;

#[derive(Default)]
struct Terminal {
    done: Option<u32>,
    marks: Vec<(Cycles, u32)>,
}

impl Bus for Terminal {
    fn read(&mut self, _: &mut Memory, _: usize, address: u32, _: Width, now: Cycles) -> Result<u32, BusError> {
        // cycles, for programs that measure themselves
        if address == 0x1000_0010 { Ok(now as u32) } else { Err(BusError) }
    }
    fn write(&mut self, _: &mut Memory, _: usize, address: u32, _: Width, value: u32, now: Cycles) -> Result<(), BusError> {
        match address {
            0x1000_0000 => print!("{}", value as u8 as char),
            0x1000_0004 => self.marks.push((now, value)),
            0x1000_0008 => self.done = Some(value),
            _ => return Err(BusError),
        }
        Ok(())
    }
    fn deadline(&self, _: usize) -> Cycles {
        Cycles::MAX
    }
    fn tick(&mut self, _: &mut Memory, _: usize, _: Cycles) {}
    fn irq_lines(&self, _: usize) -> u32 {
        0
    }
    fn stop(&self, _: usize) -> bool {
        self.done.is_some()
    }
}

fn main() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().ok_or("which program?")?;
    let mut config = if arguments.next().is_some() { Config::ESP32C3 } else { Config::GENERIC };
    config.reset = 0x8000_0000;
    if let Ok(text) = std::env::var("TIMING") {
        let figures: Vec<u8> = text.split(',').filter_map(|figure| figure.parse().ok()).collect();
        if let [branch, jump, jump_register, load, multiply] = figures[..] {
            config.timing = Timing { branch, jump, jump_register, load, multiply, ..config.timing };
        }
    }
    let mut bytes = std::fs::read(&path).map_err(|error| format!("{path}: {error}"))?;
    bytes.resize(16 << 20, 0);
    let mut mem = Memory::new();
    let ram = mem.add_block(&bytes);
    mem.map(0x8000_0000, 16 << 20, ram, 0, Access::ALL).map_err(|error| format!("{error:?}"))?;
    let (mut cpu, mut bus) = (Cpu::new(0, config), Terminal::default());
    let started = Instant::now();
    let stop = cpu.run(&mut mem, &mut bus, 100_000_000_000);
    let took = started.elapsed().as_secs_f64();
    if stop != Stop::Requested {
        return Err(format!("{stop:?} at {:#x}, {:?}", cpu.pc(), cpu.last_exception()));
    }
    let (cycles, instructions) = (cpu.cycles(), cpu.instructions());
    println!(
        "{cycles} cycles, {instructions} instructions ({:.3} per cycle), {:.0} million instructions per second here",
        instructions as f64 / cycles as f64,
        instructions as f64 / took / 1e6
    );
    for pair in bus.marks.windows(2) {
        println!("mark {} to {}: {} cycles", pair[0].1, pair[1].1, pair[1].0 - pair[0].0);
    }
    Ok(())
}
