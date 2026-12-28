//! State of the core, interrupts, sleep, and what is too slow or too rare for the hot loop.
use crate::decode::Code;
use crate::flag::I;
use crate::poll::Poll;
use crate::{Bus, Cycles, Flash, Shape, alu};

/// One more than the highest address of the data space.
pub(crate) const SPACE: usize = 0x1_0000;
/// Registers of the core that the program reaches as I/O registers.
const RAMPZ: u16 = 0x5B;
const EIND: u16 = 0x5C;
const SPL: u16 = 0x5D;
const SPH: u16 = 0x5E;
const SREG: u16 = 0x5F;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Deadline,
    /// `Bus::stop` said so.
    Requested,
}

/// What the hot loop leaves to `run`, because it needs the flash or ends the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Request {
    None,
    Sleep,
    Spm,
    /// Register and the bits of `Code::Lpm`.
    Lpm(u8, u8),
}

pub struct Cpu {
    pub(crate) shape: Shape,
    /// Working registers in the first 32 bytes, memory from `Shape::ram_start` on. The registers of the chip are not here. It has
    /// all addresses that 16 bits can have, so that no access has to be checked.
    pub(crate) data: Box<[u8; SPACE]>,
    pub(crate) sreg: u8,
    pub(crate) sp: u16,
    pub(crate) pc: u32,
    rampz: u8,
    eind: u8,
    pub(crate) cycles: Cycles,
    /// The instruction after the one that has set I runs before any interrupt.
    pub(crate) shadow: bool,
    asleep: bool,
    slept: Cycles,
    pub(crate) request: Request,
    pub(crate) poll: Poll,
    /// It came to address 0, and that is erased.
    pub(crate) nothing: bool,
}

impl std::fmt::Debug for Cpu {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Cpu at 0x{:05X} after {} cycles", self.pc * 2, self.cycles)
    }
}

/// Made on the heap: 64 KB are much for a stack.
fn zeros() -> Box<[u8; SPACE]> {
    vec![0; SPACE].try_into().unwrap_or_else(|_| unreachable!("a vector of SPACE bytes"))
}

impl Cpu {
    pub fn new(shape: Shape) -> Self {
        Self {
            shape,
            data: zeros(),
            sreg: 0,
            sp: 0,
            pc: 0,
            rampz: 0,
            eind: 0,
            cycles: 0,
            shadow: false,
            asleep: false,
            slept: 0,
            request: Request::None,
            poll: Poll::default(),
            nothing: false,
        }
    }
    /// Starts over at `pc`. The working registers and the memory keep what they hold, and the count goes on.
    pub fn reset(&mut self, pc: u32) {
        let end = self.shape.ram_start + (self.shape.ram_bytes - 1);
        (self.sreg, self.sp, self.pc) = (0, end & self.shape.sp_mask, pc);
        (self.rampz, self.eind, self.shadow, self.asleep) = (0, 0, false, false);
        self.poll = Poll::default();
    }
    /// The supply was gone: nobody knows what memory holds then; here it is `fill`.
    pub fn forget(&mut self, fill: impl FnMut() -> u8) {
        self.data.fill_with(fill);
    }
    /// Whether the program has come to address 0 since the last call and found erased flash there: no program is behind the boot loader.
    pub fn found_nothing(&mut self) -> bool {
        std::mem::take(&mut self.nothing)
    }
    pub fn cycles(&self) -> Cycles {
        self.cycles
    }
    /// Lets time pass while the core is held.
    pub fn skip_to(&mut self, cycles: Cycles) {
        self.cycles = self.cycles.max(cycles);
    }
    /// Cycles spent asleep.
    pub fn slept(&self) -> Cycles {
        self.slept
    }
    pub fn is_asleep(&self) -> bool {
        self.asleep
    }
    /// Address of the next instruction, in words.
    pub fn pc(&self) -> u32 {
        self.pc
    }
    pub fn sp(&self) -> u16 {
        self.sp
    }
    pub fn sreg(&self) -> u8 {
        self.sreg
    }
    /// The data space: working registers and memory, with zeros where the chip has registers.
    pub fn data(&self) -> &[u8; SPACE] {
        &self.data
    }
    pub fn data_mut(&mut self) -> &mut [u8; SPACE] {
        &mut self.data
    }
    pub fn set_state(&mut self, pc: u32, sp: u16, sreg: u8) {
        (self.pc, self.sp, self.sreg) = (pc, sp, sreg);
    }
    pub fn set_extended(&mut self, rampz: u8, eind: u8) {
        (self.rampz, self.eind) = (rampz & self.shape.rampz_mask, eind & self.shape.eind_mask);
    }

