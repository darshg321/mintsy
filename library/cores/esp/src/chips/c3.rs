//! ESP32-C3: what it has, and which numbers its signals and interrupt sources have. Registers are in `c3_registers.rs`.
use super::Chip;
use super::c3_registers as registers;
use crate::adc::Figures;
use crate::gpio::signal;
use crate::interrupt::source;
use crate::layout::{Layout, Signals};
use crate::memory::{Region, Spot};
use crate::unit::{BLOCKS, Unit};
use corekit::Access;

/// ESP32-C3 of revision 0.4, with the boot ROM of revision 0.3 (see `rom/NOTICE`), which is the same.
pub static C3: Chip = Chip {
    map: map(),
    rtc_block: [Unit::RtcCntl, Unit::RtcCntl, Unit::Efuse, Unit::Efuse],
    clock_bit,
    layout: Some(layout),
    signals: Some(&SIGNALS),
    sources: Some(&SOURCES),
    function,
    direct_output: |pad| pad != 20,
    direct_input: |pad| pad != 21,
    mux_after_reset,
    // C3 TRM register 5.21 names GPIO18 twice and GPIO4 not at all, `gpio_ll_set_drive_capability` of ESP-IDF has it
    swapped_strengths: 0xF << 2 | 3 << 18,
    usb_pads: [18, 19],
    straps: &[(2, 0), (3, 1), (8, 2), (9, 3)],
    boot_pad: 9,
    download_pads: &[(8, true)],
    forced_download: 1 << 2,
    rom: include_bytes!("../../rom/esp32c3_rev3.bin"),
    sram: 0x6_4000,
    rtc_memory: 0x2000,
    // C3 TRM 3.3: SRAM0 (16 KB, instruction bus only) and SRAM1 (384 KB)
    regions: &[
        Region { address: 0x4000_0000, length: 0x6_0000, spot: Spot::Rom, offset: 0, access: Access::CODE },
        Region { address: 0x3FF0_0000, length: 0x2_0000, spot: Spot::Rom, offset: 0x4_0000, access: Access::READ },
        Region { address: 0x4037_C000, length: 0x6_4000, spot: Spot::Sram, offset: 0, access: Access::CODE_WRITE },
        Region { address: 0x3FC8_0000, length: 0x6_0000, spot: Spot::Sram, offset: 0x4000, access: Access::READ_WRITE },
        Region { address: 0x5000_0000, length: 0x2000, spot: Spot::RtcFast, offset: 0, access: Access::ALL },
    ],
    pages: 128,
    mmu_invalid: 8,
    single_cache: true,
    revision: (0, 4),
    rtc_reset: registers::RTC_RESET,
    system_reset: registers::SYSTEM_RESET,
    gates: ([0xF9C1_E06F, 0], [0, 0x1FE]),
    cache_reset: registers::CACHE_RESET,
    plain: &[
        (0x600C_1000, registers::SENSITIVE),
        (0x600C_E000, registers::ASSIST_DEBUG),
        (0x600D_0000, crate::plain::WORLD),
        (0x6002_6000, registers::SYSCON),
    ],
    random: 0x6002_60B0,
    held_with_rtc: 0x3F,
    held_digital: (0x3F_FFC0, 0),
    wakes_by_rtc_cntl: true,
    slow_crystal: 0,
    brown_out: [3.27, 3.27, 3.27, 3.10, 2.92, 2.76, 2.64, 2.51],
    flash_supply_ohms: 7.5,
    rmt_receivers: 2,
    adc: Figures {
        first_pad: [0, 5],
        channels: [5, 1],
        // `esp_efuse_rtc_calib.c` of ESP-IDF 5.4 for this chip, with eFuses that say "no deviation". One curve for both converters
        // (`curve_fitting_coefficients.c`).
        millivolts: [[400.0, 550.0, 750.0, 1370.0]; 2],
        codes: [[2000.0; 4]; 2],
        initial: [[1000; 4]; 2],
        error: [ERROR; 2],
        by_sens: false,
    },
};

