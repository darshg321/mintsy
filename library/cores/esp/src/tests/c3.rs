//! The ESP32-C3: whether its own numbers for registers, signals and interrupts reach the peripherals. The offsets and bits here are
//! those of the C3 TRM, written out by hand; the tables of the crate come from the headers of ESP-IDF.
use crate::bench;
use crate::clock::TICK_HZ;
use crate::gpio::{Pad, signal};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::rig::{models, part, resistors};
use crate::soc::Soc;
use crate::unit::{BLOCKS, PERIPHERALS};
use board::PartSpec;
use corekit::{Bus, Width};
use serde_json::json;

const SYSTEM: u32 = 0x600C_0000;
const MATRIX: u32 = 0x600C_2000;
const GPIO: u32 = 0x6000_4000;
const UART1: u32 = 0x6001_0000;

struct Bench(Soc, Memory);

impl Bench {
    fn new(parts: &[PartSpec]) -> Self {
        let (soc, mem) = bench::of(&crate::C3, parts, models);
        let mut bench = Self(soc, mem);
        bench.gates();
        bench
    }
    /// All clocks on, nothing in reset.
    fn gates(&mut self) {
        for (offset, value) in [(0x10, u32::MAX), (0x14, u32::MAX), (0x18, 0), (0x1C, 0)] {
            self.write(SYSTEM + offset, value);
        }
    }
    fn write(&mut self, address: u32, value: u32) {
        self.0.write_word(&mut self.1, address, value).unwrap();
    }
    fn read(&mut self, address: u32) -> u32 {
        self.0.read_word(&mut self.1, address).unwrap()
    }
    fn run(&mut self, microseconds: u64) {
        let until = self.0.now + TICK_HZ / 1_000_000 * microseconds;
        self.0.run_events(&mut self.1, until);
    }
}

/// C3 TRM 1.5.2: enabled, priority above zero and not below the threshold; the highest priority first, then the lowest number.
#[test]
fn interrupts_have_priorities_and_edges_are_kept() {
    let mut bench = Bench::new(&[]);
    let from_cpu = |n: u32| (SYSTEM + 0x28 + 4 * n, MATRIX + 4 * (50 + n));
    for (n, input) in [(0, 5), (1, 9), (2, 7)] {
        bench.write(from_cpu(n).1, input);
        bench.write(MATRIX + 0x114 + 4 * input, [3, 3, 2][n as usize]);
    }
    for n in 0..3 {
        bench.write(from_cpu(n).0, 1);
    }
    assert_eq!(bench.0.matrix.lines[0], 0, "nothing is enabled");
    bench.write(MATRIX + 0x104, 1 << 5 | 1 << 7 | 1 << 9);
    assert_eq!((bench.0.matrix.lines[0], bench.read(MATRIX + 0x110)), (1 << 5 | 1 << 7 | 1 << 9, 1 << 5 | 1 << 7 | 1 << 9));
    assert_eq!(bench.0.claim(0, 1 << 5 | 1 << 7 | 1 << 9), 5);
    bench.write(MATRIX + 0x114 + 4 * 9, 4);
    assert_eq!(bench.0.claim(0, 1 << 5 | 1 << 7 | 1 << 9), 9);
    bench.write(MATRIX + 0x194, 3);
    assert_eq!(bench.0.matrix.lines[0], 1 << 5 | 1 << 9);
    // INTR_STATUS_1: sources 32 to 61
    assert_eq!(bench.read(MATRIX + 0xFC), 0b111 << (50 - 32));

    // an edge stays until CPU_INT_CLEAR, whatever the source does
    bench.write(from_cpu(1).0, 0);
    bench.write(MATRIX + 0x108, 1 << 9);
    bench.write(from_cpu(1).0, 1);
    bench.write(from_cpu(1).0, 0);
    assert_eq!(bench.0.matrix.lines[0], 1 << 5 | 1 << 9);
    bench.write(MATRIX + 0x10C, 1 << 9);
    bench.write(MATRIX + 0x10C, 0);
    assert_eq!(bench.0.matrix.lines[0], 1 << 5);
}

