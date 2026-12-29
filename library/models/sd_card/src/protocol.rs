//! The command layer of an SD card. It knows no pins: a bus hands in commands and takes answers and data blocks.
use super::registers;
use super::store::{SECTOR, Store};
use board::Ns;

/// Bits of the card status, table 4-35. SPI mode has its own, shorter forms of them.
pub mod status {
    pub const OUT_OF_RANGE: u32 = 1 << 31;
    pub const ADDRESS_ERROR: u32 = 1 << 30;
    pub const BLOCK_LENGTH: u32 = 1 << 29;
    pub const ERASE_SEQUENCE: u32 = 1 << 28;
    pub const ERASE_PARAM: u32 = 1 << 27;
    pub const CRC: u32 = 1 << 23;
    pub const ILLEGAL: u32 = 1 << 22;
    pub const ECC_FAILED: u32 = 1 << 21;
    pub const ERASE_RESET: u32 = 1 << 13;
    pub const READY: u32 = 1 << 8;
    pub const APP_COMMAND: u32 = 1 << 5;
}

/// Figure 4-1 and 4-3. The numbers are those in the card status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle = 0,
    Ready = 1,
    Identification = 2,
    Standby = 3,
    Transfer = 4,
    Sending = 5,
    Receiving = 6,
}

/// What comes back over the command line, 4.9.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Native cards do not answer commands that are wrong or not for them.
    Silent,
    /// R1, the card status.
    Status,
    /// R1b: the same, and then busy.
    Busy,
    /// R2 with the CID or the CSD.
    Register([u8; 16]),
    /// R3
    Ocr(u32),
    /// R6
    Address(u16),
    /// R7
    Condition(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub reply: Reply,
    /// The card status with every error of this command and those not reported yet.
    pub status: u32,
}

/// Times that no specification fixes; the figures are common ones.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// From the first ACMD41 until the card is ready.
    pub start: Ns,
    /// From a read command to the data.
    pub read: Ns,
    /// Busy after each written block.
    pub write: Ns,
    pub erase: Ns,
}

#[derive(Debug, Clone)]
enum Source {
    /// Sectors from here on; `true` until CMD12, else one.
    Sectors(u64, bool),
    /// Part of a sector, for standard capacity cards: byte address.
    Bytes(u64, usize, bool),
    Register(Vec<u8>),
}

pub struct Card {
    pub store: Store,
    pace: Pace,
    /// SDHC and SDXC count in blocks, SDSC in bytes.
    high_capacity: bool,
    serial: u32,
    state: State,
    spi: bool,
    relative_address: u16,
    app: bool,
    /// When initialization, begun by ACMD41, ends.
    ready_at: Option<Ns>,
    /// CMD8 was answered: the host knows about version 2.
    greeted: bool,
    /// Initialized at least once: from then on CMD1 works as well.
    was_ready: bool,
    block_length: usize,
    source: Option<Source>,
    /// Data are there from this time on.
    data_at: Ns,
    /// Next sector to write, and whether more follow.
    target: Option<(u64, bool)>,
    written: u32,
    busy_until: Ns,
    erase: [Option<u64>; 2],
    errors: u32,
    pub four_lines: bool,
    high_speed: bool,
    pub reads: u64,
    pub writes: u64,
}

/// Largest card that counts in bytes.
pub const STANDARD_SECTORS: u64 = 4 << 20;

impl Card {
    pub fn new(store: Store, high_capacity: bool, serial: u32, pace: Pace) -> Self {
        Self {
            store,
            pace,
            high_capacity,
            serial,
            state: State::Idle,
            spi: false,
            relative_address: 0,
            app: false,
            ready_at: None,
            greeted: false,
            was_ready: false,
            block_length: SECTOR,
            source: None,
            data_at: 0,
            target: None,
            written: 0,
            busy_until: 0,
            erase: [None; 2],
            errors: 0,
            four_lines: false,
            high_speed: false,
            reads: 0,
            writes: 0,
        }
    }