const ERROR: [[f64; 5]; 4] = [
    [-0.225_966_470_500_043, -0.000_726_541_850_194_8, 1.094_104_026_81e-5, 0.0, 0.0],
    [0.422_962_339_260_051_6, -0.000_073_152_749_090_3, 8.816_656_252_1e-6, 0.0, 0.0],
    [-1.017_859_239_236_435, -0.009_715_926_529_915_3, 1.497_940_280_38e-5, 0.0, 0.0],
    [-1.491_226_277_285_045_3, -0.022_854_997_556_409_9, 3.563_919_357_17e-5, -1.799_645_82e-8, 4.204_6e-12],
];

/// C3 TRM table 3.3-3, `soc/reg_base.h`. The four quarters of block 8 are in `rtc_block`.
const fn map() -> [Unit; BLOCKS] {
    let mut map = [Unit::None; BLOCKS];
    map[0x00] = Unit::Uart(0);
    map[0x02] = Unit::FlashSpi(1);
    map[0x03] = Unit::FlashSpi(0);
    map[0x04] = Unit::Gpio;
    map[0x05] = Unit::Radio;
    map[0x06] = Unit::Radio;
    map[0x08] = Unit::RtcCntl;
    map[0x09] = Unit::IoMux;
    map[0x0E] = Unit::Radio;
    map[0x10] = Unit::Uart(1);
    map[0x11] = Unit::Radio;
    map[0x13] = Unit::I2c(0);
    map[0x14] = Unit::Unmodelled; // UHCI0
    map[0x16] = Unit::Rmt;
    map[0x19] = Unit::Ledc;
    map[0x1C] = Unit::Radio;
    map[0x1D] = Unit::Radio;
    map[0x1F] = Unit::TimerGroup(0);
    map[0x20] = Unit::TimerGroup(1);
    map[0x23] = Unit::Systimer;
    map[0x24] = Unit::Spi(0);
    map[0x26] = Unit::Syscon;
    map[0x2B] = Unit::Unmodelled; // TWAI
    map[0x2D] = Unit::I2s(0);
    map[0x31] = Unit::Radio;
    map[0x33] = Unit::Radio;
    map[0x34] = Unit::Radio;
    map[0x35] = Unit::Radio;
    map[0x3A] = Unit::Aes;
    map[0x3B] = Unit::Sha;
    map[0x3C] = Unit::Rsa;
    map[0x3D] = Unit::DigitalSignature;
    map[0x3E] = Unit::Hmac;
    map[0x3F] = Unit::Gdma;
    map[0x40] = Unit::ApbAdc;
    map[0x43] = Unit::UsbSerialJtag;
    map[0xC0] = Unit::System;
    map[0xC1] = Unit::Sensitive;
    map[0xC2] = Unit::Interrupt;
    map[0xC4] = Unit::Extmem;
    map[0xC5] = Unit::MmuTable;
    map[0xCC] = Unit::Sensitive; // XTS_AES, the encryption of the flash: off as long as no eFuse says otherwise
    map[0xCE] = Unit::AssistDebug;
    map[0xD0] = Unit::World;
    map
}

/// `soc/system_reg.h`. eFuse shares its block with the RTC controller, which is always clocked.
fn clock_bit(unit: Unit) -> Option<(usize, u32)> {
    match unit {
        Unit::I2s(_) => Some((0, 21)),
        Unit::UsbSerialJtag => Some((0, 23)),
        Unit::Efuse => None,
        other => other.clock_bit(),
    }
}

fn layout(unit: Unit) -> Option<&'static Layout> {
    Some(match unit {
        Unit::Uart(_) => &registers::UART,
        Unit::Spi(_) => &registers::SPI,
        Unit::Ledc => &registers::LEDC,
        Unit::TimerGroup(_) => &registers::TIMER_GROUP,
        Unit::FlashSpi(_) => &registers::FLASH_SPI,
        Unit::System => &registers::SYSTEM,
        Unit::RtcCntl => &registers::RTC_CNTL,
        Unit::Extmem => &registers::EXTMEM,
        Unit::Rmt => &registers::RMT,
        Unit::ApbAdc => &registers::ADC,
        Unit::Gdma => &registers::GDMA,
        _ => return None,
    })
}

