//! The address map: which peripheral answers at an address, and its clock gate and reset bit. Owner: espsoc.

/// A block of registers. Numbers are zero-based, as in the manual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    /// Nothing there.
    None,
    /// Exists in the chip but not here: reads back what was written, and is reported once.
    Unmodelled,
    /// Wi-Fi and Bluetooth: registers of the radio, its baseband and its MAC.
    Radio,
    // system half
    /// SPI0 (the cache) and SPI1 (commands), both to the flash and the PSRAM.
    FlashSpi(u8),
    Efuse,
    RtcCntl,
    RtcI2c,
    TimerGroup(u8),
    Systimer,
    Syscon,
    Aes,
    Sha,
    Rsa,
    DigitalSignature,
    Hmac,
    System,
    Sensitive,
    Interrupt,
    Extmem,
    MmuTable,
    AssistDebug,
    World,
    PeriBackup,
    // pin half
    Uart(u8),
    Gpio,
    RtcIo,
    Sens,
    IoMux,
    I2s(u8),
    I2c(u8),
    Rmt,
    Pcnt,
    Ledc,
    Mcpwm(u8),
    Spi(u8),
    UsbSerialJtag,
    /// `USB_WRAP`, the pads of USB OTG.
    UsbWrap,
    /// 256 KB, most of it for the FIFOs.
    UsbOtg,
    Gdma,
    ApbAdc,
    LcdCam,
}

pub(crate) const PERIPHERALS: u32 = 0x6000_0000;
pub(crate) const BLOCKS: usize = 0xD1;

/// The peripheral in each 4 KB block from `0x6000_0000` (TRM table 4-3, `soc/reg_base.h`).
pub(crate) static MAP: [Unit; BLOCKS] = map();

const fn map() -> [Unit; BLOCKS] {
    use Unit::{
        Aes, ApbAdc, AssistDebug, DigitalSignature, Efuse, Extmem, FlashSpi, Gdma, Gpio, Hmac, I2c, I2s, Interrupt, IoMux,
        LcdCam, Ledc, Mcpwm, MmuTable, None, Pcnt, PeriBackup, Radio, Rmt, Rsa, RtcCntl, Sensitive, Sha, Spi, Syscon, System,
        Systimer, TimerGroup, Uart, Unmodelled, UsbOtg, UsbSerialJtag, UsbWrap, World,
    };
    let mut map = [None; BLOCKS];
    map[0x00] = Uart(0);
    map[0x02] = FlashSpi(1);
    map[0x03] = FlashSpi(0);
    map[0x04] = Gpio; // sigma delta at + 0xF00
    map[0x05] = Radio; // FE2
    map[0x06] = Radio; // FE
    map[0x07] = Efuse;
    map[0x08] = RtcCntl; // with RTC IO, SENS and RTC I2C, see `unit_at`
    map[0x09] = IoMux;
    map[0x0B] = Unmodelled; // HINF, SDIO slave
    map[0x0C] = Unmodelled; // UHCI1
    map[0x0E] = Radio; // analog master that the radio and the PLL calibration share (`regi2c`)
    map[0x0F] = I2s(0);
    map[0x10] = Uart(1);
    map[0x11] = Radio; // BT
    map[0x13] = I2c(0);
    map[0x14] = Unmodelled; // UHCI0
    map[0x15] = Unmodelled; // SLCHOST
    map[0x16] = Rmt;
    map[0x17] = Pcnt;
    map[0x18] = Unmodelled; // SLC
    map[0x19] = Ledc;
    map[0x1C] = Radio; // NRX
    map[0x1D] = Radio; // BB
    map[0x1E] = Mcpwm(0);
    map[0x1F] = TimerGroup(0);
    map[0x20] = TimerGroup(1);
    // 0x21 and 0x22 are RTC slow memory
    map[0x23] = Systimer;
    map[0x24] = Spi(0);
    map[0x25] = Spi(1);
    map[0x26] = Syscon;
    map[0x27] = I2c(1);
    map[0x28] = Unmodelled; // SD/MMC host
    map[0x2A] = PeriBackup;
    map[0x2B] = Unmodelled; // TWAI
    map[0x2C] = Mcpwm(1);
    map[0x2D] = I2s(1);
    map[0x2E] = Uart(2);
    map[0x31] = Radio; // Bluetooth controller
    map[0x33] = Radio; // Wi-Fi MAC
    map[0x34] = Radio;
    map[0x35] = Radio; // WDEV
    map[0x38] = UsbSerialJtag;
    map[0x39] = UsbWrap;
    map[0x3A] = Aes;
    map[0x3B] = Sha;
    map[0x3C] = Rsa;
    map[0x3D] = DigitalSignature;
    map[0x3E] = Hmac;
    map[0x3F] = Gdma;
    map[0x40] = ApbAdc;
    map[0x41] = LcdCam;
    let mut n = 0x80;
    while n < 0xC0 {
        map[n] = UsbOtg;
        n += 1;
    }
    map[0xC0] = System;
    map[0xC1] = Sensitive;
    map[0xC2] = Interrupt;
    map[0xC4] = Extmem;
    map[0xC5] = MmuTable;
    map[0xCE] = AssistDebug;
    map[0xD0] = World;
    map
}

impl Unit {
    /// The peripheral an address belongs to.
    pub fn at(address: u32) -> Self {
        let unit = MAP.get((address.wrapping_sub(PERIPHERALS) >> 12) as usize).copied().unwrap_or(Self::None);
        if unit != Self::RtcCntl {
            return unit;
        }
        [Self::RtcCntl, Self::RtcIo, Self::Sens, Self::RtcI2c][(address >> 10 & 3) as usize]
    }

