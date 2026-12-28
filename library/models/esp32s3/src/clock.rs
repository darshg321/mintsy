//! Time inside the chip.
//!
//! One tick is one cycle of the 480 MHz PLL. Everything else is a whole number of ticks: the CPU at 240 MHz 2, at 160 MHz
//! 3, at 80 MHz 6, the APB bus 6, the 40 MHz crystal 12, the 16 MHz of the system timer 30. A tick is 25/12 ns.
use board::Ns;

pub(crate) type Ticks = u64;

pub(crate) const TICK_HZ: u64 = 480_000_000;
/// Ticks per cycle of the 40 MHz crystal (`XTAL_CLK`).
pub(crate) const XTAL: Ticks = 12;
/// Ticks per cycle of `PLL_F80M_CLK` and, while the CPU runs from the PLL, of `APB_CLK`.
pub(crate) const PLL_F80M: Ticks = 6;
/// Ticks per cycle of `PLL_F160M_CLK` (`CRYPTO_CLK`, I2S, MCPWM, LCD).
pub(crate) const PLL_F160M: Ticks = 3;
/// `RC_FAST_CLK`, typical (TRM 7.2.3). No whole number of ticks, so users compute from the frequency.
pub(crate) const RC_FAST_HZ: u64 = 17_500_000;
/// `RC_SLOW_CLK`, typical (TRM 7.2.3).
pub(crate) const RC_SLOW_HZ: u64 = 136_000;

/// Board time of a tick, rounded down.
#[inline]
pub(crate) const fn ns(at: Ticks) -> Ns {
    at / 12 * 25 + at % 12 * 25 / 12
}

/// The first tick at or after a board time: `ns(ticks_at(time)) >= time`.
#[inline]
pub(crate) const fn ticks_at(time: Ns) -> Ticks {
    time / 25 * 12 + (time % 25 * 12).div_ceil(25)
}

/// Ticks that `cycles` of a clock of `hz` take, rounded up. For clocks that are no whole number of ticks.
pub(crate) const fn ticks_of(cycles: u64, hz: u64) -> Ticks {
    let hz = if hz == 0 { 1 } else { hz };
    (cycles as u128 * TICK_HZ as u128).div_ceil(hz as u128) as Ticks
}

/// Where `SYSCLK` comes from (TRM table 7.2-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Crystal,
    Pll,
    RcFast,
}

/// The clocks in use now. Written by `system.rs`, read by everybody.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clocks {
    pub source: Source,
    /// Ticks per CPU cycle.
    pub cpu: Ticks,
    /// Ticks per `APB_CLK` cycle. 80 MHz from the PLL, else the same as the CPU (TRM table 7.2-4).
    pub apb: Ticks,
}

impl Clocks {
    /// After reset: the crystal, divided by 2 (`SYSTEM_PRE_DIV_CNT` = 1).
    pub const RESET: Self = Self { source: Source::Crystal, cpu: 2 * XTAL, apb: 2 * XTAL };

    pub fn cpu_hz(&self) -> u64 {
        TICK_HZ / self.cpu
    }
    pub fn apb_hz(&self) -> u64 {
        TICK_HZ / self.apb
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_and_nanoseconds_convert_both_ways() {
        assert_eq!(ns(TICK_HZ), 1_000_000_000);
        assert_eq!(ns(PLL_F80M * 2), 25); // two cycles of 80 MHz
        assert_eq!(ns(XTAL), 25);
        assert_eq!(ticks_at(1_000_000_000), TICK_HZ);
        for time in [0, 1, 2, 3, 24, 25, 26, 999_999_999, 86_400_000_000_007] {
            let at = ticks_at(time);
            assert!(ns(at) >= time);
            assert!(at == 0 || ns(at - 1) < time, "{time}");
        }
        assert_eq!(ticks_of(1024, RC_SLOW_HZ), 3_614_118); // 7.529 ms
    }
}
