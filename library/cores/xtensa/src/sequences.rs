//! Division and square root as programs do them: the instruction sequences that GCC links into every ESP32-S3 program, run
//! on the simulated core and compared with the host's arithmetic, which is IEEE 754 too.
//!
//! Espressif's QEMU gives the IEEE 754 results for the first two as well (3361 cases of each, `.spike/xtensa/q/seq.py`). For the
//! two short ones it is no reference: its guesses RECIP0.S and RSQRT0.S are zero, and so are all results.

use crate::replay::{CODE, EXIT, NoBus, jump, memory};
use crate::softfloat::{DIVIDE_BY_ZERO, INEXACT, INVALID, OVERFLOW, SIGN, UNDERFLOW};
use crate::{Core, Cpu, Memory, sr};

// Machine code of the functions in libgcc.a of esp-x32 2512 (GCC 15.2.0, multilib esp32s3): `objcopy -O binary -j .text`.
const DIVSF3: &str = "3621005012fa5023fa7032fab042fa3051fa30546a0063fa0072fab021fa60656a3051fa3000fa6082fa60546a30086ad071fa60656a00846a30\
                      31fa60346a60086a6022fa60636a00246af007fae067fa60027a4020fa1df0";
const SQRTF: &str = "3621005012fa9021fa3030fa20326ab041fa3003fae040fa40036ab031fa6053fa20206a3000fa3060fa3070fa20056a40626a3043fa20746a00\
                     306a20466a6027fa20036a70746ac021fab011fa00106a6037faf002fae032fa30017a4020fa1df0";
const RECIPSF2: &str = "3621005012fa8001fa3021fa00215a20006a3021fa00215a20006a4020fa1df0";
const RSQRTSF2: &str = "3621005012faa001fa00212a3033fa00432a3051fa00525a50046a00212a00132a3031fa00325a30016a4020fa1df0";

const FUNCTION: u32 = CODE + 16;

struct Machine {
    cpu: Cpu,
    mem: Memory,
}

impl Machine {
    fn new(function: &str) -> Self {
        let mut mem = memory();
        let code: Vec<u8> = function.split_whitespace().flat_map(crate::replay::hex).collect();
        // call8 FUNCTION; j EXIT
        mem.write(CODE, &[0xE5, 0, 0]).unwrap();
        mem.write(CODE + 3, &jump(CODE + 3, EXIT)).unwrap();
        mem.write(FUNCTION, &code).unwrap();
        let mut cpu = Cpu::new(0);
        cpu.write_special(sr::PS, 0x4_0000, 0);
        cpu.write_special(sr::CPENABLE, 1, 0);
        Self { cpu, mem }
    }

    /// The result and the flags.
    fn call(&mut self, a: u32, b: u32) -> (u32, u32) {
        self.cpu.set_fsr(0);
        self.cpu.set_reg(10, a);
        self.cpu.set_reg(11, b);
        self.cpu.set_pc(CODE);
        self.cpu.run(&mut self.mem, &mut NoBus, self.cpu.cycles() + 200);
        assert_eq!(self.cpu.pc(), EXIT);
        (self.cpu.reg(10), self.cpu.fsr)
    }
}

const SPECIAL: [u32; 24] = [
    0,
    SIGN,
    1,
    2,
    3,
    0x0040_0000,
    0x007F_FFFF,
    0x807F_FFFF,
    0x0080_0000,
    0x0080_0001,
    0x3F7F_FFFF,
    0x3F80_0000,
    0xBF80_0000,
    0x3F80_0001,
    0x4040_0000,
    0x4B80_0000,
    0x7E80_0000,
    0x7F00_0000,
    0x7F7F_FFFF,
    0x7F80_0000,
    0xFF80_0000,
    0x7FC0_0000,
    0xFFC1_2345,
    0x7F81_2345, // signalling
];

/// Bits of all kinds, about one in nine of them denormal, infinite or NaN.
fn random(state: &mut u64) -> u32 {
    *state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
    let bits = (*state >> 32) as u32;
    match bits & 63 {
        0..=3 => (bits >> 6) & 0x807F_FFFF | bits & SIGN,
        4..=6 => SPECIAL[(bits >> 8) as usize % SPECIAL.len()],
        // exponents near one, where quotients are ordinary
        7..=40 => bits & 0x807F_FFFF | (112 + (bits >> 26 & 31)) << 23,
        _ => bits,
    }
}

fn operands(count: usize) -> impl Iterator<Item = (u32, u32)> {
    let mut state = 1;
    let pairs = SPECIAL.iter().flat_map(|&a| SPECIAL.iter().map(move |&b| (a, b)));
    pairs.chain((0..count).map(move |_| (random(&mut state), random(&mut state))))
}

