//! Why and how far the chip is reset (TRM 7.1). Owner: espsoc.
use crate::soc::Soc;

/// How much of the chip a reset takes with it (TRM 7.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ResetDepth {
    /// One core or both, and nothing else.
    Cpu,
    /// CPUs, peripherals and the digital system. The RTC part keeps its registers and memory.
    Core,
    /// The digital system and the RTC part, but not the power management unit.
    System,
    /// Everything: power-on, brown-out, super watchdog, EN.
    Chip,
}

/// Codes of `RTC_CNTL_RESET_CAUSE_PROCPU` (TRM table 7.1-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResetCause {
    /// Power-on, and EN.
    Chip = 0x01,
    Software = 0x03,
    DeepSleep = 0x05,
    Mwdt0Core = 0x07,
    Mwdt1Core = 0x08,
    RwdtCore = 0x09,
    Mwdt0Cpu = 0x0B,
    SoftwareCpu = 0x0C,
    RwdtCpu = 0x0D,
    BrownOut = 0x0F,
    RwdtSystem = 0x10,
    Mwdt1Cpu = 0x11,
    SuperWatchdog = 0x12,
    UsbUart = 0x15,
}

impl ResetCause {
    pub fn depth(self) -> ResetDepth {
        match self {
            Self::Chip | Self::SuperWatchdog => ResetDepth::Chip,
            Self::BrownOut | Self::RwdtSystem => ResetDepth::System,
            Self::Mwdt0Cpu | Self::SoftwareCpu | Self::RwdtCpu | Self::Mwdt1Cpu => ResetDepth::Cpu,
            _ => ResetDepth::Core,
        }
    }
    /// For people.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Chip => "power-on",
            Self::Software | Self::SoftwareCpu => "the firmware restarted the chip",
            Self::DeepSleep => "wake-up from deep sleep",
            Self::Mwdt0Core | Self::Mwdt0Cpu => "the watchdog of timer group 0 expired",
            Self::Mwdt1Core | Self::Mwdt1Cpu => "the watchdog of timer group 1 expired",
            Self::RwdtCore | Self::RwdtCpu | Self::RwdtSystem => "the RTC watchdog expired",
            Self::BrownOut => "the supply voltage dropped too low",
            Self::SuperWatchdog => "the super watchdog expired",
            Self::UsbUart => "the computer reset it over USB",
        }
    }
}

/// A reset somebody asked for, and the cores it concerns.
pub(crate) type Request = (ResetCause, [bool; 2]);

impl Soc {
    /// A reset that concerns the whole chip or all but its RTC part. Carried out as soon as the running core stops, which
    /// is before its next instruction.
    pub(crate) fn ask_reset(&mut self, cause: ResetCause) {
        self.request(cause, [true; 2]);
    }
    /// A reset of single cores.
    pub(crate) fn ask_cpu_reset(&mut self, cause: ResetCause, cores: [bool; 2]) {
        self.request(cause, cores);
    }
    fn request(&mut self, cause: ResetCause, cores: [bool; 2]) {
        self.stop = true;
        self.reset_request = Some(match self.reset_request {
            Some((before, others)) if before.depth() > cause.depth() => (before, others),
            Some((before, others)) if before.depth() == cause.depth() => (cause, [cores[0] | others[0], cores[1] | others[1]]),
            _ => (cause, cores),
        });
    }
    pub(crate) fn take_reset(&mut self) -> Option<Request> {
        self.reset_request.take()
    }
}