/// C3 TRM table 5.11-1: U1TXD is output 9, U1RXD input 9, LEDC channel 0 output 45.
#[test]
fn signals_find_their_pads() {
    let mut bench = Bench::new(&[]);
    let pin = |bench: &Bench, pad: usize| bench.0.gpio.pin(pad);
    bench.write(GPIO + 0x554 + 4 * 5, 9);
    bench.write(GPIO + 0x554 + 4 * 6, 45);
    bench.write(GPIO + 0x24, 1 << 5 | 1 << 6); // ENABLE_W1TS
    assert_eq!(bench.0.gpio.output_pad(signal::LEDC_OUT), None, "after a reset GPIO4 to GPIO7 are JTAG");
    for pad in [5, 6] {
        bench.write(0x6000_9004 + 4 * pad, 1 << 12);
    }
    assert_eq!(bench.0.gpio.output_pad(signal::UART_DATA + 3), pin(&bench, 5));
    assert_eq!(bench.0.gpio.output_pad(signal::LEDC_OUT), pin(&bench, 6));
    bench.write(GPIO + 0x154 + 4 * 9, 1 << 6 | 4); // from GPIO4, through the matrix
    bench.write(0x6000_9004 + 4 * 4, 1 << 12 | 1 << 9); // IO MUX: GPIO, input on
    assert_eq!(bench.0.gpio.input_pad(signal::UART_DATA + 3), pin(&bench, 4));
    assert_eq!((bench.read(GPIO + 0x554 + 4 * 6), bench.read(GPIO + 0x154 + 4 * 9)), (45, 0x44));
    assert_eq!(bench.read(GPIO + 0x554), 0x80, "after a reset every pad is a plain output");
    // after a reset GPIO21 is U0TXD, by IO MUX (datasheet table 2-4)
    assert_eq!(bench.0.gpio.output_pad(signal::UART_DATA), pin(&bench, 21));
}

/// UART_CONF1 and the interrupt of the receiver's time-out, which all lie one or two bits lower than in the ESP32-S3.
#[test]
fn a_uart_hears_itself() {
    let mut bench = Bench::new(&[]);
    bench.write(UART1 + 0x20, 0x1000_001C | 1 << 14); // CONF0: 8N1, loopback
    bench.write(UART1 + 0x78, 0x0370_0000); // CLK_CONF: the crystal, 40 MHz
    bench.write(UART1 + 0x14, 347); // 115200 baud
    bench.write(UART1 + 0x24, 3); // CONF1: RXFIFO_FULL at 3
    for byte in *b"abc" {
        bench.write(UART1, u32::from(byte));
    }
    bench.run(200);
    assert_eq!(bench.read(UART1 + 0x04) & 1, 0, "two of three");
    bench.run(100);
    assert_eq!(bench.read(UART1 + 0x04) & 1, 1);
    assert_eq!([bench.read(UART1), bench.read(UART1), bench.read(UART1)], [97, 98, 99]);
}

/// The table has 128 entries of 9 bits; bit 8 says that there is nothing (`soc/ext_mem_defs.h`).
#[test]
fn flash_appears_in_both_windows() {
    let mut bench = Bench::new(&[]);
    bench.1.block_mut(bench.0.blocks.flash, 0x2_0010..0x2_0014).unwrap().copy_from_slice(&[1, 2, 3, 4]);
    for index in 0..128 {
        bench.write(0x600C_5000 + 4 * index, 1 << 8);
    }
    assert_eq!(bench.read(0x600C_5004), 1 << 8);
    bench.write(0x600C_5004, 2);
    let see = |bench: &mut Bench, address| {
        bench.0.read(&mut bench.1, 0, address, Width::Word, 0).ok().zip(bench.1.read_u32(address).ok())
    };
    bench.write(0x600C_4004, 0); // ICACHE_CTRL1: neither bus is shut
    bench.write(0x600C_4000, 1); // ICACHE_CTRL
    assert_eq!(bench.1.read_u32(0x3C01_0010), Ok(0x0403_0201));
    assert_eq!(bench.1.read_u32(0x4201_0010), Ok(0x0403_0201));
    bench.write(0x600C_4004, 2);
    assert!(bench.1.read_u32(0x3C01_0010).is_err() && bench.1.read_u32(0x4201_0010).is_ok());
    assert_eq!(see(&mut bench, 0x3C80_0000), None, "the window ends after 8 MB");
}

