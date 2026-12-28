//! Which peripheral signal a pad carries for each alternate function number (DS8626 table 9, ports A to E;
//! signals without a model are left out).

/// A peripheral signal. Numbers are zero-based: `SpiSck(0)` is `SPI1_SCK`, `Channel(7, 2)` is `TIM8_CH3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signal {
    None,
    SpiSck(u8),
    SpiMiso(u8),
    SpiMosi(u8),
    SpiNss(u8),
    I2cScl(u8),
    I2cSda(u8),
    UsartTx(u8),
    UsartRx(u8),
    /// Timer, channel.
    Channel(u8, u8),
    /// The complementary output `TIMx_CHyN`.
    Inverted(u8, u8),
    UsbDm,
    UsbDp,
}

impl Signal {
    pub const COUNT: usize = 145;

    pub fn index(self) -> usize {
        let at = |base: usize, n: u8| base + usize::from(n);
        match self {
            Self::None => 0,
            Self::SpiSck(n) => at(1, n),
            Self::SpiMiso(n) => at(4, n),
            Self::SpiMosi(n) => at(7, n),
            Self::SpiNss(n) => at(10, n),
            Self::I2cScl(n) => at(13, n),
            Self::I2cSda(n) => at(16, n),
            Self::UsartTx(n) => at(19, n),
            Self::UsartRx(n) => at(25, n),
            Self::Channel(t, c) => at(31, t * 4 + c),
            Self::Inverted(t, c) => at(87, t * 4 + c),
            Self::UsbDm => 143,
            Self::UsbDp => 144,
        }
    }

    /// As printed in the reference manual, e.g. `SPI1_SCK`.
    pub fn name(self) -> String {
        let uart = |n: u8| if matches!(n, 3 | 4) { format!("UART{}", n + 1) } else { format!("USART{}", n + 1) };
        match self {
            Self::None => String::new(),
            Self::SpiSck(n) => format!("SPI{}_SCK", n + 1),
            Self::SpiMiso(n) => format!("SPI{}_MISO", n + 1),
            Self::SpiMosi(n) => format!("SPI{}_MOSI", n + 1),
            Self::SpiNss(n) => format!("SPI{}_NSS", n + 1),
            Self::I2cScl(n) => format!("I2C{}_SCL", n + 1),
            Self::I2cSda(n) => format!("I2C{}_SDA", n + 1),
            Self::UsartTx(n) => uart(n) + "_TX",
            Self::UsartRx(n) => uart(n) + "_RX",
            Self::Channel(t, c) => format!("TIM{}_CH{}", t + 1, c + 1),
            Self::Inverted(t, c) => format!("TIM{}_CH{}N", t + 1, c + 1),
            Self::UsbDm => "OTG_FS_DM".to_owned(),
            Self::UsbDp => "OTG_FS_DP".to_owned(),
        }
    }
}

const A: u8 = 0;
const B: u8 = 1;
const C: u8 = 2;
const D: u8 = 3;
const E: u8 = 4;

/// `TIMx_CHy`, numbered as in the datasheet.
const fn ch(timer: u8, channel: u8) -> Signal {
    Signal::Channel(timer - 1, channel - 1)
}
const fn chn(timer: u8, channel: u8) -> Signal {
    Signal::Inverted(timer - 1, channel - 1)
}