/// Exactly the host's result (any NaN for a NaN), and the flags that IEEE 754 asks for. `exact` says whether nothing was rounded.
fn check(name: &str, inputs: (u32, u32), (result, flags): (u32, u32), expected: f32, special: u32, exact: bool) {
    let same = if expected.is_nan() { f32::from_bits(result).is_nan() } else { result == expected.to_bits() };
    let finite = expected.is_finite();
    let wanted = match special {
        0 if exact || expected.is_nan() => 0,
        0 if !finite => OVERFLOW | INEXACT,
        // tininess after rounding: below the smallest normal number, or rounded up to it, which `check` leaves to the caller
        0 if expected.abs() < f32::MIN_POSITIVE => UNDERFLOW | INEXACT,
        0 => INEXACT,
        flag => flag,
    };
    assert!(
        same && flags == wanted,
        "{name} of {:08x} {:08x}: {result:08x} flags {flags:x}, not {:08x} flags {wanted:x}",
        inputs.0,
        inputs.1,
        expected.to_bits()
    );
}

fn signalling(bits: u32) -> bool {
    f32::from_bits(bits).is_nan() && bits & (1 << 22) == 0
}

#[test]
fn division_is_correctly_rounded() {
    let mut machine = Machine::new(DIVSF3);
    let mut inexact = 0;
    for (a, b) in operands(40_000) {
        let (x, y) = (f32::from_bits(a), f32::from_bits(b));
        let quotient = x / y;
        let special = if signalling(a) || signalling(b) || quotient.is_nan() && !x.is_nan() && !y.is_nan() {
            INVALID
        } else if y == 0.0 && x.is_finite() {
            DIVIDE_BY_ZERO
        } else {
            0
        };
        // a product of two floats is exact in double precision
        let exact = !x.is_finite() || y.is_infinite() || f64::from(quotient) * f64::from(y) == f64::from(x);
        if quotient.abs() == f32::MIN_POSITIVE && !exact {
            continue; // whether that is an underflow depends on one more bit
        }
        inexact += usize::from(!exact);
        check("division", (a, b), machine.call(a, b), quotient, special, exact);
    }
    assert!(inexact > 20_000);
}

#[test]
fn square_root_is_correctly_rounded() {
    let mut machine = Machine::new(SQRTF);
    for (a, _) in operands(40_000) {
        let x = f32::from_bits(a);
        let root = x.sqrt();
        let special = if signalling(a) || root.is_nan() && !x.is_nan() { INVALID } else { 0 };
        let exact = !x.is_finite() || f64::from(root) * f64::from(root) == f64::from(x);
        check("square root", (a, 0), machine.call(a, 0), root, special, exact);
    }
}

/// How far a result is from the exact value, in units of its last place.
fn error(result: u32, exact: f64) -> f64 {
    let ulp = f64::from(f32::from_bits((exact as f32).to_bits() & 0x7F80_0000)) / f64::from(1 << 23);
    (f64::from(f32::from_bits(result)) - exact).abs() / ulp
}

/// `__recipsf2` and `__rsqrtsf2` (used with -ffast-math) refine a guess twice and are not exact. Each step squares the relative error
/// of the guess, which is below 2^-7, so only the rounding of the last step is left: half a unit, and for the square root
/// up to one more, because the product of number and guess is rounded as well. The guesses of the hardware differ in bits that
/// are lost on the way. Zeros, infinities and denormals are left out: what the hardware makes of them is not documented.
#[test]
fn fast_reciprocals_are_as_good_as_the_method_allows() {
    let (mut recip, mut rsqrt) = (Machine::new(RECIPSF2), Machine::new(RSQRTSF2));
    let (mut worst_recip, mut worst_rsqrt, mut cases) = (0.0f64, 0.0f64, 0);
    for (a, _) in operands(40_000) {
        let x = f32::from_bits(a);
        if !x.is_normal() || !x.recip().is_normal() {
            continue;
        }
        cases += 1;
        worst_recip = worst_recip.max(error(recip.call(a, 0).0, f64::from(x).recip()));
        let positive = a & !SIGN;
        worst_rsqrt = worst_rsqrt.max(error(rsqrt.call(positive, 0).0, f64::from(x.abs()).sqrt().recip()));
    }
    println!("{cases} cases, off by up to {worst_recip:.3} and {worst_rsqrt:.3}");
    assert!(cases > 20_000 && worst_recip < 0.51 && worst_rsqrt < 1.51, "{worst_recip} {worst_rsqrt}");
}