/// ONETIME_SAMPLE as `adc_oneshot_ll` uses it, and the calibration of `esp_efuse_rtc_calib.c`: 2000 at 750 mV with ATTEN2, less what
/// the converter is off.
#[test]
fn a_single_conversion_reads_the_voltage_at_the_pad() {
    let divider = [("3V3", "GPIO3", 34e3), ("GPIO3", "GND", 10e3)];
    let mut parts = resistors(&divider);
    parts.push(part("PS1", "Supply", &[("OUT", "3V3"), ("GND", "GND")], &json!({})));
    let mut bench = Bench::new(&parts);
    let adc = 0x6004_0000;
    bench.write(adc + 0x20, 1 << 31 | 3 << 25 | 2 << 23);
    bench.write(adc + 0x20, 1 << 31 | 1 << 29 | 3 << 25 | 2 << 23);
    assert_eq!(bench.read(adc + 0x44), 0);
    bench.run(10);
    assert_eq!(bench.read(adc + 0x44), 1 << 31, "ADC1_DONE");
    let raw = bench.read(adc + 0x2C) & 0xFFF;
    assert!((1980..=2000).contains(&raw), "{raw}"); // 750 mV
}

/// C3 TRM 1.4 and 5.11: output enable, input and output of the eight dedicated GPIOs are registers of the CPU.
#[test]
fn the_cpu_moves_pins_directly() {
    let mut bench = Bench::new(&[]);
    bench.write(GPIO + 0x554 + 4 * 10, 28 + 3); // cpu_gpio_out3
    bench.write(0x6000_9004 + 4 * 10, 1 << 12 | 1 << 9);
    bench.write(GPIO + 0x154 + 4 * 28, 1 << 6 | 0xA); // cpu_gpio_in0
    let Bench(soc, mem) = &mut bench;
    assert!(soc.csr_write(mem, 0, 0x805, 1 << 3, 0) && soc.csr_write(mem, 0, 0x803, 1 << 3, 0));
    bench.run(1);
    let Bench(soc, mem) = &mut bench;
    assert_eq!([0x803, 0x804, 0x805].map(|number| soc.csr_read(mem, 0, number, 0)), [Some(8), Some(1), Some(8)]);
    assert!(!soc.csr_write(mem, 0, 0x804, 0, 0));
}

#[test]
fn random_numbers_come_from_syscon() {
    let mut bench = Bench::new(&[]);
    assert_ne!(bench.read(0x6002_60B0), bench.read(0x6002_60B0));
}

/// As for the ESP32-S3 in `soc.rs`: whatever `is_steady` promises has to hold, and no register can stop the simulator.
#[test]
fn every_register_can_be_touched() {
    for value in [0, u32::MAX, 0x8000_0001, 0x5A5A_A5A5] {
        let mut bench = Bench::new(&[]);
        for address in (PERIPHERALS..PERIPHERALS + (BLOCKS as u32) * 0x1000).step_by(4) {
            if address & !0xF == SYSTEM + 0x10 {
                continue;
            }
            if address & 0xFFF == 0 {
                bench.gates();
            }
            let first = bench.0.read_word(&mut bench.1, address);
            if bench.0.is_steady(address) {
                let next = bench.0.events.next();
                bench.0.now += (next - bench.0.now).min(TICK_HZ / 10) / 2;
                assert_eq!(bench.0.read_word(&mut bench.1, address), first, "{address:#x}");
            }
            let _ = bench.0.write_word(&mut bench.1, address, value);
            let _ = bench.0.read_word(&mut bench.1, address);
            bench.run(1);
        }
    }
}

