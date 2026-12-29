//! When each part of the chip next needs attention.
pub(crate) use corekit::NEVER;

pub(crate) type Events = corekit::Events<{ slot::COUNT }>;

/// Slot numbers. Arrays of peripherals use `SPI + n` and so on.
pub(crate) mod slot {
    pub const BOARD: usize = 0;
    pub const USB: usize = 1;
    pub const RCC: usize = 2;
    pub const FLASH: usize = 3;
    pub const RTC: usize = 4;
    pub const WWDG: usize = 5;
    pub const COPY: usize = 6;
    pub const SPI: usize = 7;
    pub const I2C: usize = SPI + crate::chip::SPIS;
    pub const USART: usize = I2C + crate::chip::I2CS;
    pub const ADC: usize = USART + crate::chip::USARTS;
    pub const TIM: usize = ADC + crate::chip::ADCS;
    pub const COUNT: usize = TIM + crate::chip::TIMS;
}
