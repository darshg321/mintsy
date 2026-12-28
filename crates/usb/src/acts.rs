//! Devices that would do something by themselves to whoever sits at this computer.
use crate::descriptors::interfaces;

/// What the computer does with such a device as soon as it is plugged in, without anybody having chosen it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acts {
    /// It types and moves the pointer.
    Input,
    /// It is mounted, and a window opens.
    Disk,
    /// The computer may send its traffic there.
    Network,
}
impl Acts {
    /// By a configuration as the device sends it. The classes are those of <https://www.usb.org/defined-class-codes>.
    pub(crate) fn of(configuration: &[u8]) -> Option<Self> {
        interfaces(configuration).iter().find_map(|interface| match interface.class {
            [0x03, ..] => Some(Self::Input),
            [0x08, ..] => Some(Self::Disk),
            // Ethernet as CDC ECM, EEM and NCM (CDC 1.2, table 4), and RNDIS under its three names
            [0x02, 0x06 | 0x0C | 0x0D, _] | [0x02, 0x02, 0xFF] | [0xE0, 0x01, 0x03] | [0xEF, 0x04, _] => Some(Self::Network),
            _ => None,
        })
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::Input => "a keyboard, a mouse or another input device",
            Self::Disk => "a disk",
            Self::Network => "a network adapter",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configuration(classes: &[[u8; 3]]) -> Vec<u8> {
        let interfaces = classes.iter().zip(0..).flat_map(|([a, b, c], number)| [9, 4, number, 0, 0, *a, *b, *c, 0]);
        [9, 2, 0, 0, 1, 1, 0, 0x80, 50].into_iter().chain(interfaces).collect()
    }

    #[test]
    fn only_what_acts_by_itself_is_kept_out() {
        let serial = [[2, 2, 1], [10, 0, 0]];
        assert_eq!(Acts::of(&configuration(&serial)), None);
        // FT2232H, a programmer, a USB sound card
        assert_eq!(Acts::of(&configuration(&[[0xFF; 3], [0xFF; 3], [0xFE, 1, 1], [1, 1, 0]])), None);
        for (class, acts) in [
            ([3, 1, 1], Acts::Input),
            ([3, 0, 0], Acts::Input),
            ([8, 6, 0x50], Acts::Disk),
            ([2, 6, 0], Acts::Network),
            ([2, 0x0D, 0], Acts::Network),
            ([0xE0, 1, 3], Acts::Network),
        ] {
            // also as a part of a device that has a serial port
            assert_eq!(Acts::of(&configuration(&[serial[0], serial[1], class])), Some(acts), "{class:?}");
        }
    }
}
