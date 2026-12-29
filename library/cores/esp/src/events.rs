//! When each part of the chip next needs attention.
pub(crate) use corekit::NEVER;

pub(crate) type Events = corekit::Events<{ slot::COUNT }>;

/// Slot numbers. Arrays of peripherals use `UART + n` and so on. `Soc::run_events` says who gets which.
pub(crate) mod slot {
    // system half
    pub const BOARD: usize = 0;
    pub const RTC: usize = 1;
    pub const SYSTIMER: usize = 2;
    pub const TIMER_GROUP: usize = 3; // 2
    pub const FREE: usize = 5;
    pub const CRYPTO: usize = 6;
    pub const SYSTEM: usize = 7;
    // pin half
    pub const GPIO: usize = 8;
    pub const UART: usize = 9; // 3
    pub const I2C: usize = 12; // 2
    pub const SPI: usize = 14; // 2
    pub const GDMA: usize = 16; // 5 channels
    pub const I2S: usize = 21; // 2
    pub const LEDC: usize = 23;
    pub const RMT: usize = 24;
    pub const PCNT: usize = 25;
    pub const MCPWM: usize = 26; // 2
    pub const ADC: usize = 28;
    pub const USB: usize = 29;
    pub const LCD_CAM: usize = 30;
    pub const USB_OTG: usize = 31;
    pub const COUNT: usize = 32;
}