    /// Register (0 or 1) and bit in `SYSTEM_PERIP_CLK_EN` and `SYSTEM_PERIP_RST_EN`. `None`: always clocked.
    pub const fn clock_bit(self) -> Option<(usize, u32)> {
        Some(match self {
            Self::FlashSpi(_) => (0, 1),
            Self::Uart(0) => (0, 2),
            Self::I2s(0) => (0, 4),
            Self::Uart(1) => (0, 5),
            Self::Spi(0) => (0, 6),
            Self::I2c(0) => (0, 7),
            Self::Rmt => (0, 9),
            Self::Pcnt => (0, 10),
            Self::Ledc => (0, 11),
            Self::TimerGroup(0) => (0, 13),
            Self::Efuse => (0, 14),
            Self::TimerGroup(_) => (0, 15),
            Self::Spi(_) => (0, 16),
            Self::Mcpwm(0) => (0, 17),
            Self::I2c(_) => (0, 18),
            Self::Mcpwm(_) => (0, 20),
            Self::I2s(_) => (0, 21),
            Self::ApbAdc => (0, 28),
            Self::UsbOtg | Self::UsbWrap => (0, 23),
            Self::Systimer => (0, 29),
            Self::PeriBackup => (1, 0),
            Self::Aes => (1, 1),
            Self::Sha => (1, 2),
            Self::Rsa => (1, 3),
            Self::DigitalSignature => (1, 4),
            Self::Hmac => (1, 5),
            Self::Gdma => (1, 6),
            Self::LcdCam => (1, 8),
            Self::Uart(_) => (1, 9),
            Self::UsbSerialJtag => (1, 10),
            _ => return None,
        })
    }

    pub fn with_clock_bit(register: usize, bit: u32) -> impl Iterator<Item = Self> {
        MAP.iter().copied().filter(move |u| u.clock_bit() == Some((register, bit)))
    }

    /// For people: what the block at this address is, also when it has no model.
    pub fn describe(self, address: u32) -> String {
        match (self, address >> 12 & 0xFF) {
            (Self::Radio, _) => "the radio (Wi-Fi and Bluetooth)".to_owned(),
            (Self::Mcpwm(_), _) => format!("the motor PWM ({})", self.name()),
            (Self::Unmodelled, 0x0B | 0x15 | 0x18) => "the SDIO slave".to_owned(),
            (Self::Unmodelled, 0x0C | 0x14) => "DMA for the UARTs (UHCI)".to_owned(),
            (Self::Unmodelled, 0x28) => "the SD/MMC host".to_owned(),
            (Self::Unmodelled, 0x2B) => "the CAN controller (TWAI)".to_owned(),
            (Self::RtcI2c, _) => "the I2C controller of the ULP".to_owned(),
            (Self::PeriBackup, _) => "the backup of the peripheral registers".to_owned(),
            _ => format!("{} at 0x{:08X}", self.name(), address & !0xFFF),
        }
    }

    pub fn name(self) -> String {
        match self {
            Self::Uart(n) => format!("UART{n}"),
            Self::FlashSpi(n) => format!("SPI{n}"),
            Self::Spi(n) => format!("SPI{}", n + 2),
            Self::I2c(n) => format!("I2C{n}"),
            Self::I2s(n) => format!("I2S{n}"),
            Self::Mcpwm(n) => format!("MCPWM{n}"),
            Self::TimerGroup(n) => format!("timer group {n}"),
            Self::UsbSerialJtag => "USB serial/JTAG".to_owned(),
            Self::UsbOtg | Self::UsbWrap => "USB OTG".to_owned(),
            Self::LcdCam => "the LCD and camera interface".to_owned(),
            other => format!("{other:?}").to_uppercase(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `soc/reg_base.h` of ESP-IDF, which is where the firmware gets its addresses from.
    #[test]
    fn addresses_find_their_peripheral() {
        for (address, unit) in [
            (0x6000_0000, Unit::Uart(0)),
            (0x6000_2000, Unit::FlashSpi(1)),
            (0x6000_3000, Unit::FlashSpi(0)),
            (0x6000_4F00, Unit::Gpio),
            (0x6000_7000, Unit::Efuse),
            (0x6000_80BC, Unit::RtcCntl),
            (0x6000_8400, Unit::RtcIo),
            (0x6000_8800, Unit::Sens),
            (0x6000_8C00, Unit::RtcI2c),
            (0x6000_9000, Unit::IoMux),
            (0x6000_F000, Unit::I2s(0)),
            (0x6001_3000, Unit::I2c(0)),
            (0x6001_F000, Unit::TimerGroup(0)),
            (0x6002_0000, Unit::TimerGroup(1)),
            (0x6002_1000, Unit::None), // memory, not registers
            (0x6002_3000, Unit::Systimer),
            (0x6002_4000, Unit::Spi(0)),
            (0x6002_6000, Unit::Syscon),
            (0x6002_7000, Unit::I2c(1)),
            (0x6002_D000, Unit::I2s(1)),
            (0x6003_8000, Unit::UsbSerialJtag),
            (0x6003_9000, Unit::UsbWrap),
            (0x6003_F000, Unit::Gdma),
            (0x6008_0000, Unit::UsbOtg),
            (0x6008_7000, Unit::UsbOtg),
            (0x600C_2800, Unit::Interrupt),
            (0x600C_5000, Unit::MmuTable),
            (0x600D_0000, Unit::World),
            (0x600D_1000, Unit::None),
            (0x5FFF_FFFC, Unit::None),
        ] {
            assert_eq!(Unit::at(address), unit, "{address:#x}");
        }
    }
}
