//! The PSRAM inside a module, seen as commands. Owner: espsoc.
//!
//! Quad: AP Memory APS6404L and its smaller sisters. Octal: APS6408L (OPI). Commands, identification and mode registers are
//! those that ESP-IDF uses and checks (`esp_psram/device/esp_psram_impl_ap_quad.c`, `esp_psram_impl_octal.c`, Apache-2.0).
use crate::memory::Memory;
use crate::nor::Command;
use corekit::BlockId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PsramKind {
    Quad,
    Octal,
}

#[derive(Debug)]
pub(crate) struct Psram {
    block: BlockId,
    /// Bytes, a power of two.
    size: usize,
    kind: PsramKind,
    /// Quad: commands arrive on four lines.
    qpi: bool,
    /// Octal: mode registers 0 to 8.
    mode: [u8; 9],
}

impl Psram {
    pub fn new(block: BlockId, size: usize, kind: PsramKind) -> Self {
        // MR2: density in bits 0 to 2, generation in 3 and 4, good die in 7. MR3: 3 V part in bit 6.
        let density = match size >> 20 {
            4 => 1,
            16 => 5,
            32 => 7,
            _ => 3,
        };
        Self { block, size, kind, qpi: false, mode: [0x08, 0x0D, 0x80 | 2 << 3 | density, 0x40, 0x40, 0, 0, 0, 0x05] }
    }

    fn read(&self, mem: &Memory, at: usize, out: &mut [u8]) {
        let contents = mem.block(self.block);
        for (n, byte) in out.iter_mut().enumerate() {
            *byte = contents.get((at + n) % self.size).copied().unwrap_or(0xFF);
        }
    }
    fn write(&self, mem: &mut Memory, at: usize, sent: &[u8]) {
        for (n, value) in sent.iter().enumerate() {
            let to = (at + n) % self.size;
            if let Some([byte]) = mem.block_mut(self.block, to..to + 1) {
                *byte = *value;
            }
        }
    }

    /// One command. `out` is what the controller clocks in.
    pub fn command(&mut self, mem: &mut Memory, command: Command, out: &mut [u8]) {
        out.fill(0xFF);
        let Command { code, address, sent, lanes, .. } = command;
        let at = address as usize;
        if self.kind == PsramKind::Octal {
            if lanes != 8 {
                return;
            }
            match code {
                0x0000 | 0x2020 => self.read(mem, at, out),
                0x8080 | 0xA0A0 => self.write(mem, at, sent),
                0x4040 => {
                    // the registers come in pairs, the pair over and over
                    for (n, byte) in out.iter_mut().enumerate() {
                        *byte = self.mode.get(at + n % 2).copied().unwrap_or(0);
                    }
                }
                0xC0C0 => {
                    if let (Some(register), Some(value), 0 | 4 | 8) = (self.mode.get_mut(at), sent.first(), at) {
                        *register = *value; // the others are read only
                    }
                }
                0xFFFF => *self = Self::new(self.block, self.size, self.kind),
                _ => {}
            }
            return;
        }
        if (lanes == 4) != self.qpi {
            return;
        }
        match code as u8 {
            0x03 | 0x0B | 0xEB => self.read(mem, at, out),
            0x02 | 0x38 => self.write(mem, at, sent),
            0x35 => self.qpi = true,
            0xF5 | 0x99 => self.qpi = false,
            0x9F => {
                // maker, known good die, then the EID with the density in its top three bits. EID bit 41: no 2T mode.
                let density = (self.size >> 22) as u8; // 2 MB 0, 4 MB 1, 8 MB 2
                let id = [0x0D, 0x5D, density << 5 | 2, 0x11, 0x22, 0x33, 0x44, 0x55];
                for (to, from) in out.iter_mut().zip(id) {
                    *to = from;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory;

    #[test]
    fn quad_chips_answer_in_the_mode_they_are_in() {
        let (mut mem, blocks) = memory::build(&crate::S3, &[], 0x20_0000).unwrap();
        let mut ram = Psram::new(blocks.psram, 0x20_0000, PsramKind::Quad);
        let mut id = [0; 3];
        ram.command(&mut mem, Command { code: 0x9F, lanes: 1, ..Command::default() }, &mut id);
        assert_eq!(id, [0x0D, 0x5D, 0x02]); // 2 MB
        ram.command(&mut mem, Command { code: 0x02, address: 0x10, sent: &[1, 2, 3], lanes: 1, ..Command::default() }, &mut []);
        ram.command(&mut mem, Command { code: 0x35, lanes: 1, ..Command::default() }, &mut []);
        ram.command(&mut mem, Command { code: 0xEB, address: 0x11, lanes: 1, ..Command::default() }, &mut id);
        assert_eq!(id, [0xFF; 3]);
        ram.command(&mut mem, Command { code: 0xEB, address: 0x11, lanes: 4, ..Command::default() }, &mut id);
        assert_eq!(id, [2, 3, 0]);
    }

    #[test]
    fn octal_chips_tell_maker_and_size_in_their_mode_registers() {
        let (mut mem, blocks) = memory::build(&crate::S3, &[], 0x80_0000).unwrap();
        let mut ram = Psram::new(blocks.psram, 0x80_0000, PsramKind::Octal);
        let mut pair = [0; 2];
        ram.command(&mut mem, Command { code: 0x4040, lanes: 8, ..Command::default() }, &mut pair);
        assert_eq!(pair[1] & 0x1F, 0x0D); // AP Memory
        ram.command(&mut mem, Command { code: 0x4040, address: 2, lanes: 8, ..Command::default() }, &mut pair);
        assert_eq!((pair[0] & 7, pair[0] >> 7), (3, 1)); // 64 Mbit, good die
        ram.command(&mut mem, Command { code: 0xC0C0, sent: &[0x28, 0], lanes: 8, ..Command::default() }, &mut []);
        ram.command(&mut mem, Command { code: 0x4040, lanes: 8, ..Command::default() }, &mut pair);
        assert_eq!(pair[0], 0x28);
    }
}