    pub fn run<B: Bus>(&mut self, flash: &mut Flash, bus: &mut B, until: Cycles) -> Stop {
        loop {
            if bus.deadline() <= self.cycles {
                bus.tick(flash, self.cycles);
                self.cycles += bus.stall();
            }
            if bus.stop() {
                return Stop::Requested;
            }
            if self.cycles >= until {
                return Stop::Deadline;
            }
            let ready = self.sreg & I != 0 && !std::mem::take(&mut self.shadow);
            if let Some(number) = bus.interrupt().filter(|_| ready) {
                self.interrupt(bus, number);
                continue;
            }
            let mut limit = until.min(bus.deadline()).max(self.cycles + 1);
            if self.asleep {
                self.slept += limit - self.cycles;
                self.cycles = limit;
                continue;
            }
            if self.sreg & I != 0 && !ready {
                limit = self.cycles + 1;
            } else if self.cycles >= self.poll.next && self.watch(flash, bus, limit) {
                continue;
            }
            self.hot(flash, bus, limit);
            if self.request != Request::None {
                self.serve(flash, bus);
            }
        }
    }

    /// What `hot` could not do itself.
    #[cold]
    pub(crate) fn serve<B: Bus>(&mut self, flash: &mut Flash, bus: &mut B) {
        match std::mem::replace(&mut self.request, Request::None) {
            Request::None => {}
            Request::Sleep => self.asleep = bus.sleep(self.cycles),
            Request::Spm => {
                self.poll.spoil();
                let (address, data) = (self.far_z(), u16::from_le_bytes([self.data[0], self.data[1]]));
                bus.store_program(flash, address, data, self.pc.wrapping_sub(1), self.cycles);
                self.cycles += bus.stall();
            }
            Request::Lpm(d, how) => {
                self.poll.spoil();
                let address = self.program_address(how);
                self.data[usize::from(d)] = bus.load_program(flash, address, self.cycles - 1);
            }
        }
    }

    /// Four cycles, five with a long program counter, and after sleep four more and the start of the clock (section "Interrupt
    /// Response Time" of every datasheet).
    fn interrupt<B: Bus>(&mut self, bus: &mut B, number: u8) {
        self.poll.spoil();
        if std::mem::take(&mut self.asleep) {
            let start = bus.wake(self.cycles) + 4;
            self.cycles += start;
        }
        let vector = bus.acknowledge(number, self.cycles);
        self.sreg &= !I;
        self.push_pc(bus, self.pc);
        self.pc = vector;
        self.cycles += if self.shape.has_wide_pc() { 5 } else { 4 };
    }

    /// RAMPZ and EIND.
    pub fn extended(&self) -> [u8; 2] {
        [self.rampz, self.eind]
    }

    pub(crate) fn pointer(&self, low: u8) -> u16 {
        u16::from_le_bytes([self.data[usize::from(low)], self.data[usize::from(low) + 1]])
    }
    /// RAMPZ and Z. Chips without RAMPZ have 0 there.
    pub(crate) fn far_z(&self) -> u32 {
        u32::from(self.rampz) << 16 | u32::from(self.pointer(30))
    }
    /// Where LPM or ELPM reads, `how` as in `Code::Lpm`. Moves Z on.
    pub(crate) fn program_address(&mut self, how: u8) -> u32 {
        let address = if how & 2 != 0 { self.far_z() } else { u32::from(self.pointer(30)) };
        if how & 1 != 0 {
            let next = (address + 1).to_le_bytes();
            self.data[30..32].copy_from_slice(&next[..2]);
            if how & 2 != 0 {
                self.rampz = next[2] & self.shape.rampz_mask;
            }
        }
        address
    }
    pub(crate) fn far_target(&self) -> u32 {
        u32::from(self.eind) << 16 | u32::from(self.pointer(30))
    }

