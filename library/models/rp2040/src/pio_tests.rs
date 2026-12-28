//! The state machines against the datasheet, against another simulator, and with their shortcuts against themselves.
use super::*;

/// Inputs that never change.
fn still(inputs: u32) -> Past {
    let mut past = Past::default();
    past.push(inputs.into(), 0);
    past
}

fn started(program: &[u16], set_up: impl FnOnce(&mut Machine)) -> Pio {
    let mut pio = Pio::new();
    pio.memory[..program.len()].copy_from_slice(program);
    let machine = &mut pio.machines[0];
    machine.execctrl = (program.len() as u32 - 1) << 12;
    set_up(machine);
    machine.enabled = true;
    machine.wake(1);
    pio
}

/// Output levels and when they changed, up to a cycle.
fn trace(pio: &mut Pio, until: Cycles, past: &Past) -> Vec<(Cycles, u32)> {
    let mut trace = Vec::new();
    while let Ok((at, effects)) = pio.run(until, past) {
        if effects.pins {
            trace.push((at, pio.out));
        }
    }
    trace
}

fn numbers(text: &str) -> Vec<u32> {
    text.split(' ').map(|word| u32::from_str_radix(word, 16).unwrap()).collect()
}
fn list(text: &str) -> Vec<u32> {
    if text == "-" { Vec::new() } else { text.split(',').map(|word| u32::from_str_radix(word, 16).unwrap()).collect() }
}

/// The other simulator only keeps the pins that the chip has.
const PINS: u32 = 0x3FFF_FFFF;

/// Programs of twelve random instructions that do not wait, run by rp2040js. How they were made is in `.spike/rp2040/gen_pio.js`.
/// `PIO_VECTORS=file` replays more of them.
#[test]
fn every_instruction_does_what_another_simulator_makes_of_it() {
    let more = std::env::var("PIO_VECTORS").ok().map(|file| std::fs::read_to_string(file).unwrap());
    let text = more.as_deref().unwrap_or(include_str!("../testdata/pio.txt"));
    let mut wrong = 0;
    for line in text.lines() {
        let (before, after) = line.split_once(" | ").unwrap();
        let fields: Vec<&str> = before.split(' ').collect();
        let start = numbers(&fields[..10].join(" "));
        let program: Vec<u16> = list(fields[11]).into_iter().map(|word| word as u16).collect();
        let mut pio = started(&program, |machine| {
            (machine.execctrl, machine.shiftctrl, machine.pinctrl) = (start[0], start[1], start[2]);
            (machine.x, machine.y) = (start[4], start[5]);
            (machine.isr, machine.isr_count, machine.osr, machine.osr_count) = (start[6], start[7], start[8], start[9]);
            machine.tx.extend(list(fields[10]));
        });
        let past = still(start[3]);
        let from = pio.machines[0].ticks;
        for _ in 0..u32::from_str_radix(fields[12], 16).unwrap() {
            let at = pio.next();
            let _ = pio.run(at, &past);
        }
        let machine = &pio.machines[0];
        let end = [
            (machine.ticks - from) as u32,
            machine.pc,
            machine.x,
            machine.y,
            machine.isr,
            machine.isr_count,
            machine.osr,
            machine.osr_count,
            pio.out & PINS,
            pio.oe & PINS,
            pio.flags.into(),
        ];
        let (numbers_after, received) = after.rsplit_once(' ').unwrap();
        if end[..] != numbers(numbers_after)[..] || machine.rx.iter().copied().collect::<Vec<_>>() != list(received) {
            wrong += 1;
            if wrong < 10 {
                println!("{line}\n   {end:x?} {:x?}", machine.rx);
            }
        }
    }
    assert_eq!(wrong, 0);
}

/// `ws2812.pio` of the examples: a bit is 10 cycles, 3 low, 2 high, then 5 as the bit says (T3, T1, T2).
const WS2812: [u16; 4] = [0x6221, 0x1123, 0x1400, 0xA442];

#[test]
fn a_ws2812_bit_has_the_length_that_the_program_says() {
    // side-set of one pin, autopull at 24 bits to the left, 125 MHz / 15.625 = 8 MHz
    let mut pio = started(&WS2812, |machine| {
        machine.pinctrl = 1 << 29;
        machine.shiftctrl = 24 << 25 | AUTOPULL;
        machine.clkdiv = 15 << 16 | 160 << 8;
        machine.tx.push_back(0xA5_0000_u32 << 8);
    });
    let edges = trace(&mut pio, 125 * 100, &still(0));
    assert_eq!(edges.len(), 48);
    let bits: Vec<bool> = edges.chunks(2).map(|pair| pair[1].0 - pair[0].0 > 80).collect();
    assert_eq!(bits.iter().fold(0, |all, bit| all << 1 | u32::from(*bit)), 0xA5_0000);
    // 23 bits of 1.25 us, to the cycle
    let ns = |cycles: Cycles| cycles * 8;
    assert!(ns(edges[46].0 - edges[0].0).abs_diff(23 * 1250) <= 8);
    let high: Vec<Cycles> = edges.chunks(2).map(|pair| ns(pair[1].0 - pair[0].0)).collect();
    assert!(high.iter().all(|ns| ns.abs_diff(250) <= 8 || ns.abs_diff(875) <= 8), "{high:?}");
}

