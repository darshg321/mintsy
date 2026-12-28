//! How fast the core runs real firmware.
//!
//! Run with `cargo run --release -p cortexm --example mips [firmware.hex]`.
//!
//! The bus is a stand-in that remembers what is written and claims every clock is ready, enough for Betaflight
//! to get through start-up and into its scheduler, without sensors.

use std::time::Instant;

use cortexm::{Bus, BusError, Cpu, Cycles, Memory, Region, Stop, Width};

const FLASH: u32 = 0x0800_0000;
const CCM: u32 = 0x1000_0000;
const SRAM: u32 = 0x2000_0000;
/// In `betaflight_2026.12.2_STM32F405_MINIAIR`.
const CRC16_CCITT_UPDATE: u32 = 0x0801_07E8;
const KALMAN_JOSEPH_COVARIANCE_UPDATE: u32 = 0x0806_DDA4;

/// Peripheral registers without peripherals.
struct Stub {
    registers: Vec<u32>,
    accesses: u64,
}

impl Stub {
    fn new() -> Self {
        Self { registers: vec![0; 0x8_0000 / 4], accesses: 0 }
    }

    /// Everything but the backup registers goes back to zero, and `RCC_CSR` says it was a software reset.
    fn system_reset(&mut self) {
        let backup = 0x2850 / 4..0x28A0 / 4;
        for (index, register) in self.registers.iter_mut().enumerate() {
            if !backup.contains(&index) {
                *register = 0;
            }
        }
        self.registers[0x2_3874 / 4] = 1 << 28;
    }

    fn slot(&mut self, address: u32) -> Option<&mut u32> {
        let offset = match address >> 28 {
            4 => address & 0x7_FFFF,
            5 => 0x7_0000 | address & 0xFFFF,
            _ => return None,
        };
        self.registers.get_mut(offset as usize / 4)
    }
}

impl Bus for Stub {
    fn read(&mut self, _: &mut Memory, address: u32, width: Width, _: Cycles) -> Result<u32, BusError> {
        self.accesses += 1;
        let word = *self.slot(address).ok_or(BusError)?;
        let word = match address & !3 {
            // RCC_CR: every oscillator is ready as soon as it is on; RCC_CFGR: the switch happens at once
            0x4002_3800 => word | (word & 0x0501_0001) << 1,
            0x4002_3808 => word | (word & 3) << 2,
            // SPI1 to SPI3: ready for the next byte, and every byte read is 0xFF
            0x4001_3008 | 0x4000_3808 | 0x4000_3C08 => 3,
            0x4001_300C | 0x4000_380C | 0x4000_3C0C => 0xFF,
            0x4002_3C0C => 0, // FLASH_SR: idle, no errors
            0x4002_3870 | 0x4002_3874 => word | (word & 1) << 1,
            0x4001_2000 | 0x4001_2100 | 0x4001_2200 => word | 2, // ADC: conversion done
            _ => word,
        };
        let shifted = word >> ((address & 3) * 8);
        Ok(match width {
            Width::Byte => shifted & 0xFF,
            Width::Half => shifted & 0xFFFF,
            Width::Word => shifted,
        })
    }

    fn write(&mut self, memory: &mut Memory, address: u32, width: Width, value: u32, _: Cycles) -> Result<(), BusError> {
        self.accesses += 1;
        if address >> 24 == 8 {
            return memory.write(address, &value.to_le_bytes()[..width.bytes() as usize]);
        }
        // the reset flags in RCC_CSR cannot be written, only cleared with RMVF
        let value = if address == 0x4002_3874 { value & 3 } else { value };
        *self.slot(address).ok_or(BusError)? = value;
        // FLASH_CR: start a sector erase, over at once. Sectors are 4 of 16 KB, one of 64 KB, 7 of 128 KB.
        if address == 0x4002_3C10 && value & 0x1_0002 == 0x1_0002 {
            let sector = (value >> 3) & 15;
            let (start, size) = match sector {
                0..=3 => (sector * 0x4000, 0x4000),
                4 => (0x1_0000, 0x1_0000),
                _ => ((sector - 4) * 0x2_0000, 0x2_0000),
            };
            return memory.write(FLASH + start, &vec![0xFF; size]);
        }
        Ok(())
    }

    fn deadline(&self) -> Cycles {
        Cycles::MAX
    }

    fn tick(&mut self, _: &mut Memory, _: Cycles) {}

    fn irq_lines(&self) -> [u32; 3] {
        [0; 3]
    }
}

/// Intel HEX, just the records a linker writes.
fn load_hex(text: &str, memory: &mut Memory) -> Result<(), String> {
    let mut high = 0;
    for line in text.lines() {
        let digits = line.trim().strip_prefix(':').ok_or("not an Intel HEX file")?;
        let bytes: Vec<u8> = (0..digits.len() / 2)
            .map(|index| u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16).map_err(|error| error.to_string()))
            .collect::<Result<_, _>>()?;
        let [count, middle, low, kind, data @ .., _checksum] = &bytes[..] else { return Err("short record".into()) };
        match kind {
            0 => memory
                .write(high | u32::from(*middle) << 8 | u32::from(*low), &data[..usize::from(*count)])
                .map_err(|_| "record outside flash")?,
            4 => high = u32::from(data[0]) << 24 | u32::from(data[1]) << 16,
            _ => {}
        }
    }
    Ok(())
}

