//! STM32F405: peripherals, the `Soc` that puts them on the core's bus, and `Stm32f4`, the whole chip as a
//! `Processor` of a board. Register behaviour follows the reference manual RM0090, pins and typical values the datasheet
//! DS8626.
//!
//! Time inside the chip is counted in HCLK cycles, because every bus and timer clock is a whole fraction of
//! HCLK. Only the board, USB and the watchdog clocks live in nanoseconds.
mod adc;
mod alternate;
mod clock;
mod dma;
mod events;
mod exti;
mod firmware;
mod flash;
mod gpio;
mod i2c;
mod machine;
mod misc;
mod otg;
mod paced;
mod pwm;
mod rcc;
mod rtc;
mod soc;
mod spi;
#[cfg(test)]
mod tests;
mod timer;
mod timer_bus;
mod usart;
mod watchdog;

pub use firmware::Firmware;
pub use machine::Stm32f4;
pub use otg::OtgFs;
pub use rcc::ResetCause;
pub use soc::Soc;