    pub fn power_on(&mut self) {
        self.reset();
        (self.spi, self.was_ready, self.busy_until) = (false, false, 0);
    }
    /// CMD0.
    fn reset(&mut self) {
        (self.state, self.app, self.ready_at, self.greeted) = (State::Idle, false, None, false);
        (self.relative_address, self.block_length, self.source, self.target) = (0, SECTOR, None, None);
        (self.erase, self.errors, self.four_lines, self.high_speed) = ([None; 2], 0, false, false);
    }
    /// The card is in SPI mode from the CMD0 on that found its chip select low.
    pub fn enter_spi(&mut self) {
        self.reset();
        self.spi = true;
    }
    pub fn is_spi(&self) -> bool {
        self.spi
    }
    pub fn high_capacity(&self) -> bool {
        self.high_capacity
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn high_speed(&self) -> bool {
        self.high_speed
    }
    pub fn is_idle(&self) -> bool {
        self.state == State::Idle
    }
    pub fn is_busy(&self, now: Ns) -> bool {
        now < self.busy_until
    }
    /// The next command is an application command.
    pub fn expects_app_command(&self) -> bool {
        self.app
    }

    fn card_status(&self, now: Ns) -> u32 {
        let state = if self.is_busy(now) { 7 } else { self.state as u32 };
        let ready = if self.is_busy(now) { 0 } else { status::READY };
        self.errors | state << 9 | ready | if self.app { status::APP_COMMAND } else { 0 }
    }
    /// Error bits are cleared once the host has seen them.
    fn answer(&mut self, now: Ns, reply: Reply) -> Answer {
        let status = self.card_status(now);
        self.errors = 0;
        Answer { reply, status }
    }
    fn refuse(&mut self, now: Ns, bits: u32) -> Answer {
        self.errors |= bits;
        if self.spi {
            return self.answer(now, Reply::Status);
        }
        // 4.6.1: a native card stays silent, and the bits show up in the next answer
        Answer { reply: Reply::Silent, status: 0 }
    }
    /// The checksum of a command was wrong: it is not carried out.
    pub fn bad_checksum(&mut self, now: Ns) -> Answer {
        self.app = false;
        self.refuse(now, status::CRC)
    }

    /// Sector and offset in it. Sets the error bits when the address is no good.
    fn locate(&mut self, argument: u32) -> Option<(u64, usize)> {
        let (sector, offset) = if self.high_capacity {
            (u64::from(argument), 0)
        } else {
            (u64::from(argument) / SECTOR as u64, argument as usize % SECTOR)
        };
        if sector >= self.store.sectors() {
            self.errors |= status::OUT_OF_RANGE;
            return None;
        }
        Some((sector, offset))
    }

    fn start_reading(&mut self, now: Ns, argument: u32, many: bool) -> Answer {
        if let Some((sector, offset)) = self.locate(argument) {
            if offset + self.block_length > SECTOR {
                self.errors |= status::ADDRESS_ERROR;
            } else {
                self.source = Some(if self.high_capacity || self.block_length == SECTOR {
                    Source::Sectors(sector, many)
                } else {
                    Source::Bytes(u64::from(argument), self.block_length, many)
                });
                self.send(now, self.pace.read);
            }
        }
        self.answer(now, Reply::Status)
    }
    fn send(&mut self, now: Ns, delay: Ns) {
        self.data_at = now + delay;
        self.state = State::Sending;
    }
    fn send_register(&mut self, now: Ns, data: Vec<u8>) -> Answer {
        let answer = self.answer(now, Reply::Status);
        self.source = Some(Source::Register(data));
        self.send(now, 0);
        answer
    }

    /// One command with its argument. `now` starts the clocks.
    pub fn command(&mut self, now: Ns, index: u8, argument: u32) -> Answer {
        let app = std::mem::take(&mut self.app);
        self.update(now);
        if index == 0 {
            let spi = self.spi;
            self.reset();
            self.spi = spi;
            self.busy_until = 0;
            let reply = if spi { Reply::Status } else { Reply::Silent };
            return Answer { reply, status: self.card_status(now) };
        }
        // a native card tells its status at any time
        let asked = index == 13 && !self.spi;
        let working = self.is_busy(now) || (self.state == State::Sending && index != 12);
        if (working && !asked) || (self.state == State::Receiving && self.spi) {
            return self.refuse(now, status::ILLEGAL);
        }
        if self.erase != [None; 2] && !matches!((app, index), (false, 13 | 32 | 33 | 38)) {
            self.erase = [None; 2];
            self.errors |= status::ERASE_RESET;
        }
        if app && matches!(index, 6 | 13 | 22 | 23 | 41 | 42 | 51) {
            return self.app_command(now, index, argument);
        }
        // the only ones a card knows before it is initialized (7.2.7, figure 4-1)
        let early = matches!(index, 1 | 8 | 55 | 58 | 59);
        if self.state == State::Idle && !early {
            return self.refuse(now, status::ILLEGAL);
        }
        if self.spi {
            return match index {
                1 => self.initialize(now, argument, true),
                58 => {
                    let ready = if self.state == State::Idle { 0 } else { 1 << 31 };
                    let capacity = if self.state != State::Idle && self.high_capacity { 1 << 30 } else { 0 };
                    self.answer(now, Reply::Ocr(registers::OCR_VOLTS | ready | capacity))
                }
                59 => self.answer(now, Reply::Status),
                9 => self.send_register(now, registers::csd(self.store.sectors(), self.high_capacity).to_vec()),
                10 => self.send_register(now, registers::cid(self.serial).to_vec()),
                2 | 3 | 7 => self.refuse(now, status::ILLEGAL),
                _ => self.memory_command(now, index, argument),
            };
        }
        let mine = argument >> 16 == u32::from(self.relative_address);
        match (index, self.state) {
            (2, State::Ready) => {
                self.state = State::Identification;
                self.answer(now, Reply::Register(registers::cid(self.serial)))
            }
            (3, State::Identification | State::Standby) => {
                self.relative_address = self.relative_address.wrapping_mul(3).wrapping_add(0x1234).max(1);
                self.state = State::Standby;
                self.answer(now, Reply::Address(self.relative_address))
            }
            (7, State::Standby) if mine => {
                let answer = self.answer(now, Reply::Busy);
                self.state = State::Transfer;
                answer
            }
            (7, State::Transfer) if !mine => {
                self.state = State::Standby;
                Answer { reply: Reply::Silent, status: 0 }
            }
            (9, State::Standby) if mine => {
                self.answer(now, Reply::Register(registers::csd(self.store.sectors(), self.high_capacity)))
            }
            (10, State::Standby) if mine => self.answer(now, Reply::Register(registers::cid(self.serial))),
            (13 | 55, _) if !mine => Answer { reply: Reply::Silent, status: 0 },
            (8 | 13 | 55, _) | (_, State::Transfer | State::Sending | State::Receiving) => {
                self.memory_command(now, index, argument)
            }
            _ => self.refuse(now, status::ILLEGAL),
        }
    }

    /// Commands that are the same in both modes, tables 4-20 to 4-27 and 7-3.
    fn memory_command(&mut self, now: Ns, index: u8, argument: u32) -> Answer {
        match index {
            6 => {
                let answer = self.send_register(now, self.switch_status(argument));
                if argument >> 31 == 1 && argument & 0xF == 1 {
                    self.high_speed = true;
                }
                answer
            }
            8 => {
                self.greeted = true;
                // the host's voltage range comes back if the card can work with it
                let volts = if argument >> 8 & 0xF == 1 { 0x100 } else { 0 };
                self.answer(now, Reply::Condition(volts | argument & 0xFF))
            }
            12 if self.state == State::Sending || self.state == State::Receiving => {
                (self.source, self.target, self.state) = (None, None, State::Transfer);
                self.answer(now, Reply::Busy)
            }
            13 => self.answer(now, Reply::Status),
            16 => {
                let length = argument as usize;
                if length == 0 || length > SECTOR {
                    self.errors |= status::BLOCK_LENGTH;
                } else if !self.high_capacity {
                    self.block_length = length;
                }
                self.answer(now, Reply::Status)
            }
            17 | 18 => self.start_reading(now, argument, index == 18),
            24 | 25 => {
                if let Some((sector, offset)) = self.locate(argument) {
                    if offset != 0 || self.block_length != SECTOR {
                        self.errors |= status::ADDRESS_ERROR;
                    } else {
                        (self.target, self.state, self.written) = (Some((sector, index == 25)), State::Receiving, 0);
                    }
                }
                self.answer(now, Reply::Status)
            }
            32 | 33 => {
                let which = usize::from(index - 32);
                match self.locate(argument) {
                    _ if which == 1 && self.erase[0].is_none() => self.errors |= status::ERASE_SEQUENCE,
                    Some((sector, _)) => self.erase[which] = Some(sector),
                    None => {}
                }
                self.answer(now, Reply::Status)
            }
            38 => {
                match std::mem::take(&mut self.erase) {
                    [Some(from), Some(to)] if from <= to => {
                        self.store.erase(from, to);
                        self.busy_until = now + self.pace.erase;
                    }
                    [Some(_), Some(_)] => self.errors |= status::ERASE_PARAM,
                    _ => self.errors |= status::ERASE_SEQUENCE,
                }
                self.answer(now, Reply::Busy)
            }
            55 => {
                self.app = true;
                self.answer(now, Reply::Status)
            }
            _ => self.refuse(now, status::ILLEGAL),
        }
    }

    fn app_command(&mut self, now: Ns, index: u8, argument: u32) -> Answer {
        if index == 41 {
            return self.initialize(now, argument, false);
        }
        if self.state == State::Idle {
            return self.refuse(now, status::ILLEGAL);
        }
        match index {
            6 if !self.spi => {
                self.four_lines = argument & 3 == 2;
                self.answer(now, Reply::Status)
            }
            13 => {
                let mut data = vec![0; 64];
                data[0] = if self.four_lines { 0x80 } else { 0 };
                (data[8], data[9]) = (2, 0); // speed class 4
                self.send_register(now, data)
            }
            22 => self.send_register(now, self.written.to_be_bytes().to_vec()),
            23 | 42 => self.answer(now, Reply::Status),
            51 => self.send_register(now, registers::scr(self.high_capacity).to_vec()),
            _ => self.refuse(now, status::ILLEGAL),
        }
    }

    /// ACMD41, or CMD1 which does the same for cards that were initialized before (7.2.7).
    fn initialize(&mut self, now: Ns, argument: u32, old: bool) -> Answer {
        if old && !self.was_ready {
            return self.refuse(now, status::ILLEGAL);
        }
        // 4.2.3: a high capacity card never gets ready for a host that does not say it can handle one
        let understood = !self.high_capacity || (argument >> 30 & 1 == 1 && (self.greeted || old));
        let inquiry = !self.spi && argument.trailing_zeros() >= 24;
        if self.state == State::Idle && understood && !inquiry && self.ready_at.is_none() {
            self.ready_at = Some(now + self.pace.start);
        }
        self.update(now);
        let ready = if self.state == State::Idle { 0 } else { 1 << 31 };
        if self.spi {
            return self.answer(now, Reply::Status);
        }
        let capacity = if ready != 0 && self.high_capacity { 1 << 30 } else { 0 };
        self.answer(now, Reply::Ocr(registers::OCR_VOLTS | ready | capacity))
    }
    fn update(&mut self, now: Ns) {
        if self.state == State::Idle && self.ready_at.is_some_and(|at| now >= at) {
            (self.ready_at, self.was_ready) = (None, true);
            self.state = if self.spi { State::Transfer } else { State::Ready };
        }
    }

    /// The host does not say that it knows high capacity cards, so this one stays idle for good.
    pub fn waits_for_better_host(&self) -> bool {
        self.state == State::Idle && self.high_capacity && self.ready_at.is_none()
    }

    /// CMD6, table 4-11: everything stays as it is, except high speed.
    fn switch_status(&self, argument: u32) -> Vec<u8> {
        let mut data = vec![0; 64];
        data[1] = 100; // mA
        for group in 0..6 {
            data[2 + 2 * group + 1] = if group == 5 { 3 } else { 1 }; // group 1 stands last
        }
        let wanted = argument & 0xF;
        data[16] = match wanted {
            0xF => u8::from(self.high_speed),
            0 | 1 => wanted as u8,
            _ => 0xF,
        };
        data
    }

    // ---- data --------------------------------------------------------------------------------------------------

    /// There is a block to send, now or later.
    pub fn is_sending(&self) -> bool {
        self.source.is_some()
    }
    /// The next block for the host, once it is there. `Err` has the status bits of a failure.
    pub fn next_block(&mut self, now: Ns, out: &mut Vec<u8>) -> Option<Result<(), u32>> {
        if now < self.data_at {
            return None;
        }
        out.clear();
        let mut sector = [0; SECTOR];
        let mut fetch = |store: &mut Store, number: u64| {
            if number >= store.sectors() {
                Err(status::OUT_OF_RANGE)
            } else if store.read(number, &mut sector) {
                Ok(sector)
            } else {
                Err(status::ECC_FAILED)
            }
        };
        let (more, result) = match self.source.take()? {
            Source::Register(data) => {
                out.extend(data);
                (None, Ok(()))
            }
            Source::Sectors(number, many) => {
                let result = fetch(&mut self.store, number).map(|data| out.extend(data));
                (many.then_some(Source::Sectors(number + 1, true)), result)
            }
            Source::Bytes(address, length, many) => {
                let at = address as usize % SECTOR;
                // READ_BLK_MISALIGN is 0 in the CSD: no block goes across the end of a sector
                let sector = if at + length > SECTOR {
                    Err(status::ADDRESS_ERROR)
                } else {
                    fetch(&mut self.store, address / SECTOR as u64)
                };
                let result = sector.map(|data| out.extend(&data[at..at + length]));
                (many.then_some(Source::Bytes(address + length as u64, length, true)), result)
            }
        };
        self.reads += 1;
        if let Err(bits) = result {
            self.errors |= bits;
        }
        self.source = more.filter(|_| result.is_ok());
        // the next one is usually read ahead: a tenth of the first access
        self.data_at = now + self.pace.read / 10;
        if self.source.is_none() {
            self.state = State::Transfer;
        }
        Some(result)
    }

    /// A block arrived. The card is busy with it afterwards. False when there is no room for it.
    pub fn take_block(&mut self, now: Ns, data: &[u8; SECTOR]) -> bool {
        let Some((sector, many)) = self.target else { return false };
        if !self.store.write(sector, data) {
            self.errors |= status::OUT_OF_RANGE;
            return false;
        }
        self.writes += 1;
        self.written += 1;
        self.busy_until = now + self.pace.write;
        self.target = many.then_some((sector + 1, true));
        if !many {
            self.state = State::Transfer;
        }
        true
    }
    /// A block arrived damaged. A single write is over with that; a multiple one goes on until the host stops it.
    pub fn refuse_block(&mut self) {
        if !self.receives_many() {
            (self.target, self.state) = (None, State::Transfer);
        }
    }
    pub fn is_receiving(&self) -> bool {
        self.target.is_some()
    }
    /// The host wants to send several blocks.
    pub fn receives_many(&self) -> bool {
        self.target.is_some_and(|(_, many)| many)
    }
    /// The end of a multiple block write in SPI mode, the Stop Tran token. Finishes what is in its buffer.
    pub fn stop_receiving(&mut self, now: Ns) {
        (self.target, self.state) = (None, State::Transfer);
        self.busy_until = self.busy_until.max(now + self.pace.write);
    }
    /// More blocks follow the one that is sent now.
    pub fn sends_many(&self) -> bool {
        matches!(self.source, Some(Source::Sectors(_, true) | Source::Bytes(_, _, true)))
    }
    /// The host does not want the rest.
    pub fn stop_sending(&mut self) {
        if self.state == State::Sending {
            (self.source, self.state) = (None, State::Transfer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACE: Pace = Pace { start: 1_000_000, read: 1_000, write: 1_000, erase: 1_000 };

    /// The identification of figure 4-2, over the CMD line, and a block in both directions.
    #[test]
    fn a_native_host_finds_it() {
        let mut card = Card::new(Store::blank(8 << 21), true, 7, PACE);
        card.power_on();
        let ready = |answer: Answer| match answer.reply {
            Reply::Ocr(ocr) => ocr >> 30,
            other => panic!("{other:?}"),
        };
        assert_eq!(card.command(0, 0, 0).reply, Reply::Silent);
        assert_eq!(card.command(10, 8, 0x1AA).reply, Reply::Condition(0x1AA));
        assert_eq!(card.command(20, 55, 0).status & status::APP_COMMAND, status::APP_COMMAND);
        assert_eq!(ready(card.command(30, 41, 0x40FF_8000)), 0, "still busy");
        card.command(2_000_000, 55, 0);
        assert_eq!(ready(card.command(2_000_010, 41, 0x40FF_8000)), 3, "ready, high capacity");
        let now = 3_000_000;
        assert_eq!(card.command(now, 17, 0).reply, Reply::Silent, "not before it has an address");
        assert!(matches!(card.command(now, 2, 0).reply, Reply::Register(cid) if &cid[3..8] == b"SIMSD"));
        let Reply::Address(address) = card.command(now, 3, 0).reply else { panic!("no address") };
        let own = u32::from(address) << 16;
        assert!(matches!(card.command(now, 9, own).reply, Reply::Register(csd) if csd[0] == 0x40));
        assert_eq!(card.command(now, 7, own ^ 0x10000).reply, Reply::Silent, "another card is meant");
        assert_eq!(card.command(now, 7, own).reply, Reply::Busy);
        assert_eq!((card.state(), card.command(now, 13, own).status >> 9 & 15), (State::Transfer, 4));
        card.command(now, 55, own);
        card.command(now, 6, 2);
        assert!(card.four_lines);

        assert_eq!(card.command(now, 24, 100).status & 0xFF00_0000, 0);
        assert!(card.is_receiving() && card.take_block(now, &[0xA5; SECTOR]));
        assert_eq!(card.command(now, 13, own).status >> 9 & 15, 7, "programming");
        let now = now + 2_000;
        card.command(now, 17, 100);
        let mut block = Vec::new();
        assert_eq!(card.next_block(now, &mut block), None, "it takes a moment");
        assert_eq!(card.next_block(now + 1_000, &mut block), Some(Ok(())));
        assert_eq!((&block[..], card.is_sending()), (&[0xA5; SECTOR][..], false));
        // an error stays until somebody has seen it
        assert_eq!(card.command(now, 5, 0).reply, Reply::Silent);
        assert_eq!(card.command(now, 13, own).status & status::ILLEGAL, status::ILLEGAL);
        assert_eq!(card.command(now, 13, own).status & status::ILLEGAL, 0);
    }

    /// Five blocks of 100 bytes fit into a sector. The sixth would go across its end.
    #[test]
    fn small_blocks_end_with_their_sector() {
        let mut card = Card::new(Store::blank(8 << 11), false, 7, PACE);
        card.power_on();
        card.enter_spi();
        for now in [0, 2_000_000] {
            card.command(now, 55, 0);
            card.command(now, 41, 0);
        }
        let now = 3_000_000;
        assert_eq!(card.command(now, 16, 100).status & 0xFF00_0000, 0);
        card.command(now, 18, 0);
        let mut block = Vec::new();
        for number in 1..6 {
            assert_eq!(card.next_block(now + number * PACE.read, &mut block), Some(Ok(())));
            assert_eq!(block.len(), 100);
        }
        assert_eq!(card.next_block(now + 6 * PACE.read, &mut block), Some(Err(status::ADDRESS_ERROR)));
        assert!(!card.is_sending());
    }
}
