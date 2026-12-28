//! Signals of peripherals that a pad can carry.
use crate::chip::{I2CS, SPIS, TIMS, USARTS, i2c_index, spi_index, tim_index, usart_index};

/// Numbers are zero-based: `SpiSck(0)` is `SPI1_SCK`, `Channel(7, 2)` is `TIM8_CH3`.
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

const I2C: usize = 1 + 4 * SPIS;
const USART: usize = I2C + 2 * I2CS;
const CHANNEL: usize = USART + 2 * USARTS;
const INVERTED: usize = CHANNEL + 4 * TIMS;
const USB: usize = INVERTED + 4 * TIMS;

impl Signal {
    pub const COUNT: usize = USB + 2;

    pub fn index(self) -> usize {
        let at = |base: usize, n: u8| base + usize::from(n);
        match self {
            Self::None => 0,
            Self::SpiSck(n) => at(1, n),
            Self::SpiMiso(n) => at(1 + SPIS, n),
            Self::SpiMosi(n) => at(1 + 2 * SPIS, n),
            Self::SpiNss(n) => at(1 + 3 * SPIS, n),
            Self::I2cScl(n) => at(I2C, n),
            Self::I2cSda(n) => at(I2C + I2CS, n),
            Self::UsartTx(n) => at(USART, n),
            Self::UsartRx(n) => at(USART + USARTS, n),
            Self::Channel(t, c) => at(CHANNEL, t * 4 + c),
            Self::Inverted(t, c) => at(INVERTED, t * 4 + c),
            Self::UsbDm => USB,
            Self::UsbDp => USB + 1,
        }
    }

    /// From its name in the datasheet, `SPI1_SCK`. `None` for what has no model here.
    pub fn named(name: &str) -> Self {
        let Some((unit, signal)) = name.rsplit_once('_') else { return Self::None };
        let found = if let Some(n) = spi_index(unit) {
            match signal {
                "SCK" => Some(Self::SpiSck(n)),
                "MISO" => Some(Self::SpiMiso(n)),
                "MOSI" => Some(Self::SpiMosi(n)),
                "NSS" => Some(Self::SpiNss(n)),
                _ => None,
            }
        } else if let Some(n) = i2c_index(unit) {
            match signal {
                "SCL" => Some(Self::I2cScl(n)),
                "SDA" => Some(Self::I2cSda(n)),
                _ => None,
            }
        } else if let Some(n) = usart_index(unit) {
            match signal {
                "TX" => Some(Self::UsartTx(n)),
                "RX" => Some(Self::UsartRx(n)),
                _ => None,
            }
        } else if let Some(t) = tim_index(unit) {
            let channel = signal.strip_prefix("CH").map(|rest| (rest.trim_end_matches('N'), rest.ends_with('N')));
            channel.and_then(|(number, inverted)| {
                let c = number.parse::<u8>().ok().filter(|c| (1..=4).contains(c))? - 1;
                Some(if inverted { Self::Inverted(t, c) } else { Self::Channel(t, c) })
            })
        } else {
            match name {
                "USB_OTG_FS_DM" | "USB_DM" => Some(Self::UsbDm),
                "USB_OTG_FS_DP" | "USB_DP" => Some(Self::UsbDp),
                _ => None,
            }
        };
        found.unwrap_or(Self::None)
    }

    /// The timer channel behind it, for messages: `TIM1_CH2N`.
    pub fn name(self) -> String {
        let uart = |n: u8| match n {
            3 | 4 | 6 | 7 => format!("UART{}", n + 1),
            8.. => format!("LPUART{}", n - 7),
            _ => format!("USART{}", n + 1),
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_are_unique_and_in_range() {
        let mut seen = [false; Signal::COUNT];
        let mut check = |signal: Signal| {
            let index = signal.index();
            assert!(!std::mem::replace(&mut seen[index], true), "{signal:?} shares index {index}");
            assert!(
                signal == Signal::None
                    || matches!(signal, Signal::UsbDm | Signal::UsbDp)
                    || Signal::named(&signal.name()) == signal
            );
        };
        for n in 0..SPIS as u8 {
            [Signal::SpiSck(n), Signal::SpiMiso(n), Signal::SpiMosi(n), Signal::SpiNss(n)].into_iter().for_each(&mut check);
        }
        for n in 0..I2CS as u8 {
            [Signal::I2cScl(n), Signal::I2cSda(n)].into_iter().for_each(&mut check);
        }
        for n in 0..USARTS as u8 {
            [Signal::UsartTx(n), Signal::UsartRx(n)].into_iter().for_each(&mut check);
        }
        for (t, c) in (0..TIMS as u8).flat_map(|t| (0..4).map(move |c| (t, c))) {
            [Signal::Channel(t, c), Signal::Inverted(t, c)].into_iter().for_each(&mut check);
        }
        [Signal::None, Signal::UsbDm, Signal::UsbDp].into_iter().for_each(&mut check);
        assert!(seen.iter().all(|s| *s));
    }
}