/// 3.5.4.2: "The hardware is capable of refilling the OSR simultaneously with shifting out the last of the shift data", so data
/// flows without a gap; and it cannot fill an empty OSR and use it in the same cycle.
#[test]
fn autopull_keeps_up() {
    let mut pio = started(&[0x6001], |machine| {
        machine.pinctrl = 1 << 20;
        machine.shiftctrl = AUTOPULL | OUT_RIGHT;
        machine.tx.extend([0x5555_5555; 4]);
    });
    let edges = trace(&mut pio, 400, &still(0));
    assert_eq!(edges.len(), 128);
    // one cycle for the first word to get into the OSR
    assert_eq!(edges[0].0, 2);
    assert_eq!(edges[127].0 - edges[0].0, 127);
    assert_eq!((pio.machines[0].stall, pio.debug), (Some(Stall::Transmit), 1 << 24));
    // it goes on standing still, so the flag is there again as soon as it is cleared; the others stay down
    pio.debug = 0;
    pio.still_stalled();
    assert_eq!(pio.debug, 1 << 24);
}

/// Figure 47: a divider of 2.5 lets cycles of 2 and 3 follow each other.
#[test]
fn a_fractional_divider_spreads_its_rest() {
    let mut pio = started(&[0xE001, 0xE000], |machine| {
        machine.pinctrl = 1 << 26;
        machine.clkdiv = 2 << 16 | 128 << 8;
    });
    let edges = trace(&mut pio, 60, &still(0));
    let steps: Vec<Cycles> = edges.windows(2).map(|pair| pair[1].0 - pair[0].0).collect();
    assert!(steps.windows(2).all(|pair| matches!(pair, [2, 3] | [3, 2])), "{steps:?}");
}

/// 3.5.6.1: with the synchronisers a machine sees its own outputs four cycles later. The loop back through the pad is made here.
#[test]
fn a_machine_sees_its_own_output_after_four_cycles() {
    // set pins 1; five times: mov y, pins; in y, 1
    let program = [0xE001, 0xA040, 0x4041, 0xA040, 0x4041, 0xA040, 0x4041, 0xA040, 0x4041];
    let mut pio = started(&program, |machine| machine.pinctrl = 1 << 26);
    let mut past = Past::default();
    while pio.next() <= 9 {
        let at = pio.next();
        if let Ok((at, _)) = pio.run(at, &past) {
            past.push(pio.out.into(), at);
        }
    }
    // looked at 1, 3, 5 and 7 cycles later; the newest bit is on top
    assert_eq!(pio.machines[0].isr >> 28, 0b1100);
}

/// 3.4.9 and 3.4.3: a flag that is waited for goes down again, and the machine that raised it goes on after that.
#[test]
fn two_machines_meet_at_a_flag() {
    let mut pio = Pio::new();
    // irq wait 0 side; set pins 1  |  wait 1 irq 0 after a delay of its own; set x, 5
    pio.memory[..6].copy_from_slice(&[0xC020, 0xE001, 0xBF42, 0x20C0, 0xE025, 0x0005]);
    for (index, pc) in [(0, 0), (1, 2)] {
        let machine = &mut pio.machines[index];
        (machine.pc, machine.pinctrl, machine.enabled) = (pc, 1 << 26, true);
        machine.wake(1);
    }
    let past = still(0);
    let edges = trace(&mut pio, 33, &past);
    // the second one sleeps for 32 cycles, takes the flag in cycle 33, and the first sees that in 34 and moves its pin in 35
    assert_eq!((edges.len(), pio.flags), (0, 0));
    assert_eq!(trace(&mut pio, 40, &past), [(35, 1)]);
    assert_eq!(pio.machines[1].x, 5);
}

/// Loops that only count are not executed round by round. Whatever the horizon, the result has to be the same.
#[test]
fn shortcuts_change_nothing() {
    let mut random = 0x1234_5678_u32;
    let mut next = move || {
        random = random.wrapping_mul(0x915F_77F5).wrapping_add(0x6C07_8965);
        random ^ (random >> 15)
    };
    let mut skipped = 0;
    for _ in 0..3_000 {
        let length = 2 + next() % 5;
        let program: Vec<u16> = (0..length)
            .map(|_| {
                let (delay, target) = ((next() % 4) << 8, next() % length);
                (match next() % 8 {
                    0..=3 => ((next() % 8) << 5) | target,
                    4 => 0xA042,
                    5 => 0xE020 | ((next() % 2) << 6) | (next() % 32),
                    6 => 0xE000 | (next() % 2),
                    _ => 0xA020 | (next() % 3),
                } | delay) as u16
            })
            .collect();
        let (x, y, inputs, divider) = (next() % 300, next() % 300, next(), 1 << 16 | (next() % 3) << 14);
        let machine = |machine: &mut Machine| {
            (machine.x, machine.y, machine.clkdiv, machine.pinctrl) = (x, y, divider, 1 << 26);
        };
        let (mut fast, mut slow) = (started(&program, machine), started(&program, machine));
        let past = still(inputs);
        let until = 2_000;
        let quick = trace(&mut fast, until, &past);
        let mut careful = Vec::new();
        let mut steps = 0;
        while slow.next() <= until {
            let at = slow.next();
            steps += 1;
            if let Ok((at, effects)) = slow.run(at, &past)
                && effects.pins
            {
                careful.push((at, slow.out));
            }
        }
        skipped += steps;
        assert_eq!(quick, careful, "{program:04x?} x {x} y {y}");
        let state = |pio: &Pio| {
            let machine = &pio.machines[0];
            (machine.pc, machine.x, machine.y, machine.next, machine.ticks, machine.osr, machine.isr)
        };
        assert_eq!(state(&fast), state(&slow), "{program:04x?} x {x} y {y}");
    }
    assert!(skipped > 100_000);
}
