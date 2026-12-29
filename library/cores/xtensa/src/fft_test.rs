//! A Fourier transform by Espressif's own code, compared with the definition. It uses the FFT instructions, which are the
//! least clear ones in the manual, and BITREV, LDXQ and STXQ, which QEMU does not do right.

use std::f64::consts::TAU;

use crate::replay::{CODE, DATA, EXIT, NoBus, hex, jump, memory};
use crate::{Core, Cpu, sr};

/// `dl_bitrev2r_sc16_aes3_(data, n, log2n)`, and at 0x68 `dl_fft2r_sc16_dif_aes3_(data, table, shift, log2n, n)`: bytes 0 to 0x150 of
/// `dl_fft2r_sc16_aes3.S.obj` in `libespressif__dl_fft.a` (esp32s3-libs 4.0.0; the component `espressif/dl_fft` has the MIT license).
const LIBRARY: &str = include_str!("../testdata/fft.txt");
const TRANSFORM: u32 = 0x68;
const TABLE: u32 = DATA + 0x2000;

fn call8(from: u32, to: u32) -> [u8; 3] {
    // the distance in words is in the upper 18 bits
    let [a, b, c, _] = ((to.wrapping_sub((from & !3) + 4) << 4) | 0x25).to_le_bytes();
    [a, b, c]
}

/// The factors of every stage, as `dl_gen_dif_fft_table` makes them: 2^14 times cosine and sine.
fn table(points: usize) -> Vec<u8> {
    let stages = std::iter::successors(Some(points), |n| (*n > 2).then_some(n / 2));
    let angles = stages.flat_map(|n| (0..n / 2).map(move |k| TAU * k as f64 / n as f64));
    let bytes = |value: f64| ((16384.0 * value).round() as i16).to_le_bytes();
    angles.flat_map(|angle| [bytes(angle.cos()), bytes(angle.sin())].concat()).collect()
}

/// Run both functions on complex numbers.
fn transform(input: &[[i16; 2]]) -> Vec<[i16; 2]> {
    let mut mem = memory();
    mem.write(CODE, &hex(LIBRARY.trim())).unwrap();
    let start = CODE + 0x400;
    mem.write(start, &call8(start, CODE + TRANSFORM)).unwrap();
    mem.write(start + 3, &jump(start + 3, EXIT)).unwrap();
    mem.write(start + 16, &call8(start + 16, CODE)).unwrap();
    mem.write(start + 19, &jump(start + 19, EXIT)).unwrap();
    mem.write(TABLE, &table(input.len())).unwrap();
    let bytes: Vec<u8> = input.iter().flatten().flat_map(|half| half.to_le_bytes()).collect();
    mem.write(DATA, &bytes).unwrap();

    let (points, log) = (input.len() as u32, input.len().ilog2());
    let mut cpu = Cpu::new(0);
    cpu.write_special(sr::PS, 0x4_0000, 0);
    cpu.write_special(sr::CPENABLE, 9, 0);
    for (at, arguments) in [(start, [DATA, TABLE, 15, log, points]), (start + 16, [DATA, points, log, 0, 0])] {
        for (index, value) in arguments.into_iter().enumerate() {
            cpu.set_reg(10 + index, value);
        }
        cpu.set_pc(at);
        cpu.run(&mut mem, &mut NoBus, cpu.cycles() + 200_000);
        assert_eq!((cpu.pc(), cpu.last_exception()), (EXIT, None));
    }
    let mut output = vec![0; bytes.len()];
    mem.read(DATA, &mut output).unwrap();
    output.chunks(4).map(|b| [i16::from_le_bytes([b[0], b[1]]), i16::from_le_bytes([b[2], b[3]])]).collect()
}

#[test]
fn the_library_computes_fourier_transforms() {
    let mut state = 1u32;
    let mut random = || {
        state = state.wrapping_mul(0x915F_77F5).wrapping_add(0x6C07_8965);
        (state >> 18) as i16 - 8192
    };
    for points in [16, 32, 64, 256, 1024] {
        let input: Vec<[i16; 2]> = (0..points)
            .map(|at| {
                let angle = TAU * 5.0 * f64::from(at) / f64::from(points);
                // a tone and noise
                [(12000.0 * angle.cos()) as i16 + random() / 4, (12000.0 * angle.sin()) as i16 + random() / 4]
            })
            .collect();
        let output = transform(&input);
        let mut worst = 0.0f64;
        for (k, value) in output.iter().enumerate() {
            let (mut re, mut im) = (0.0, 0.0);
            for (at, [x, y]) in input.iter().enumerate() {
                let (sin, cos) = (-TAU * (k * at % input.len()) as f64 / f64::from(points)).sin_cos();
                re += f64::from(*x) * cos - f64::from(*y) * sin;
                im += f64::from(*x) * sin + f64::from(*y) * cos;
            }
            // every stage halves the numbers
            let scale = f64::from(points);
            worst = worst.max((f64::from(value[0]) - re / scale).abs()).max((f64::from(value[1]) - im / scale).abs());
        }
        println!("{points} points: off by up to {worst:.2}, the tone is {:?}", output[5]);
        // the instructions cut off instead of rounding, up to one unit in each of two steps per stage, halved by the next stage
        assert!(worst < 4.0, "{points} points: {worst}");
        assert!(output[5][0] > 11000);
    }
}