/// Datasheet table 2-1, note 4: 10 mA at GPIO2 to GPIO5, 20 mA at most others. The driver writes 1 for 20 mA at the first ones.
#[test]
fn some_pads_count_their_strength_differently() {
    let mut bench = Bench::new(&[]);
    let mut ohms = |pad: usize, strength: Option<u32>| {
        let mux = 0x6000_9004 + 4 * pad as u32;
        let (config, selected) = (bench.read(mux) & !(7 << 12) | 1 << 12, 1 << pad);
        bench.write(mux, strength.map_or(config, |strength| config & !(3 << 10) | strength << 10));
        bench.write(GPIO + 0x24, selected); // ENABLE_W1TS
        match bench.0.gpio.state(pad) {
            Pad::Drives(_, ohms) => ohms,
            other => panic!("{other:?}"),
        }
    };
    let [ten, twenty] = [66.0, 33.0];
    assert_eq!([4, 5, 6, 17].map(|pad| ohms(pad, None)), [ten, ten, twenty, twenty]);
    assert_eq!([4, 6, 17].map(|pad| ohms(pad, Some(1))), [twenty, ten, ten]);
}

/// SPI2 on its own pads by IO MUX (datasheet table 2-4) has a model, and JTAG has none.
#[test]
fn only_functions_without_a_model_are_reported() {
    let mut bench = Bench::new(&[]);
    for pad in [2, 4, 5, 6, 7, 10] {
        bench.write(0x6000_9004 + 4 * pad, 1 << 12);
        bench.write(0x6000_9004 + 4 * pad, 2 << 12 | 1 << 9);
    }
    assert_eq!(bench.0.fabric.findings().len(), 0, "{:?}", bench.0.fabric.findings());
    bench.write(0x6000_9004 + 4 * 6, 0);
    assert_eq!(bench.0.fabric.findings().len(), 1);
}

/// `spimem_flash_ll_suspend` and `_resume`: PES and PER are in the register at 0x9C, the codes 75h and 7Ah in the one behind it.
#[test]
fn an_erase_can_be_suspended_and_goes_on() {
    const SPI1: u32 = 0x6000_2000;
    let mut bench = Bench::new(&[]);
    for bit in [30, 24] {
        bench.write(SPI1, 1 << bit); // write enable, sector erase
    }
    let left = |bench: &Bench| bench.0.memories.flash.busy_until() - bench.0.now;
    let whole = left(&bench);
    assert_eq!(bench.read(SPI1 + 0xA0) & 0xFFFF, 0x757A);
    bench.write(SPI1 + 0xA0, 5 << 16 | 0x757A);
    assert_eq!((left(&bench), bench.read(SPI1 + 0xA0)), (whole, 5 << 16 | 0x757A));
    bench.write(SPI1 + 0x9C, 1 << 1);
    assert!(left(&bench) < whole / 100);
    bench.run(25); // tSUS of the flash is 20 us
    bench.write(SPI1 + 0x9C, 1 << 0);
    assert!(left(&bench) > whole / 100 * 99);
}

/// The interrupt watchdog as `mwdt_ll` of ESP-IDF sets it up for this chip: the crystal by 20000 gives half a millisecond.
#[test]
fn a_watchdog_counts_the_crystal() {
    const GROUP1: u32 = 0x6002_0000;
    let mut bench = Bench::new(&[]);
    for (offset, value) in
        [(0x64, 0x50D8_3AA1), (0x4C, 20_000 << 16), (0x50, 600), (0x70, 2), (0x48, 1 << 31 | 1 << 29 | 1 << 21)]
    {
        bench.write(GROUP1 + offset, value);
    }
    bench.run(299_000);
    assert!(!bench.0.matrix.level(source::TIMER_GROUP + 5));
    bench.run(2_000);
    assert!(bench.0.matrix.level(source::TIMER_GROUP + 5));
}