/// Datasheet table 2-4 (IO MUX functions), `soc/io_mux_reg.h`. JTAG has no model.
fn function(pad: usize, select: u32) -> usize {
    let spi = signal::SPI[0];
    match (select, pad) {
        (0, 4..=7) => signal::NONE,
        (0, 12) => 2, // SPIHD, SPIWP, SPICS0, SPICLK, SPID, SPIQ
        (0, 13) => 3,
        (0, 14) => 5,
        (0, 15) => 4,
        (0, 16) => 1,
        (0, 17) => 0,
        (0, 20 | 21) => signal::UART_DATA,
        (0 | 1, _) => signal::GPIO,
        (2, 2) => spi.data[1],
        (2, 4) => spi.data[3],
        (2, 5) => spi.data[2],
        (2, 6) => spi.clock,
        (2, 7) => spi.data[0],
        (2, 10) => spi.select[0],
        _ => signal::NONE,
    }
}

/// Datasheet table 2-1, "After Reset", and its note 4: 10 mA at GPIO2 to GPIO5, which is the same number as 20 mA elsewhere.
fn mux_after_reset(pad: usize) -> u32 {
    let input = matches!(pad, 2..=10 | 12..=17 | 20);
    let up = matches!(pad, 9 | 12..=17 | 20 | 21);
    let strength = if matches!(pad, 18 | 19) { 3 } else { 2 };
    strength << 10 | u32::from(input) << 9 | u32::from(up) << 8
}

/// C3 TRM table 5.11-1, `soc/gpio_sig_map.h`.
static SIGNALS: Signals = Signals::new(&[
    (0, 0, 6),                 // SPI0 and SPI1: Q, D, HD, WP, CLK, CS0
    (6, signal::UART_DATA, 6), // UART0 and UART1
    (12, signal::I2S_MCLK[0], 1),
    (13, signal::I2S_TX[0][0], 1),
    (14, signal::I2S_TX[0][1], 2), // WS and data, out and in
    (16, signal::I2S_RX[0][0], 2),
    (28, signal::DEDICATED[0][0], 8),
    (45, signal::LEDC_OUT, 6),
    (51, signal::RMT, 2),
    (53, signal::I2C_SCL, 1),
    (54, signal::I2C_SDA, 1),
    (55, signal::SIGMA_DELTA, 4),
    (63, signal::SPI[0].clock, 5), // CLK, Q, D, HD, WP
    (68, signal::SPI[0].select[0], 6),
    (74, signal::TWAI, 1),
    (97, signal::PASS.start, 4),
]);

/// C3 TRM table 8.3-1, `soc/interrupts.h`: the source of the chip for each of ours, `source::NONE` for what it does not have.
/// Receiving and sending DMA channels share one.
static SOURCES: [u8; source::COUNT] = sources(&[
    (0, 0, 11), // Wi-Fi and Bluetooth
    (source::GPIO, 16, 2),
    (source::SPI1, 18, 1),
    (source::SPI, 19, 1),
    (source::I2S, 20, 1),
    (source::UART, 21, 2),
    (source::LEDC, 23, 1),
    (source::EFUSE, 24, 1),
    (source::TWAI, 25, 1),
    (source::USB_SERIAL_JTAG, 26, 1),
    (source::RTC_CORE, 27, 1),
    (source::RMT, 28, 1),
    (source::I2C, 29, 1),
    (source::TIMER_GROUP, 32, 1),
    (source::TIMER_GROUP + 2, 33, 1),
    (source::TIMER_GROUP + 3, 34, 1),
    (source::TIMER_GROUP + 5, 35, 1),
    (source::CACHE_ILLEGAL, 36, 1),
    (source::SYSTIMER, 37, 3),
    (source::SPI_MEM_REJECT, 40, 1),
    (source::APB_ADC, 43, 1),
    (source::DMA_IN, 44, 3),
    (source::DMA_OUT, 44, 3),
    (source::RSA, 47, 1),
    (source::AES, 48, 1),
    (source::SHA, 49, 1),
    (source::FROM_CPU, 50, 4),
    (source::ASSIST_DEBUG, 54, 1),
    (source::CACHE_CORE, 61, 1),
]);

const fn sources(rows: &[(usize, u8, u8)]) -> [u8; source::COUNT] {
    let mut table = [source::NONE; source::COUNT];
    let mut row = 0;
    while row < rows.len() {
        let (ours, theirs, count) = rows[row];
        let mut n = 0;
        while n < count {
            table[ours + n as usize] = theirs + n;
            n += 1;
        }
        row += 1;
    }
    table
}