pub(crate) fn alternate(port: u8, pin: u8, function: u8) -> Signal {
    use Signal::{I2cScl, I2cSda, None, SpiMiso, SpiMosi, SpiNss, SpiSck, UsartRx, UsartTx};
    match (function, port, pin) {
        (1, A, 0 | 5 | 15) => ch(2, 1),
        (1, A, 1) | (1, B, 3) => ch(2, 2),
        (1, A, 2) | (1, B, 10) => ch(2, 3),
        (1, A, 3) | (1, B, 11) => ch(2, 4),
        (1, A, 8) | (1, E, 9) => ch(1, 1),
        (1, A, 9) | (1, E, 11) => ch(1, 2),
        (1, A, 10) | (1, E, 13) => ch(1, 3),
        (1, A, 11) | (1, E, 14) => ch(1, 4),
        (1, A, 7) | (1, B, 13) | (1, E, 8) => chn(1, 1),
        (1, B, 0 | 14) | (1, E, 10) => chn(1, 2),
        (1, B, 1 | 15) | (1, E, 12) => chn(1, 3),

        (2, A, 0..=3) => ch(5, pin + 1),
        (2, A | C, 6) | (2, B, 4) => ch(3, 1),
        (2, A | C, 7) | (2, B, 5) => ch(3, 2),
        (2, B, 0) | (2, C, 8) => ch(3, 3),
        (2, B, 1) | (2, C, 9) => ch(3, 4),
        (2, B, 6..=9) => ch(4, pin - 5),
        (2, D, 12..=15) => ch(4, pin - 11),

        (3, A, 2) | (3, E, 5) => ch(9, 1),
        (3, A, 3) | (3, E, 6) => ch(9, 2),
        (3, B, 8) => ch(10, 1),
        (3, B, 9) => ch(11, 1),
        (3, C, 6..=9) => ch(8, pin - 5),
        (3, A, 5 | 7) => chn(8, 1),
        (3, B, 0 | 14) => chn(8, 2),
        (3, B, 1 | 15) => chn(8, 3),

        (4, B, 6 | 8) => I2cScl(0),
        (4, B, 7 | 9) => I2cSda(0),
        (4, B, 10) => I2cScl(1),
        (4, B, 11) => I2cSda(1),
        (4, A, 8) => I2cScl(2),
        (4, C, 9) => I2cSda(2),

        (5, A, 5) | (5, B, 3) => SpiSck(0),
        (5, A, 6) | (5, B, 4) => SpiMiso(0),
        (5, A, 7) | (5, B, 5) => SpiMosi(0),
        (5, A, 4 | 15) => SpiNss(0),
        (5, B, 10 | 13) => SpiSck(1),
        (5, B, 14) | (5, C, 2) => SpiMiso(1),
        (5, B, 15) | (5, C, 3) => SpiMosi(1),
        (5, B, 9 | 12) => SpiNss(1),

        (6, B, 3) | (6, C, 10) => SpiSck(2),
        (6, B, 4) | (6, C, 11) => SpiMiso(2),
        (6, B, 5) | (6, C, 12) => SpiMosi(2),
        (6, A, 4 | 15) => SpiNss(2),

        (7, A, 9) | (7, B, 6) => UsartTx(0),
        (7, A, 10) | (7, B, 7) => UsartRx(0),
        (7, A, 2) | (7, D, 5) => UsartTx(1),
        (7, A, 3) | (7, D, 6) => UsartRx(1),
        (7, B | C, 10) | (7, D, 8) => UsartTx(2),
        (7, B | C, 11) | (7, D, 9) => UsartRx(2),

        (8, A, 0) | (8, C, 10) => UsartTx(3),
        (8, A, 1) | (8, C, 11) => UsartRx(3),
        (8, C, 12) => UsartTx(4),
        (8, D, 2) => UsartRx(4),
        (8, C, 6) => UsartTx(5),
        (8, C, 7) => UsartRx(5),

        (9, A, 6) => ch(13, 1),
        (9, A, 7) => ch(14, 1),
        (9, B, 14) => ch(12, 1),
        (9, B, 15) => ch(12, 2),

        (10, A, 11) => Signal::UsbDm,
        (10, A, 12) => Signal::UsbDp,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_are_unique_and_in_range() {
        let mut seen = [false; Signal::COUNT];
        let mut check = |signal: Signal| {
            let index = signal.index();
            assert!(!std::mem::replace(&mut seen[index], true), "{signal:?} shares index {index}");
        };
        for n in 0..3 {
            [Signal::SpiSck(n), Signal::SpiMiso(n), Signal::SpiMosi(n), Signal::SpiNss(n)].into_iter().for_each(&mut check);
            [Signal::I2cScl(n), Signal::I2cSda(n)].into_iter().for_each(&mut check);
        }
        for n in 0..6 {
            [Signal::UsartTx(n), Signal::UsartRx(n)].into_iter().for_each(&mut check);
        }
        for (t, c) in (0..14).flat_map(|t| (0..4).map(move |c| (t, c))) {
            [Signal::Channel(t, c), Signal::Inverted(t, c)].into_iter().for_each(&mut check);
        }
        [Signal::None, Signal::UsbDm, Signal::UsbDp].into_iter().for_each(&mut check);
        assert!(seen.iter().all(|s| *s));
    }
}
