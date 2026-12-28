//! Single instructions with random operands, compared with what an independent simulator (simavr) makes of them. The files are the
//! output of `.spike/avr/gen.c`; `AVR_VECTORS=file` replays a larger one, for the chip `AVR_CHIP`.
//!
//! A line: a seed that gives the state before, and three words from the PC on; PC, SP, SREG, RAMPZ, EIND and cycles afterwards; every
//! working register (r), byte of memory from 0x2E0 on (m) and I/O register 0x3E (g) that changed.
use crate::tests::{MEGA328, MEGA2560, Plain};
use crate::{Cpu, Flash, Shape};

const WINDOW: usize = 0x2E0;

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

struct Before {
    cpu: Cpu,
    pc: u32,
    gpior: u8,
}

fn state(shape: Shape, seed: u64) -> Before {
    let mut rng = seed | 1 << 63;
    let values: Vec<u64> = (0..17).map(|_| xorshift(&mut rng)).collect();
    let mut cpu = Cpu::new(shape);
    let data = cpu.data_mut();
    for (n, value) in values[..4].iter().enumerate() {
        data[n * 8..][..8].copy_from_slice(&value.to_le_bytes());
    }
    for n in 0..16 {
        data[WINDOW + n * 8..][..8].copy_from_slice(&values[4 + n % 12].to_le_bytes());
        data[WINDOW + n * 8] ^= n as u8;
    }
    if seed & 1 != 0 {
        for (n, pointer) in [26, 28, 30].into_iter().enumerate() {
            (data[pointer], data[pointer + 1]) = ((values[0] >> (4 * n) & 15) as u8, 3);
        }
    }
    let last = values[16];
    let pc = 0x100 + (last >> 16 & 0x1FFF) as u32;
    cpu.set_state(pc, 0x310 + (last >> 8 & 15) as u16, last as u8);
    cpu.set_extended((last >> 32) as u8, (last >> 40) as u8);
    Before { cpu, pc, gpior: (last >> 48) as u8 }
}

fn replay(shape: Shape, text: &str) -> usize {
    let pattern: Vec<u16> = (0..shape.flash_words)
        .map(|word| {
            let byte = |a: u32| (a.wrapping_mul(37) >> 3 ^ a ^ a >> 16) as u8;
            u16::from_le_bytes([byte(word * 2), byte(word * 2 + 1)])
        })
        .collect();
    let mut flash = Flash::new(shape);
    flash.set(0, &pattern);
    let mut count = 0;
    for line in text.lines() {
        let (before, after) = line.split_once(" | ").unwrap();
        let numbers = |text: &str| -> Vec<u64> { text.split(' ').map_while(|n| u64::from_str_radix(n, 16).ok()).collect() };
        let given = numbers(before);
        let words: Vec<u16> = given[1..].iter().map(|n| *n as u16).collect();
        let Before { mut cpu, pc, gpior } = state(shape, given[0]);
        let expected = cpu.data().to_vec();
        flash.set(pc, &words);
        let mut bus = Plain::new();
        bus.registers[0x3E] = gpior;
        cpu.run(&mut flash, &mut bus, 1);

        let fields: Vec<&str> = after.split(' ').collect();
        let hex = |n: usize| u32::from_str_radix(fields[n], 16).unwrap();
        let cycles: u64 = fields[5].parse().unwrap();
        let (sreg, [rampz, eind]) = (cpu.sreg(), cpu.extended());
        assert_eq!(
            (cpu.pc(), u32::from(cpu.sp()), u32::from(sreg), u32::from(rampz), u32::from(eind), cpu.cycles()),
            (hex(0), hex(1), hex(2), hex(3), hex(4), cycles),
            "PC, SP, SREG, RAMPZ, EIND, cycles of: {line}"
        );
        let (mut expected, mut expected_gpior) = (expected, gpior);
        for change in &fields[6..] {
            let (place, value) = change.split_once('=').unwrap();
            let index = usize::from_str_radix(&place[1..], 16).unwrap();
            let value = u8::from_str_radix(value, 16).unwrap();
            match &place[..1] {
                "r" => expected[index] = value,
                "m" => expected[WINDOW + index] = value,
                _ => expected_gpior = value,
            }
        }
        assert_eq!(cpu.data()[..32], expected[..32], "working registers of: {line}");
        assert_eq!(cpu.data()[32..], expected[32..], "memory of: {line}");
        assert_eq!(bus.registers[0x3E], expected_gpior, "register 0x3E of: {line}");
        flash.set(pc, &pattern[pc as usize..pc as usize + 3]);
        count += 1;
    }
    count
}

#[test]
fn instructions_do_what_the_reference_does() {
    assert!(replay(MEGA328, include_str!("../testdata/mega328p.txt")) >= 2000);
    assert!(replay(MEGA2560, include_str!("../testdata/mega2560.txt")) >= 2000);
    if let Ok(file) = std::env::var("AVR_VECTORS") {
        let shape = if std::env::var("AVR_CHIP").is_ok_and(|chip| chip.contains("2560")) { MEGA2560 } else { MEGA328 };
        println!("{} more", replay(shape, &std::fs::read_to_string(file).unwrap()));
    }
}
