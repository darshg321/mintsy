//! Wi-Fi and Bluetooth: a radio that does what it is told but never hears anybody, like a chip in a sealed metal box.
//! Owner: espio.
//!
//! The registers of radio, baseband and MAC are not documented. They read back what was written, and the bits that the boot
//! ROM, `libphy` and `libpp` of ESP-IDF wait for say that the work is done; which ones was found by running them. In the same
//! address range are the masters of the analog registers and the random numbers, which every firmware uses.
use crate::soc::Soc;
use board::Severity;

/// Power controls of the radio blocks, which every firmware sets before it may sleep (`soc/fe_reg.h`, `bb_reg.h`, `nrx_reg.h`).
const FE2_POWER: u32 = 0x6000_50F0;
const FE_POWER: u32 = 0x6000_6090;
const NRX_POWER: u32 = 0x6001_CCD4;
const BB_POWER: u32 = 0x6001_D054;

/// Bits that read as 1: "done", "ready", "idle".
const READY: &[(u32, u32)] = &[
    (0x6000_E040, 1 << 24), // BBPLL_CAL_DONE
    (0x6000_E050, 7 << 24), // state of the power detector: rom_pkdet_vol_start waits for 7
];

#[derive(Debug, Default)]
pub(crate) struct Radio {
    /// Its use has been reported.
    reported: bool,
    extra: Vec<(u32, u32, u32)>,
}

impl Soc {
    pub(crate) fn radio_read(&mut self, address: u32) -> u32 {
        match address {
            0x6000_E000..=0x6000_E01C => return self.regi2c.read(),
            0x6003_507C => return self.random.next(),
            0x6000_E040..=0x6000_E0FC | FE2_POWER | FE_POWER | NRX_POWER | BB_POWER => {}
            _ => self.report_radio(),
        }
        self.note_poll(address);
        let ready = READY.iter().find(|(a, _)| *a == address).map_or(0, |(_, bits)| *bits);
        let mut v = self.scratch_read(address) | ready;
        if self.radio.extra.is_empty() {
            self.radio.extra.push((0, 0, 0));
            for item in std::env::var("RADIO").unwrap_or_default().split(',') {
                let f: Vec<u32> = item.split(':').filter_map(|x| u32::from_str_radix(x, 16).ok()).collect();
                if let [a, set, clear] = f[..] {
                    self.radio.extra.push((a, set, clear));
                }
            }
        }
        for (a, set, clear) in &self.radio.extra {
            if *a == address {
                v = v & !clear | set;
            }
        }
        v
    }

    pub(crate) fn radio_write(&mut self, address: u32, value: u32) {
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
            self.fabric.report(Severity::Warning, "mcu-radio", &[&name], || {
                format!(
                    "the firmware of {name} starts Wi-Fi or Bluetooth. BoardSim has no radio: it finds no network and nobody can \
                     connect to it"
                )
            });
        }
    }
}