fn board() -> Memory {
    let mut memory = Memory::new(vec![
        Region { base: FLASH, data: vec![0xFF; 1 << 20], writable: false },
        Region { base: SRAM, data: vec![0; 128 << 10], writable: true },
        Region { base: CCM, data: vec![0; 64 << 10], writable: true },
        Region { base: 0x1FFF_0000, data: vec![0xFF; 0x8000], writable: false },
    ]);
    memory.set_alias(FLASH);
    memory
}

fn measure(name: &str, memory: &mut Memory, cycles: Cycles) {
    let (mut cpu, mut bus) = (Cpu::<cortexm::V7em>::new(), Stub::new());
    cpu.reset(memory);
    let start = Instant::now();
    let mut resets = 0;
    let stop = loop {
        match cpu.run(memory, &mut bus, cycles) {
            Stop::ResetRequested => {
                resets += 1;
                bus.system_reset();
                cpu.reset(memory);
            }
            stop => break stop,
        }
    };
    let seconds = start.elapsed().as_secs_f64();
    println!(
        "{name:<12} {:7.1} MIPS  {:5.2} cycles per instruction  {:5.2}x real time at 168 MHz  ({} bus accesses, {resets} resets, PC {:#010x}, {stop:?})",
        cpu.instructions() as f64 / seconds / 1e6,
        cpu.cycles() as f64 / cpu.instructions() as f64,
        cpu.cycles() as f64 / 168e6 / seconds,
        bus.accesses,
        cpu.pc(),
    );
    if let Some(fault) = cpu.last_fault() {
        println!("             last fault: {fault}");
    }
}

/// Point the reset vector at a loop in SRAM that keeps calling `function(arguments..., 1.0f)`.
fn call_forever(memory: &mut Memory, function: u32, arguments: [u32; 3]) -> Result<(), BusError> {
    let code: [u16; 12] = [
        0x4805, 0x4906, 0x6001, // enable the FPU: ldr r0, =CPACR; ldr r1, =0xF00000; str r1, [r0]
        0x4806, 0x4906, 0x4A07, // loop: ldr r0, r1, r2 = arguments
        0xEEB7, 0x0A00, // vmov.f32 s0, #1.0
        0x4C06, 0x47A0, // ldr r4, =function; blx r4
        0xE7F7, 0xBF00, // b loop
    ];
    for (address, halfword) in (SRAM..).step_by(2).zip(code) {
        memory.write_u16(address, halfword)?;
    }
    let [first, second, third] = arguments;
    let literals = [0xE000_ED88, 0x00F0_0000, first, second, third, function | 1];
    for (address, word) in (SRAM + 0x18..).step_by(4).zip(literals) {
        memory.write_u32(address, word)?;
    }
    memory.write_u32(FLASH, SRAM + 0x1_0000)?;
    memory.write_u32(FLASH + 4, SRAM | 1)
}

fn main() -> Result<(), String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| format!("{home}/coding/mini-air/firmware/build/betaflight_2026.12.2_STM32F405_MINIAIR.hex"));
    let hex = std::fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?;
    let fresh = || {
        let mut memory = board();
        load_hex(&hex, &mut memory).map(|()| memory)
    };
    measure("start-up", &mut fresh()?, 5_000_000);
    measure("main loop", &mut fresh()?, 1_000_000_000);

    // Functions of that one build, called over and over.
    let failed = |_| "cannot write the test loop";
    let mut memory = fresh()?;
    call_forever(&mut memory, CRC16_CCITT_UPDATE, [0, FLASH + 0x8000, 4096]).map_err(failed)?;
    measure("crc", &mut memory, 1_000_000_000);

    // filter (state, then covariance 3x3), transition (3x3, contracting so that the numbers stay ordinary), gain (3)
    let mut memory = fresh()?;
    let matrix = [0.9, 0.01, 0.02, 0.01, 0.8, 0.03, 0.02, 0.01, 0.7f32];
    for (index, value) in (0..).zip(matrix) {
        for base in [SRAM + 0x40C, SRAM + 0x440, SRAM + 0x480] {
            memory.write_u32(base + index * 4, value.to_bits()).map_err(failed)?;
        }
    }
    let matrices = [SRAM + 0x400, SRAM + 0x440, SRAM + 0x480];
    call_forever(&mut memory, KALMAN_JOSEPH_COVARIANCE_UPDATE, matrices).map_err(failed)?;
    measure("kalman (fpu)", &mut memory, 1_000_000_000);
    println!("covariance after that: {}", f32::from_bits(memory.read_u32(SRAM + 0x40C).map_err(failed)?));
    Ok(())
}