    /// The stack may lie anywhere, also on registers.
    pub(crate) fn push_pc<B: Bus>(&mut self, bus: &mut B, pc: u32) {
        let bytes = pc.to_le_bytes();
        for byte in &bytes[..if self.shape.has_wide_pc() { 3 } else { 2 }] {
            let sp = self.sp;
            if self.is_memory(sp) {
                self.data[usize::from(sp)] = *byte;
            } else {
                self.store_elsewhere(bus, sp, *byte, self.cycles);
            }
            self.sp = sp.wrapping_sub(1) & self.shape.sp_mask;
        }
    }
    pub(crate) fn pop_pc<B: Bus>(&mut self, bus: &mut B) -> u32 {
        let mut pc = 0;
        for _ in 0..if self.shape.has_wide_pc() { 3 } else { 2 } {
            self.sp = self.sp.wrapping_add(1) & self.shape.sp_mask;
            let sp = self.sp;
            let byte = if self.is_memory(sp) { self.data[usize::from(sp)] } else { self.load_elsewhere(bus, sp, self.cycles) };
            pc = pc << 8 | u32::from(byte);
        }
        pc & (self.shape.flash_words - 1)
    }

    #[inline]
    pub(crate) fn is_memory(&self, address: u16) -> bool {
        address.wrapping_sub(self.shape.ram_start) < self.shape.ram_bytes
    }

    /// A load from an address that is not memory.
    #[cold]
    #[inline(never)]
    pub(crate) fn load_elsewhere<B: Bus>(&mut self, bus: &mut B, address: u16, now: Cycles) -> u8 {
        match address {
            0..0x20 => self.data[usize::from(address)],
            SREG => self.sreg,
            SPL => self.sp.to_le_bytes()[0],
            SPH if self.shape.sp_mask > 0xFF => self.sp.to_le_bytes()[1],
            RAMPZ if self.shape.rampz_mask != 0 => self.rampz,
            EIND if self.shape.eind_mask != 0 => self.eind,
            _ if address < self.shape.ram_start => {
                if self.poll.active {
                    self.poll.until = self.poll.until.min(bus.steady_until(address, now));
                }
                bus.read(address, now)
            }
            _ => {
                bus.stray(address, self.pc);
                0
            }
        }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn store_elsewhere<B: Bus>(&mut self, bus: &mut B, address: u16, value: u8, now: Cycles) {
        match address {
            0..0x20 => self.data[usize::from(address)] = value,
            SREG => {
                self.shadow = value & !self.sreg & I != 0;
                self.sreg = value;
            }
            SPL => self.sp = (self.sp & 0xFF00 | u16::from(value)) & self.shape.sp_mask,
            SPH if self.shape.sp_mask > 0xFF => self.sp = (self.sp & 0xFF | u16::from(value) << 8) & self.shape.sp_mask,
            RAMPZ if self.shape.rampz_mask != 0 => self.rampz = value & self.shape.rampz_mask,
            EIND if self.shape.eind_mask != 0 => self.eind = value & self.shape.eind_mask,
            _ if address < self.shape.ram_start => {
                self.poll.spoil();
                bus.write(address, value, now);
            }
            _ => bus.stray(address, self.pc),
        }
    }

    /// At the BRNE of a loop that only counts down, with something left to count: does as many whole rounds as fit into `room` cycles
    /// and returns what they take. The last round of the loop is never among them.
    pub(crate) fn delay(&mut self, flash: &Flash, target: u32, words: u8, room: Cycles) -> Cycles {
        let body = &flash.code[target as usize..target as usize + usize::from(words)];
        let is_word = body[0].code == Code::Sbiw;
        let round = if is_word { 4 } else { Cycles::from(words) + 2 };
        let low = usize::from(body[0].d);
        let left = if is_word {
            u32::from(self.pointer(body[0].d))
        } else {
            body.iter().rev().fold(0, |value, op| value << 8 | u32::from(self.data[usize::from(op.d)]))
        };
        let rounds = (room / round).min(Cycles::from(left.saturating_sub(1))) as u32;
        if rounds == 0 {
            return 0;
        }
        // all rounds but one at once, and that one as the core does it, for the flags
        let before_last = left - (rounds - 1);
        if is_word {
            let (result, flags) = alu::sub_word(self.sreg, before_last as u16, 1);
            self.data[low..low + 2].copy_from_slice(&result.to_le_bytes());
            self.sreg = flags;
        } else if body[0].code == Code::Dec {
            (self.data[low], self.sreg) = alu::dec(self.sreg, before_last as u8);
        } else {
            for ((n, op), byte) in body.iter().enumerate().zip(before_last.to_le_bytes()) {
                let (result, flags) = if n == 0 { alu::sub(self.sreg, byte, 1) } else { alu::sub_carry(self.sreg, byte, 0) };
                (self.data[usize::from(op.d)], self.sreg) = (result, flags);
            }
        }
        Cycles::from(rounds) * round
    }
}
