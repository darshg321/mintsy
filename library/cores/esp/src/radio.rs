//! Wi-Fi and Bluetooth: a radio that does what it is told but never hears anybody, like a chip in a sealed metal box.
//! Owner: espio.
//!
//! The registers of radio, baseband and MAC are not documented. They read back what was written, and the bits that the boot
//! ROM and the libraries of ESP-IDF 6.1 wait for say that the work is done. Which ones was found by running the start-up and
//! reading the code that waited: with these few, Wi-Fi scans, finds nothing and gives up (reason 201, no access point), opens an
//! access point that nobody hears, and the Bluetooth controller comes up. In the same address range are the masters of the
//! analog registers and the random numbers, which every firmware uses.
use crate::soc::Soc;
use board::{Kind, Severity};

/// Power controls of the radio blocks, which every firmware sets before it may sleep (`soc/fe_reg.h`, `bb_reg.h`, `nrx_reg.h`).
const FE2_POWER: u32 = 0x6000_50F0;
const FE_POWER: u32 = 0x6000_6090;
const NRX_POWER: u32 = 0x6001_CCD4;
const BB_POWER: u32 = 0x6001_D054;

/// Address, bits that always read as 1 ("done", "ready", "idle"), and bits that always read as 0 ("busy", resets that end).
const STATE: [(u32, u32, u32); 7] = [
    (0x6000_6174, 1 << 16, 0), // ram_iq_est_enable: the estimate of the receiver's imbalance is there
    (0x6000_E040, 1 << 24, 0), // BBPLL_CAL_DONE
    (0x6000_E04C, 1 << 24, 0), // txdc_cal_v70: compared; bits 30 and 31 steer a search of fixed length
    (0x6000_E050, 7 << 24, 0), // rom_pkdet_vol_start: the converter of the power detector is idle
    (0x6003_1000, 0, 1 << 31), // r_rwip_driver_init: the reset of the Bluetooth core is over
    (0x6003_101C, 0, 1 << 31), // r_rwip_time_get: the Bluetooth clock has been sampled
    (0x6003_3D14, 1, 0),       // hal_init: the Wi-Fi MAC is ready
];
/// The version that `r_lld_core_init` of the Bluetooth controller insists on.
const BLUETOOTH_VERSION: (u32, u32) = (0x6003_1004, 0x0900_1B00);

#[derive(Debug, Default)]
pub(crate) struct Radio {
    /// Its use has been reported.
    pub reported: bool,
}

impl Soc {
    pub(crate) fn radio_read(&mut self, address: u32) -> u32 {
        if self.now / 480 > std::env::var("RL").ok().and_then(|x| x.parse().ok()).unwrap_or(u64::MAX) { eprintln!("R {address:08x} {}", self.now / 480); }
        match address {
            0x6000_E000..=0x6000_E01C => return self.regi2c.read(),
            _ if address == self.chip.random => return self.random.next(),
            0x6000_E040..=0x6000_E0FC | FE2_POWER | FE_POWER | NRX_POWER | BB_POWER => {}
            _ => self.report_radio(),
        }
        self.note_poll(address);
        if address == BLUETOOTH_VERSION.0 {
            return BLUETOOTH_VERSION.1;
        }
        let (on, off) = STATE.iter().find(|(at, ..)| *at == address).map_or((0, 0), |(_, on, off)| (*on, *off));
        self.scratch_read(address) & !off | on
    }

    pub(crate) fn radio_write(&mut self, address: u32, value: u32) {
        if self.now / 480 > std::env::var("RL").ok().and_then(|x| x.parse().ok()).unwrap_or(u64::MAX) { eprintln!("W {address:08x} {value:08x} {}", self.now / 480); }
        match address {
            0x6000_E000..=0x6000_E01C => return self.regi2c.write(value),
            0x6000_E040..=0x6000_E0FC | FE2_POWER | FE_POWER | NRX_POWER | BB_POWER => {}
            _ => self.report_radio(),
        }
        self.scratch_write(address, value);
    }

    fn report_radio(&mut self) {
        if !std::mem::replace(&mut self.radio.reported, true) {
            let name = self.name.clone();
            self.fabric.report(Severity::Warning, Kind::Library, &[&name], || {
                format!(
                    "the firmware of {name} starts Wi-Fi or Bluetooth. BoardSim has no radio: it finds no network and nobody can \
                     connect to it"
                )
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::bench;

    /// The loops of `hal_init` and `r_rwip_time_get`: set a bit, wait for its answer.
    #[test]
    fn the_radio_finishes_what_it_is_told_and_says_that_it_hears_nobody() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, 0x6003_3D14, 1 << 1).unwrap();
        assert_eq!(soc.read_word(&mut mem, 0x6003_3D14), Ok(3));
        soc.write_word(&mut mem, 0x6003_101C, 1 << 31 | 5).unwrap();
        assert_eq!(soc.read_word(&mut mem, 0x6003_101C), Ok(5));
        let codes: Vec<_> = soc.fabric.findings().iter().map(|finding| finding.kind.name()).collect();
        assert_eq!(codes, ["library"]);
    }

    /// Every firmware does this, also one without radio.
    #[test]
    fn calibrating_the_pll_and_random_numbers_are_no_use_of_the_radio() {
        let (mut soc, mut mem) = bench::bare();
        assert_eq!(soc.read_word(&mut mem, 0x6000_E040).unwrap() >> 24 & 1, 1);
        assert_ne!(soc.read_word(&mut mem, 0x6003_507C), soc.read_word(&mut mem, 0x6003_507C));
        assert_eq!(soc.fabric.findings().len(), 0);
    }
}
